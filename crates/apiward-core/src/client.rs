//! The management-socket client used by the menu bar app.
//! Every request goes through `ipc::send_checked`, so nothing is sent before
//! the peer is confirmed to be the `_apiward` account.

use std::fmt;
use std::path::Path;

use crate::ipc::{self, IpcError, Request, Response};
use crate::{paths, platform};

#[derive(Debug)]
pub enum ClientError {
    NotInstalled,
    NotRunning,
    /// The socket is not owned by `_apiward`; nothing was sent.
    WrongPeer,
    /// The daemon refused this OS user.
    NotAllowed(String),
    /// Any other error the daemon reported.
    Daemon(String),
    Io(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NotInstalled => f.write_str("apiward is not installed."),
            ClientError::NotRunning => f.write_str(
                "The apiward daemon is not running. Restart your Mac, or run `sudo launchctl kickstart -k system/dev.apiward.daemon`.",
            ),
            ClientError::WrongPeer => f.write_str(
                "Refusing to talk to the apiward socket: it is not owned by _apiward. Something may be impersonating apiward.",
            ),
            ClientError::NotAllowed(m) | ClientError::Daemon(m) | ClientError::Io(m) => {
                f.write_str(m)
            }
        }
    }
}

impl std::error::Error for ClientError {}

/// The uid the socket peer must have. Debug builds with `APIWARD_TEST_SOCKET`
/// expect the current user (the test daemon runs as the test process);
/// otherwise `_apiward`, or `None` when that account does not exist.
pub fn expected_daemon_uid() -> Option<u32> {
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
pub fn plist_installed() -> bool {
    #[cfg(debug_assertions)]
    if paths::client_socket_override().is_some() {
        return true;
    }
    std::fs::symlink_metadata(platform::macos::DAEMON_PLIST).is_ok()
}

/// An unreachable socket without the launchd plist means apiward was
/// uninstalled, so the kickstart hint would not help.
pub fn unreachable_means_not_installed(e: IpcError, plist_installed: bool) -> IpcError {
    match e {
        IpcError::DaemonNotRunning if !plist_installed => IpcError::NotInstalled,
        e => e,
    }
}

/// Sends a request to the system daemon (peer checked).
pub fn call(req: &Request) -> Result<Response, ClientError> {
    call_at(&paths::client_socket(), expected_daemon_uid(), req)
}

/// Like `call` with an explicit socket and expected peer uid. Still goes
/// through `ipc::send_checked`, so the peer check cannot be skipped.
pub fn call_at(
    socket: &Path,
    expected_uid: Option<u32>,
    req: &Request,
) -> Result<Response, ClientError> {
    match ipc::send_checked(socket, expected_uid, req) {
        Ok(Response::Error { message }) => {
            if message.starts_with(ipc::NOT_ALLOWED) {
                Err(ClientError::NotAllowed(message))
            } else {
                Err(ClientError::Daemon(message))
            }
        }
        Ok(r) => Ok(r),
        Err(e) => Err(
            match unreachable_means_not_installed(e, plist_installed()) {
                IpcError::NotInstalled => ClientError::NotInstalled,
                IpcError::DaemonNotRunning => ClientError::NotRunning,
                IpcError::WrongPeer => ClientError::WrongPeer,
                e => ClientError::Io(e.to_string()),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{Request, Response};
    use std::io::{BufRead, BufReader, Write};

    fn serve_once(path: &std::path::Path, reply: Response) -> std::thread::JoinHandle<()> {
        let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
        std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&s).read_line(&mut line).unwrap();
            let msg = serde_json::to_string(&reply).unwrap();
            writeln!(&s, "{msg}").unwrap();
        })
    }

    #[test]
    fn maps_errors() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none.sock");
        let e = call_at(&missing, None, &Request::List).unwrap_err();
        assert!(matches!(e, ClientError::NotInstalled), "{e:?}");
        assert_eq!(e.to_string(), "apiward is not installed.");

        let uid = Some(crate::platform::current_uid());
        let s1 = dir.path().join("a.sock");
        let t = serve_once(
            &s1,
            Response::error("this user is not allowed to use apiward"),
        );
        let e = call_at(&s1, uid, &Request::List).unwrap_err();
        t.join().unwrap();
        assert!(matches!(e, ClientError::NotAllowed(_)), "{e:?}");

        let s2 = dir.path().join("b.sock");
        let t = serve_once(&s2, Response::error("unknown key"));
        let e = call_at(&s2, uid, &Request::List).unwrap_err();
        t.join().unwrap();
        assert!(
            matches!(&e, ClientError::Daemon(m) if m == "unknown key"),
            "{e:?}"
        );

        let s3 = dir.path().join("c.sock");
        let t = serve_once(&s3, Response::Ok);
        assert_eq!(call_at(&s3, uid, &Request::List).unwrap(), Response::Ok);
        t.join().unwrap();
    }

    #[test]
    fn not_running_says_how_to_start_it() {
        assert_eq!(
            ClientError::NotRunning.to_string(),
            "The apiward daemon is not running. Restart your Mac, or run `sudo launchctl kickstart -k system/dev.apiward.daemon`."
        );
    }

    #[test]
    fn unreachable_socket_without_plist_is_not_installed() {
        let e = unreachable_means_not_installed(IpcError::DaemonNotRunning, false);
        assert!(matches!(e, IpcError::NotInstalled), "{e:?}");
        assert_eq!(
            e.to_string(),
            "apiward is not installed. Run `sudo apiward-daemon install`."
        );
        let e = unreachable_means_not_installed(IpcError::DaemonNotRunning, true);
        assert!(matches!(e, IpcError::DaemonNotRunning), "{e:?}");
        let e = unreachable_means_not_installed(IpcError::WrongPeer, false);
        assert!(matches!(e, IpcError::WrongPeer), "{e:?}");
    }

    #[test]
    fn wrong_peer_and_transport_errors_map() {
        let dir = tempfile::tempdir().unwrap();
        let s = dir.path().join("w.sock");
        let listener = std::os::unix::net::UnixListener::bind(&s).unwrap();
        let wrong = Some(crate::platform::current_uid() + 1000);
        let e = call_at(&s, wrong, &Request::List).unwrap_err();
        assert!(matches!(e, ClientError::WrongPeer), "{e:?}");
        assert_eq!(
            e.to_string(),
            "Refusing to talk to the apiward socket: it is not owned by _apiward. Something may be impersonating apiward."
        );
        drop(listener);

        // Garbage reply -> Protocol -> Io.
        let s2 = dir.path().join("p.sock");
        let l = std::os::unix::net::UnixListener::bind(&s2).unwrap();
        let t = std::thread::spawn(move || {
            let (st, _) = l.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&st).read_line(&mut line).unwrap();
            writeln!(&st, "not json").unwrap();
        });
        let uid = Some(crate::platform::current_uid());
        let e = call_at(&s2, uid, &Request::List).unwrap_err();
        t.join().unwrap();
        assert!(
            matches!(&e, ClientError::Io(m) if m == "invalid daemon response"),
            "{e:?}"
        );

        assert_eq!(ipc::NOT_ALLOWED, "this user is not allowed to use apiward");
    }
}
