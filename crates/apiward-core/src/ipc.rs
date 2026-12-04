//! Management socket protocol: one request line and one response line (JSON) per connection.
//!
//! No request returns a key value. Key values pass through only the `Add` and `Rotate` requests.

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
use crate::stats::KeyStats;

/// Maximum size of a request line. Longer requests are rejected.
pub const MAX_LINE: usize = 64 * 1024;
/// How long to wait for a response to an ordinary request.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A key check can take up to 10 seconds per key, and checking all keys takes that long for each key.
const CHECK_READ_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum size of a response line (call history can be long).
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

/// What an edit does to the expiry date.
/// On the wire: `"keep"`, `"clear"` or `{"set":"2027-01-01"}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpiryEdit {
    /// Leave the expiry date as it is.
    #[default]
    Keep,
    /// Remove the expiry date.
    Clear,
    Set(NaiveDate),
}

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
    /// Replaces a registered key's value. Linked projects keep their placeholder tokens.
    Rotate {
        name: String,
        secret: Zeroizing<String>,
        expires_at: Option<NaiveDate>,
        skip_check: bool,
    },
    /// The user revoked the pre-rotation key at the service.
    MarkOldKeyRevoked {
        name: String,
    },
    /// Changes dates and memo. `None` and `Keep` leave a field as it is.
    Edit {
        name: String,
        issued_at: Option<NaiveDate>,
        #[serde(default)]
        expires_at: ExpiryEdit,
        memo: Option<String>,
    },
    /// Revokes all of the key's placeholder tokens, deletes the value and the metadata.
    Remove {
        name: String,
    },
    /// Per-key daily call and 429 counts for the last `days` days (1..=30, UTC).
    Stats {
        days: u32,
    },
}

/// `secret` is never printed.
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
                .field("secret", &"[hidden]")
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
            Request::Rotate {
                name,
                secret: _,
                expires_at,
                skip_check,
            } => f
                .debug_struct("Rotate")
                .field("name", name)
                .field("secret", &"[hidden]")
                .field("expires_at", expires_at)
                .field("skip_check", skip_check)
                .finish(),
            Request::MarkOldKeyRevoked { name } => f
                .debug_struct("MarkOldKeyRevoked")
                .field("name", name)
                .finish(),
            Request::Edit {
                name,
                issued_at,
                expires_at,
                memo,
            } => f
                .debug_struct("Edit")
                .field("name", name)
                .field("issued_at", issued_at)
                .field("expires_at", expires_at)
                .field("memo", memo)
                .finish(),
            Request::Remove { name } => f.debug_struct("Remove").field("name", name).finish(),
            Request::Stats { days } => f.debug_struct("Stats").field("days", days).finish(),
        }
    }
}

/// Token info shown by `Show`. The full token is never sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBindingView {
    pub project: PathBuf,
    /// First 10 characters of the token (`aw_ph_` + 4 characters)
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
        /// Proxy port the daemon actually listens on (the CLI cannot read config.toml).
        port: u16,
    },
    Unlinked(bool),
    /// Projects of the revoked tokens and of the key's recorded usages (sorted, no duplicates);
    /// their `.env` files may still hold the placeholder.
    Removed {
        projects: Vec<PathBuf>,
    },
    Calls(Vec<CallRecord>),
    Stats(Vec<KeyStats>),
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

/// What the daemon answers to an OS user that is not allowed to use apiward.
pub const NOT_ALLOWED: &str = "this user is not allowed to use apiward";

#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error(
        "The apiward daemon is not running. Start it with `sudo launchctl kickstart -k system/dev.apiward.daemon`."
    )]
    DaemonNotRunning,
    #[error("apiward is not installed. Run `sudo apiward-daemon install`.")]
    NotInstalled,
    #[error("refusing to talk to a socket not owned by _apiward")]
    WrongPeer,
    #[error("cannot communicate with daemon: {0}")]
    Io(#[from] io::Error),
    #[error("invalid daemon response")]
    Protocol,
    #[error("daemon did not respond in time")]
    Timeout,
}

/// Sends one request and receives one response (blocking), but only after
/// confirming the socket's peer runs as `expected_uid`. `None` means the
/// service account does not exist, so apiward is not installed. No byte is
/// written before the check passes, so a fake daemon never sees a key.
pub fn send_checked(
    socket: &Path,
    expected_uid: Option<u32>,
    req: &Request,
) -> Result<Response, IpcError> {
    let uid = expected_uid.ok_or(IpcError::NotInstalled)?;
    send_with_timeout(socket, Some(uid), req, read_timeout_for(req))
}

fn read_timeout_for(req: &Request) -> Duration {
    match req {
        // Checks can take long. Every state change waits for the daemon's change lock,
        // which a running key check (including Add and Rotate) may hold.
        Request::Check { .. }
        | Request::Add { .. }
        | Request::Rotate { .. }
        | Request::Edit { .. }
        | Request::Remove { .. }
        | Request::MarkOldKeyRevoked { .. }
        | Request::Link { .. }
        | Request::Unlink { .. } => CHECK_READ_TIMEOUT,
        Request::List | Request::Show { .. } | Request::Log { .. } | Request::Stats { .. } => {
            READ_TIMEOUT
        }
    }
}

fn send_with_timeout(
    socket: &Path,
    expected_uid: Option<u32>,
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
    if let Some(expected) = expected_uid {
        let (peer, _gid) = nix::unistd::getpeereid(&stream).map_err(io::Error::from)?;
        if peer.as_raw() != expected {
            return Err(IpcError::WrongPeer);
        }
    }
    stream.set_read_timeout(Some(read_timeout))?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;

    // The buffer may hold the key value from `Add` or `Rotate`, so it is wiped after use.
    let mut line = Zeroizing::new(serde_json::to_string(req).map_err(|_| IpcError::Protocol)?);
    line.push('\n');
    let write_result = (&stream).write_all(line.as_bytes());
    drop(line);
    if let Err(e) = write_result {
        // A daemon that refuses this user answers and closes without reading,
        // so the write may fail while a response is already waiting.
        if matches!(
            e.kind(),
            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
        ) {
            let mut early = String::new();
            let _ = BufReader::new(&stream)
                .take(MAX_RESPONSE)
                .read_line(&mut early);
            if let Ok(resp) = serde_json::from_str::<Response>(&early) {
                return Ok(resp);
            }
        }
        return Err(IpcError::Io(e));
    }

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
    fn rotate_debug_hides_secret() {
        let req = Request::Rotate {
            name: "openai/prod".into(),
            secret: Zeroizing::new("sk-new-secret-2222".to_string()),
            expires_at: None,
            skip_check: false,
        };
        let shown = format!("{req:?}");
        assert!(!shown.contains("sk-new-secret-2222"), "{shown}");
        assert!(shown.contains("[hidden]"), "{shown}");
        assert!(shown.contains("openai/prod"), "{shown}");
    }

    #[test]
    fn check_gets_long_read_timeout() {
        assert_eq!(
            read_timeout_for(&Request::Check { name: None }),
            CHECK_READ_TIMEOUT
        );
        assert!(CHECK_READ_TIMEOUT >= Duration::from_secs(600));
        assert_eq!(read_timeout_for(&Request::List), READ_TIMEOUT);
        // Add and Rotate run a key check and may queue behind other changes.
        let add = Request::Add {
            name: "openai/prod".into(),
            secret: Zeroizing::new("sk-x".to_string()),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 4).unwrap(),
            expires_at: None,
            memo: String::new(),
            skip_check: false,
        };
        assert_eq!(read_timeout_for(&add), CHECK_READ_TIMEOUT);
        let rotate = Request::Rotate {
            name: "openai/prod".into(),
            secret: Zeroizing::new("sk-y".to_string()),
            expires_at: None,
            skip_check: false,
        };
        assert_eq!(read_timeout_for(&rotate), CHECK_READ_TIMEOUT);
        // Every other change waits for `ctx.ops`, which a running key check may hold.
        let name = || "openai/prod".to_string();
        for req in [
            Request::Edit {
                name: name(),
                issued_at: None,
                expires_at: ExpiryEdit::Keep,
                memo: None,
            },
            Request::Remove { name: name() },
            Request::MarkOldKeyRevoked { name: name() },
            Request::Link {
                name: name(),
                project: "/p".into(),
            },
            Request::Unlink {
                name: name(),
                project: "/p".into(),
            },
            Request::Check { name: Some(name()) },
        ] {
            assert_eq!(read_timeout_for(&req), CHECK_READ_TIMEOUT, "{req:?}");
        }
        // Read-only requests keep the short timeout.
        for req in [
            Request::List,
            Request::Show { name: name() },
            Request::Log {
                key: None,
                project: None,
                limit: 10,
            },
            Request::Stats { days: 7 },
        ] {
            assert_eq!(read_timeout_for(&req), READ_TIMEOUT, "{req:?}");
        }
    }

    #[test]
    fn silent_daemon_maps_to_timeout() {
        let dir = std::env::temp_dir().join(format!("awi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.sock");
        let listener = std::os::unix::net::UnixListener::bind(&p).unwrap();
        // Accepts the connection but never responds.
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(500));
            drop(s);
        });
        let err =
            send_with_timeout(&p, None, &Request::List, Duration::from_millis(100)).unwrap_err();
        assert!(matches!(err, IpcError::Timeout), "{err:?}");
        assert_eq!(err.to_string(), "daemon did not respond in time");
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sock(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("awi-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (dir.join("s.sock"), dir)
    }

    #[test]
    fn cli_refuses_wrong_peer_uid() {
        let (p, dir) = sock("wrong");
        let listener = std::os::unix::net::UnixListener::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).unwrap();
            buf
        });
        let wrong = crate::platform::current_uid() + 1;
        let err = send_checked(&p, Some(wrong), &Request::List).unwrap_err();
        assert!(matches!(err, IpcError::WrongPeer), "{err:?}");
        assert_eq!(
            err.to_string(),
            "refusing to talk to a socket not owned by _apiward"
        );
        // The client closed without writing anything.
        assert!(t.join().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_accepts_expected_peer() {
        let (p, dir) = sock("ok");
        let listener = std::os::unix::net::UnixListener::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            (&s).write_all(b"\"ok\"\n").unwrap();
            line
        });
        let uid = crate::platform::current_uid();
        let resp = send_checked(&p, Some(uid), &Request::List).unwrap();
        assert_eq!(resp, Response::Ok);
        assert!(t.join().unwrap().contains("\"list\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_service_account_means_not_installed() {
        let (p, dir) = sock("ni");
        let err = send_checked(&p, None, &Request::List).unwrap_err();
        assert!(matches!(err, IpcError::NotInstalled), "{err:?}");
        assert_eq!(
            err.to_string(),
            "apiward is not installed. Run `sudo apiward-daemon install`."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn early_error_response_survives_write_failure() {
        let (p, dir) = sock("early");
        let listener = std::os::unix::net::UnixListener::bind(&p).unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut s = s;
            let msg =
                serde_json::to_string(&Response::error("this user is not allowed to use apiward"))
                    .unwrap();
            writeln!(s, "{msg}").unwrap();
            // Close without reading.
        });
        let uid = crate::platform::current_uid();
        // Big request so the write can hit a closed peer.
        let req = Request::Add {
            name: "x".into(),
            secret: Zeroizing::new("s".repeat(60_000)),
            issued_at: NaiveDate::from_ymd_opt(2026, 12, 3).unwrap(),
            expires_at: None,
            memo: String::new(),
            skip_check: true,
        };
        let resp = send_checked(&p, Some(uid), &req);
        t.join().unwrap();
        assert!(matches!(resp, Ok(Response::Error { .. })), "{resp:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
