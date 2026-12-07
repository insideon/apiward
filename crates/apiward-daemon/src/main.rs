//! `apiward-daemon`: `install`, `uninstall [--purge]` and the hidden `run`
//! that launchd starts. Install and uninstall do the root and SUDO_UID checks,
//! prompts and printing; what actually happens is decided by
//! `platform::macos_install`.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::Command;

use clap::{Parser, Subcommand};

use apiward_daemon::config::{ConfigError, DaemonConfig};
use apiward_daemon::platform::macos_install::{
    self, InstallError, LABEL, install_steps, merged_config, parse_dscl_ids, plan_account,
    uninstall_steps, validate_app_bundle,
};
use apiward_daemon::platform::macos_runner::SystemRunner;
use apiward_daemon::platform::{self, service_account, system_paths};

type CliResult<T = ()> = Result<T, String>;

/// Prints the prompt and reads one line from stdin (trailing whitespace trimmed).
fn prompt_line(question: &str) -> CliResult<String> {
    print!("{question}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    let n = std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("could not read input: {e}"))?;
    if n == 0 {
        return Err("input ended".into());
    }
    Ok(line.trim().to_string())
}

const NOT_ROOT_INSTALL: &str = "apiward-daemon install must be run with sudo";
const NOT_ROOT_UNINSTALL: &str = "apiward-daemon uninstall must be run with sudo";
const NOT_RELEASE: &str =
    "apiward-daemon install needs a release build (cargo build --release -p apiward-daemon)";
const APP_INSTALLED: &str =
    "apiward app installed at /usr/local/libexec/apiward/apiward.app and starts at login.";
const APP_LOOK: &str = "Look for the key icon in the menu bar.";
const OTHER_USERS_KEEP_APP: &str =
    "Other logged-in users keep the menu bar app running until they log out.";
const NO_SUDO_UID: &str = "run apiward-daemon install with sudo from your user account";

#[derive(Parser)]
#[command(
    name = "apiward-daemon",
    version,
    about = "apiward system daemon: keeps API keys out of your apps"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Install the system daemon (run with sudo; also upgrades)
    Install {
        /// Also install this apiward.app bundle and start it at login
        #[arg(long, value_name = "PATH")]
        app: Option<PathBuf>,
    },
    /// Stop and remove the system daemon (run with sudo)
    Uninstall {
        /// Also delete all data (stored keys), the socket folder and the _apiward account
        #[arg(long)]
        purge: bool,
    },
    /// Run the proxy and management socket (internal: launchd runs this)
    #[command(hide = true)]
    Run,
}

fn main() {
    let result = match Cli::parse().command {
        Cmd::Install { app } => run_install(app),
        Cmd::Uninstall { purge } => run_uninstall(purge),
        Cmd::Run => run_daemon(),
    };
    if let Err(msg) = result {
        eprintln!("{msg}");
        std::process::exit(1);
    }
}

fn run_daemon() -> CliResult {
    let service_uid = platform::lookup_uid(service_account()).ok().flatten();
    if service_uid != Some(platform::current_uid()) {
        return Err(
            "apiward-daemon run must be started by launchd as _apiward. Use `sudo apiward-daemon install`."
                .into(),
        );
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start runtime: {e}"))?;
    let daemon = apiward_daemon::daemon::Daemon::system().map_err(|e| e.to_string())?;
    println!(
        "proxy 127.0.0.1:{} · socket {}",
        daemon.port(),
        daemon.socket_path().display()
    );
    rt.block_on(daemon.run()).map_err(|e| e.to_string())
}

/// The user `sudo` was invoked by: a valid, non-root uid, or `None`.
fn sudo_uid_from(value: Option<&str>) -> Option<u32> {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&uid| uid != 0)
}

/// Like `sudo_uid_from`, but a missing or invalid uid is an error.
fn parse_sudo_uid(value: Option<&str>) -> CliResult<u32> {
    sudo_uid_from(value).ok_or_else(|| NO_SUDO_UID.into())
}

fn env_sudo_uid() -> Option<String> {
    std::env::var("SUDO_UID").ok()
}

fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

fn run_install(app: Option<PathBuf>) -> CliResult {
    // Root would copy a debug build into place; only release builds are installable.
    if cfg!(debug_assertions) {
        return Err(NOT_RELEASE.into());
    }
    if !is_root() {
        return Err(NOT_ROOT_INSTALL.into());
    }
    // Checked before any step is built; the resolved path is what gets copied.
    let app = app
        .map(|a| validate_app_bundle(&a))
        .transpose()
        .map_err(|e| e.to_string())?;
    let sudo_uid = parse_sudo_uid(env_sudo_uid().as_deref())?;
    let source = std::env::current_exe()
        .and_then(|p| p.canonicalize())
        .map_err(|e| format!("cannot locate the apiward-daemon binary: {e}"))?;

    let account = plan_account(existing_user()?, existing_group()?, &used_ids_if_needed()?)
        .map_err(|e| e.to_string())?;

    let existing = match DaemonConfig::load(&system_paths().config()) {
        Ok(c) => Some(c),
        Err(ConfigError::Missing) => None,
        Err(e) => {
            return Err(format!(
                "{e}; fix or remove it, then run sudo apiward-daemon install again"
            ));
        }
    };
    let config = merged_config(existing, sudo_uid);

    if account.create_user {
        println!(
            "creating account {} (uid {}, gid {})",
            service_account(),
            account.uid,
            account.gid
        );
    }
    println!(
        "installing {} and starting {LABEL}",
        macos_install::BINARY_PATH
    );
    macos_install::execute(
        &install_steps(&account, &source, &config, app.as_deref(), Some(sudo_uid)),
        &mut SystemRunner,
    )
    .map_err(|e| install_error(e, "install"))?;
    println!(
        "installed. apiward daemon is running as {}.",
        service_account()
    );
    if app.is_some() {
        println!("{APP_INSTALLED}");
        println!("{APP_LOOK}");
    }
    Ok(())
}

fn run_uninstall(purge: bool) -> CliResult {
    if !is_root() {
        return Err(NOT_ROOT_UNINSTALL.into());
    }
    if purge {
        if !std::io::stdin().is_terminal() {
            return Err(
                "refusing to purge without a terminal; run sudo apiward-daemon uninstall --purge interactively"
                    .into(),
            );
        }
        println!(
            "This deletes every stored key, all apiward data and the {} account.",
            service_account()
        );
        if prompt_line("Type purge to continue: ")? != "purge" {
            return Err("aborted; nothing was removed".into());
        }
    }
    let sudo_uid = sudo_uid_from(env_sudo_uid().as_deref());
    macos_install::execute(&uninstall_steps(purge, sudo_uid), &mut SystemRunner)
        .map_err(|e| install_error(e, "uninstall"))?;
    for line in uninstall_lines(purge) {
        println!("{line}");
    }
    Ok(())
}

/// What uninstall prints once it is done. Other users' GUI sessions are never
/// touched, so the note about their running apps is always printed.
fn uninstall_lines(purge: bool) -> Vec<String> {
    let done = if purge {
        format!(
            "uninstalled. All apiward data and the {} account were removed.",
            service_account()
        )
    } else {
        format!(
            "uninstalled. Data in {} was kept; use --purge to delete it.",
            system_paths().data_dir.display()
        )
    };
    vec![done, OTHER_USERS_KEEP_APP.to_string()]
}

fn install_error(e: InstallError, what: &str) -> String {
    format!("apiward-daemon {what} stopped: {e}")
}

/// (uid, primary gid) of the existing service user.
fn existing_user() -> CliResult<Option<(u32, u32)>> {
    nix::unistd::User::from_name(service_account())
        .map(|u| u.map(|u| (u.uid.as_raw(), u.gid.as_raw())))
        .map_err(|e| format!("cannot look up {}: {e}", service_account()))
}

/// gid of the existing service group.
fn existing_group() -> CliResult<Option<u32>> {
    nix::unistd::Group::from_name(service_account())
        .map(|g| g.map(|g| g.gid.as_raw()))
        .map_err(|e| format!("cannot look up group {}: {e}", service_account()))
}

/// Every uid and gid in the local directory; only read when the user must be created.
fn used_ids_if_needed() -> CliResult<Vec<u32>> {
    if existing_user()?.is_some() {
        return Ok(Vec::new());
    }
    let mut ids = dscl_ids("/Users", "UniqueID")?;
    ids.extend(dscl_ids("/Groups", "PrimaryGroupID")?);
    Ok(ids)
}

fn dscl_ids(path: &str, attr: &str) -> CliResult<Vec<u32>> {
    let out = Command::new(macos_install::DSCL)
        .args([".", "-list", path, attr])
        .output()
        .map_err(|e| format!("cannot run dscl: {e}"))?;
    if !out.status.success() {
        return Err(format!("`dscl . -list {path} {attr}` failed"));
    }
    Ok(parse_dscl_ids(&String::from_utf8_lossy(&out.stdout)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sudo_uid_must_be_a_non_root_uid() {
        assert_eq!(parse_sudo_uid(Some("501")), Ok(501));
        for bad in [
            None,
            Some(""),
            Some("0"),
            Some("-1"),
            Some("abc"),
            Some("4294967296"),
        ] {
            assert_eq!(parse_sudo_uid(bad), Err(NO_SUDO_UID.to_string()), "{bad:?}");
            assert_eq!(sudo_uid_from(bad), None, "{bad:?}");
        }
        assert_eq!(sudo_uid_from(Some("501")), Some(501));
    }

    #[test]
    fn not_release_names_the_daemon_build() {
        assert!(NOT_RELEASE.contains("cargo build --release -p apiward-daemon"));
    }

    #[test]
    fn uninstall_always_mentions_other_users() {
        for purge in [false, true] {
            let lines = uninstall_lines(purge);
            assert_eq!(lines.last().map(String::as_str), Some(OTHER_USERS_KEEP_APP));
        }
        assert!(uninstall_lines(false)[0].contains("--purge"));
    }

    #[test]
    fn completion_line_names_the_installed_app() {
        assert!(APP_INSTALLED.contains(macos_install::APP_PATH));
    }
}
