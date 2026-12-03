//! `aw` command line: parse args -> build request -> `ipc::send_checked` -> print.

pub mod add;
pub mod check;
pub mod install;
pub mod link;
pub mod list;
pub mod log;
pub mod show;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::ipc::{self, Request, Response};
use crate::{paths, platform};

/// Error message shown to the user.
pub type CliResult<T = ()> = Result<T, String>;

#[derive(Parser)]
#[command(
    name = "aw",
    version,
    about = "Local proxy that keeps API keys out of your apps"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Register a new key (e.g. openai/prod)
    Add {
        name: String,
        /// Skip the key check before registering
        #[arg(long)]
        skip_check: bool,
    },
    /// List registered keys
    List,
    /// Show details for one key
    Show { name: String },
    /// Check whether a key is still valid
    Check {
        name: Option<String>,
        /// Check all keys (same as giving no name)
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },
    /// Link a placeholder token into the .env in the current folder
    Link {
        name: String,
        #[arg(long, default_value = ".env")]
        env_file: PathBuf,
        /// Proxy host (default: host.containers.internal if .lerd.yaml exists, otherwise 127.0.0.1)
        #[arg(long)]
        host: Option<String>,
        /// Proceed without asking for confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Unlink and remove the two lines from .env
    Unlink {
        name: String,
        #[arg(long, default_value = ".env")]
        env_file: PathBuf,
    },
    /// Recent call history
    Log {
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(short = 'n', default_value_t = 50)]
        n: usize,
    },
    /// Install the system daemon (run with sudo; also upgrades)
    Install,
    /// Stop and remove the system daemon (run with sudo)
    Uninstall {
        /// Also delete all data (stored keys), the socket folder and the _apiward account
        #[arg(long)]
        purge: bool,
    },
    /// Manage the daemon (internal: launchd runs `aw daemon run`)
    #[command(hide = true)]
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// Run the proxy and management socket (stop with Ctrl-C); the port comes from config.toml
    Run,
}

/// Uid the daemon must run as. Debug builds with `APIWARD_TEST_SOCKET` expect the
/// current user (the test daemon runs as the test process); otherwise `_apiward`,
/// or `None` when that account does not exist.
fn expected_daemon_uid() -> Option<u32> {
    #[cfg(debug_assertions)]
    if paths::client_socket_override().is_some() {
        return Some(platform::current_uid());
    }
    platform::lookup_uid(platform::service_account())
        .ok()
        .flatten()
}

/// Whether the launchd plist is in place. Debug builds with `APIWARD_TEST_SOCKET`
/// count as installed (the test daemon is not run by launchd).
fn plist_installed() -> bool {
    #[cfg(debug_assertions)]
    if paths::client_socket_override().is_some() {
        return true;
    }
    std::fs::symlink_metadata(platform::macos_install::PLIST_PATH).is_ok()
}

/// An unreachable socket without the launchd plist means apiward was
/// uninstalled, so the kickstart hint would not help.
pub fn unreachable_means_not_installed(e: ipc::IpcError, plist_installed: bool) -> ipc::IpcError {
    match e {
        ipc::IpcError::DaemonNotRunning if !plist_installed => ipc::IpcError::NotInstalled,
        e => e,
    }
}

/// Sends a request to the daemon and turns errors reported by the daemon into `Err`.
pub fn call(req: &Request) -> CliResult<Response> {
    match ipc::send_checked(&paths::client_socket(), expected_daemon_uid(), req) {
        Ok(Response::Error { message }) => Err(message),
        Ok(r) => Ok(r),
        Err(e) => Err(unreachable_means_not_installed(e, plist_installed()).to_string()),
    }
}

/// Prints the prompt and reads one line from stdin (trailing whitespace trimmed).
pub fn prompt_line(question: &str) -> CliResult<String> {
    print!("{question}");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("could not read input: {e}"))?;
    if n == 0 {
        return Err("input ended".into());
    }
    Ok(line.trim().to_string())
}

pub fn run(cli: Cli) -> CliResult {
    match cli.command {
        Command::Add { name, skip_check } => add::run(&name, skip_check),
        Command::List => list::run(),
        Command::Show { name } => show::run(&name),
        Command::Check { name, all: _ } => check::run(name),
        Command::Link {
            name,
            env_file,
            host,
            yes,
        } => link::run_link(&name, &env_file, host, yes),
        Command::Unlink { name, env_file } => link::run_unlink(&name, &env_file),
        Command::Log { key, project, n } => log::run(key, project, n),
        Command::Install => install::run_install(),
        Command::Uninstall { purge } => install::run_uninstall(purge),
        Command::Daemon {
            action: DaemonCmd::Run,
        } => run_daemon(),
    }
}

fn run_daemon() -> CliResult {
    let service_uid = platform::lookup_uid(platform::service_account())
        .ok()
        .flatten();
    if service_uid != Some(platform::current_uid()) {
        return Err(
            "aw daemon run must be started by launchd as _apiward. Use `sudo aw install`.".into(),
        );
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start runtime: {e}"))?;
    let daemon = crate::daemon::Daemon::system().map_err(|e| e.to_string())?;
    println!(
        "proxy 127.0.0.1:{} · socket {}",
        daemon.port(),
        daemon.socket_path().display()
    );
    rt.block_on(daemon.run()).map_err(|e| e.to_string())
}

/// Binary entry point. Returns the exit code.
pub fn main() -> i32 {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("{msg}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::IpcError;

    #[test]
    fn unreachable_socket_without_plist_is_not_installed() {
        let e = unreachable_means_not_installed(IpcError::DaemonNotRunning, false);
        assert!(matches!(e, IpcError::NotInstalled), "{e:?}");
        assert_eq!(
            e.to_string(),
            "apiward is not installed. Run `sudo aw install`."
        );
        // Plist present: the daemon is installed but not running.
        let e = unreachable_means_not_installed(IpcError::DaemonNotRunning, true);
        assert!(matches!(e, IpcError::DaemonNotRunning), "{e:?}");
        // Other errors pass through.
        let e = unreachable_means_not_installed(IpcError::WrongPeer, false);
        assert!(matches!(e, IpcError::WrongPeer), "{e:?}");
    }
}
