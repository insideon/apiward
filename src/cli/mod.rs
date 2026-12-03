//! `aw` 명령줄: 인자 해석 → 요청 만들기 → `ipc::send` → 출력.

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

/// 사용자에게 보여 줄 한국어 오류 메시지.
pub type CliResult<T = ()> = Result<T, String>;

pub const DEFAULT_PORT: u16 = 7777;

#[derive(Parser)]
#[command(name = "aw", version, about = "API 키를 앱 밖에 두는 로컬 프록시")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// 새 키를 등록한다 (예: openai/prod)
    Add {
        name: String,
        /// 등록 전 키 확인 요청을 건너뛴다
        #[arg(long)]
        skip_check: bool,
    },
    /// 등록된 키 목록
    List,
    /// 키 하나의 자세한 정보
    Show { name: String },
    /// 키가 아직 유효한지 확인한다
    Check {
        name: Option<String>,
        /// 모든 키를 확인한다 (이름을 주지 않아도 같다)
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },
    /// 현재 폴더의 .env에 가짜 토큰을 연결한다
    Link {
        name: String,
        #[arg(long, default_value = ".env")]
        env_file: PathBuf,
        /// 프록시 호스트 (기본: .lerd.yaml이 있으면 host.containers.internal, 아니면 127.0.0.1)
        #[arg(long)]
        host: Option<String>,
        /// 확인 질문 없이 진행한다
        #[arg(long)]
        yes: bool,
    },
    /// 연결을 끊고 .env에서 두 줄을 지운다
    Unlink {
        name: String,
        #[arg(long, default_value = ".env")]
        env_file: PathBuf,
    },
    /// 최근 호출 기록
    Log {
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        project: Option<PathBuf>,
        #[arg(short = 'n', default_value_t = 50)]
        n: usize,
    },
    /// 데몬 관리
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// 프록시와 관리 소켓을 실행한다 (Ctrl-C로 종료)
    Run {
        #[arg(long, env = "APIWARD_PORT", default_value_t = DEFAULT_PORT)]
        port: u16,
    },
}

/// 프록시 포트: `APIWARD_PORT` 또는 7777.
pub fn port_from_env() -> CliResult<u16> {
    match std::env::var("APIWARD_PORT") {
        Ok(v) if !v.trim().is_empty() => v
            .trim()
            .parse()
            .map_err(|_| format!("APIWARD_PORT 값이 올바르지 않습니다: {v}")),
        _ => Ok(DEFAULT_PORT),
    }
}

/// 데몬에 요청을 보내고, 데몬이 알려 준 오류는 `Err`로 바꾼다.
pub fn call(req: &Request) -> CliResult<Response> {
    match ipc::send(&paths::socket_path(), req) {
        Ok(Response::Error { message }) => Err(message),
        Ok(r) => Ok(r),
        Err(e) => Err(e.to_string()),
    }
}

/// 질문을 찍고 표준 입력에서 한 줄을 읽는다 (끝 공백 제거).
pub fn prompt_line(question: &str) -> CliResult<String> {
    print!("{question}");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("입력을 읽지 못했습니다: {e}"))?;
    if n == 0 {
        return Err("입력이 끝났습니다".into());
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
    let home = paths::ensure_home().map_err(|e| format!("설정 폴더를 만들 수 없습니다: {e}"))?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("런타임을 시작할 수 없습니다: {e}"))?;
    let daemon = crate::daemon::Daemon::new(
        home,
        Arc::new(crate::secret_store::KeychainStore::new()),
        port,
    );
    println!(
        "프록시 127.0.0.1:{port} · 소켓 {}",
        paths::socket_path().display()
    );
    rt.block_on(daemon.run()).map_err(|e| e.to_string())
}

/// 바이너리 진입점. 종료 코드를 돌려준다.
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
