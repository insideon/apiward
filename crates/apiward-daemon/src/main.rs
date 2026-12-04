//! `apiward-daemon`: `install`, `uninstall [--purge]` and the hidden `run`
//! that launchd starts. Install and uninstall do the root and SUDO_UID checks,
//! prompts and printing; what actually happens is decided by
//! `platform::macos_install`.

use std::io::IsTerminal;
use std::process::Command;

use clap::{Parser, Subcommand};

use apiward_daemon::cli::{CliResult, prompt_line};
use apiward_daemon::config::{ConfigError, DaemonConfig};
use apiward_daemon::platform::macos_install::{
    self, InstallError, LABEL, install_steps, merged_config, parse_dscl_ids, plan_account,
    uninstall_steps,
};
use apiward_daemon::platform::macos_runner::SystemRunner;
use apiward_daemon::platform::{self, service_account, system_paths};

const NOT_ROOT_INSTALL: &str = "apiward-daemon install must be run with sudo";
const NOT_ROOT_UNINSTALL: &str = "apiward-daemon uninstall must be run with sudo";
const NOT_RELEASE: &str = "aw install needs a release build (cargo build --release)";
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
    Install,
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
        Cmd::Install => run_install(),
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

/// The user `sudo` was invoked by: a valid, non-root uid.
fn parse_sudo_uid(value: Option<&str>) -> CliResult<u32> {
    match value.and_then(|v| v.trim().parse::<u32>().ok()) {
        Some(uid) if uid != 0 => Ok(uid),
        _ => Err(NO_SUDO_UID.into()),
    }
}

fn is_root() -> bool {
    nix::unistd::geteuid().is_root()
}

fn run_install() -> CliResult {
    // Root would copy a debug build into place; only release builds are installable.
    if cfg!(debug_assertions) {
        return Err(NOT_RELEASE.into());
    }
    if !is_root() {
        return Err(NOT_ROOT_INSTALL.into());
    }
    let sudo_uid = parse_sudo_uid(std::env::var("SUDO_UID").ok().as_deref())?;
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
        &install_steps(&account, &source, &config),
        &mut SystemRunner,
    )
    .map_err(|e| install_error(e, "install"))?;
    println!(
        "installed. apiward daemon is running as {}.",
        service_account()
    );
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
    macos_install::execute(&uninstall_steps(purge), &mut SystemRunner)
        .map_err(|e| install_error(e, "uninstall"))?;
    if purge {
        println!(
            "uninstalled. All apiward data and the {} account were removed.",
            service_account()
        );
    } else {
        println!(
            "uninstalled. Data in {} was kept; use --purge to delete it.",
            system_paths().data_dir.display()
        );
    }
    Ok(())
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
        }
    }
}
