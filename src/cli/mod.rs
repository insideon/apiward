//! `aw` command line: parse args -> build request -> `ipc::send` -> print.

pub mod add;
pub mod check;
pub mod link;
pub mod list;
pub mod log;
pub mod show;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::ipc::{self, Request, Response};
use crate::paths;

/// Error message shown to the user.
pub type CliResult<T = ()> = Result<T, String>;

pub const DEFAULT_PORT: u16 = 7777;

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
    /// Manage the daemon
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// Run the proxy and management socket (stop with Ctrl-C)
    Run {
        #[arg(long, env = "APIWARD_PORT", default_value_t = DEFAULT_PORT)]
        port: u16,
    },
}

/// Proxy port: `APIWARD_PORT` or 7777.
pub fn port_from_env() -> CliResult<u16> {
    match std::env::var("APIWARD_PORT") {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse()
            .map_err(|_| format!("invalid APIWARD_PORT value: {v}")),
        _ => Ok(DEFAULT_PORT),
    }
}

/// Sends a request to the daemon and turns errors reported by the daemon into `Err`.
pub fn call(req: &Request) -> CliResult<Response> {
    match ipc::send(&paths::socket_path(), req) {
        Ok(Response::Error { message }) => Err(message),
        Ok(r) => Ok(r),
        Err(e) => Err(e.to_string()),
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
        Command::Daemon {
            action: DaemonCmd::Run { port },
        } => run_daemon(port),
    }
}

fn run_daemon(port: u16) -> CliResult {
    use std::sync::Arc;
    let home = paths::ensure_home().map_err(|e| format!("cannot create config directory: {e}"))?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start runtime: {e}"))?;
    let daemon = crate::daemon::Daemon::new(
        home,
        Arc::new(crate::secret_store::KeychainStore::new()),
        port,
    );
    println!(
        "proxy 127.0.0.1:{port} · socket {}",
        paths::socket_path().display()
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
