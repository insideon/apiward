//! 관리 소켓 프로토콜: 연결 하나에 요청 한 줄, 응답 한 줄(JSON).
//!
//! 키 값을 돌려주는 요청은 없다. 키 값이 지나가는 곳은 `Add` 요청 하나뿐이다.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::calllog::CallRecord;
use crate::model::{CheckRecord, KeyMeta};

/// 요청 한 줄의 최대 크기. 이보다 길면 받지 않는다.
pub const MAX_LINE: usize = 64 * 1024;
/// 일반 요청의 응답 대기 시간.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// 키 확인은 키마다 최대 10초씩, 전체 확인은 키 개수만큼 걸릴 수 있다.
const CHECK_READ_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// 응답 한 줄의 최대 크기 (호출 기록이 길 수 있다).
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Add {
        name: String,
        secret: Zeroizing<String>,
        issued_at: NaiveDate,
        expires_at: Option<NaiveDate>,
        memo: String,
        skip_check: bool,
    },
    List,
    Show {
        name: String,
    },
    Check {
        name: Option<String>,
    },
    Link {
        name: String,
        project: PathBuf,
    },
    Unlink {
        name: String,
        project: PathBuf,
    },
    Log {
        key: Option<String>,
        project: Option<PathBuf>,
        limit: usize,
    },
}

/// `secret`은 찍지 않는다.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Request::Add {
                name,
                secret: _,
                issued_at,
                expires_at,
                memo,
                skip_check,
            } => f
                .debug_struct("Add")
                .field("name", name)
                .field("secret", &"[숨김]")
                .field("issued_at", issued_at)
                .field("expires_at", expires_at)
                .field("memo", memo)
                .field("skip_check", skip_check)
                .finish(),
            Request::List => f.write_str("List"),
            Request::Show { name } => f.debug_struct("Show").field("name", name).finish(),
            Request::Check { name } => f.debug_struct("Check").field("name", name).finish(),
            Request::Link { name, project } => f
                .debug_struct("Link")
                .field("name", name)
                .field("project", project)
                .finish(),
            Request::Unlink { name, project } => f
                .debug_struct("Unlink")
                .field("name", name)
                .field("project", project)
                .finish(),
            Request::Log {
                key,
                project,
                limit,
            } => f
                .debug_struct("Log")
                .field("key", key)
                .field("project", project)
                .field("limit", limit)
                .finish(),
        }
    }
}

/// `Show`에서 보여 주는 토큰 정보. 토큰 전체는 보내지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBindingView {
    pub project: PathBuf,
    /// 토큰 앞 10자 (`aw_ph_` + 4자)
    pub token_prefix: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Ok,
    Keys(Vec<KeyMeta>),
    Key {
        meta: KeyMeta,
        tokens: Vec<TokenBindingView>,
    },
    Checked(Vec<(String, CheckRecord)>),
    Linked {
        token: String,
        created: bool,
    },
    Unlinked(bool),
    Calls(Vec<CallRecord>),
    Error {
        message: String,
    },
}

impl Response {
    pub fn error(message: impl Into<String>) -> Response {
        Response::Error {
            message: message.into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("aw 데몬이 실행 중이 아닙니다. `aw daemon run`으로 시작하세요")]
    DaemonNotRunning,
    #[error("데몬과 통신할 수 없습니다: {0}")]
    Io(#[from] io::Error),
    #[error("데몬 응답 형식이 올바르지 않습니다")]
    Protocol,
    #[error("데몬 응답 시간이 초과되었습니다")]
    Timeout,
}

/// 요청 하나를 보내고 응답 하나를 받는다 (블로킹).
pub fn send(socket: &Path, req: &Request) -> Result<Response, IpcError> {
    send_with_timeout(socket, req, read_timeout_for(req))
}

fn read_timeout_for(req: &Request) -> Duration {
    match req {
        Request::Check { .. } => CHECK_READ_TIMEOUT,
        _ => READ_TIMEOUT,
    }
}

fn send_with_timeout(
    socket: &Path,
    req: &Request,
    read_timeout: Duration,
) -> Result<Response, IpcError> {
    let stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(IpcError::DaemonNotRunning);
        }
        Err(e) => return Err(IpcError::Io(e)),
    };
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    // `Add`의 키 값이 담기므로 다 쓴 버퍼는 지운다.
    let mut line = Zeroizing::new(serde_json::to_string(req).map_err(|_| IpcError::Protocol)?);
    line.push('\n');
    (&stream).write_all(line.as_bytes())?;
    drop(line);

    let mut reader = BufReader::new(&stream).take(MAX_RESPONSE);
    let mut resp = String::new();
    reader.read_line(&mut resp).map_err(|e| match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => IpcError::Timeout,
        _ => IpcError::Io(e),
    })?;
    if resp.is_empty() {
        return Err(IpcError::Protocol);
    }
    serde_json::from_str(&resp).map_err(|_| IpcError::Protocol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_secret_is_zeroizing_roundtrips_and_is_hidden_in_debug() {
        let req = Request::Add {
            name: "openai/prod".into(),
            secret: Zeroizing::new("sk-very-secret".to_string()),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: String::new(),
            skip_check: true,
        };
        assert!(!format!("{req:?}").contains("sk-very-secret"));
        let line = serde_json::to_string(&req).unwrap();
        let Request::Add { secret, .. } = serde_json::from_str(&line).unwrap() else {
            panic!("not Add");
        };
        let _: &Zeroizing<String> = &secret;
        assert_eq!(secret.as_str(), "sk-very-secret");
    }

    #[test]
    fn check_gets_long_read_timeout() {
        assert_eq!(
            read_timeout_for(&Request::Check { name: None }),
            CHECK_READ_TIMEOUT
        );
        assert!(CHECK_READ_TIMEOUT >= Duration::from_secs(600));
        assert_eq!(read_timeout_for(&Request::List), READ_TIMEOUT);
    }

    #[test]
    fn silent_daemon_maps_to_timeout() {
        let dir = std::env::temp_dir().join(format!("awi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.sock");
        let listener = std::os::unix::net::UnixListener::bind(&p).unwrap();
        // 연결은 받지만 응답하지 않는다.
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            drop(s);
        });
        let err = send_with_timeout(&p, &Request::List, Duration::from_millis(100)).unwrap_err();
        assert!(matches!(err, IpcError::Timeout), "{err:?}");
        assert_eq!(err.to_string(), "데몬 응답 시간이 초과되었습니다");
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
