//! The seam between the app's commands and the management socket, so the
//! command logic can be tested without a running daemon.

use apiward_core::client::{self, ClientError};
use apiward_core::ipc::{Request, Response};

pub trait Daemon: Send + Sync {
    fn call(&self, req: &Request) -> Result<Response, ClientError>;
}

/// The system daemon over the peer-checked management socket.
pub struct SocketDaemon;

impl Daemon for SocketDaemon {
    fn call(&self, req: &Request) -> Result<Response, ClientError> {
        client::call(req)
    }
}

/// The app's first daemon call: true if the daemon refused this OS user (one
/// not in its allowed list). Decided by the error variant, not its text.
pub fn refuses_this_user(d: &dyn Daemon) -> bool {
    matches!(d.call(&Request::List), Err(ClientError::NotAllowed(_)))
}

/// Records each request (as JSON and as its `Debug` text) and answers with
/// the queued replies in order.
#[cfg(test)]
pub struct FakeDaemon {
    requests: std::sync::Mutex<Vec<serde_json::Value>>,
    debug: std::sync::Mutex<Vec<String>>,
    replies: std::sync::Mutex<std::collections::VecDeque<Result<Response, ClientError>>>,
}

#[cfg(test)]
impl FakeDaemon {
    pub fn new(replies: Vec<Result<Response, ClientError>>) -> FakeDaemon {
        FakeDaemon {
            requests: std::sync::Mutex::new(Vec::new()),
            debug: std::sync::Mutex::new(Vec::new()),
            replies: std::sync::Mutex::new(replies.into()),
        }
    }

    pub fn requests(&self) -> Vec<serde_json::Value> {
        self.requests.lock().unwrap().clone()
    }

    /// The `op` of each recorded request, in order.
    pub fn ops(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| r["op"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    pub fn debug_requests(&self) -> Vec<String> {
        self.debug.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl Daemon for FakeDaemon {
    fn call(&self, req: &Request) -> Result<Response, ClientError> {
        self.debug.lock().unwrap().push(format!("{req:?}"));
        self.requests
            .lock()
            .unwrap()
            .push(serde_json::to_value(req).unwrap());
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("FakeDaemon: no reply queued")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_is_told_by_the_variant() {
        let refused = FakeDaemon::new(vec![Err(ClientError::NotAllowed("no".into()))]);
        assert!(refuses_this_user(&refused));
        assert_eq!(refused.ops(), vec!["list"]);
        // Other errors, even with the same text, and answers do not quit the app.
        for reply in [
            Err(ClientError::NotRunning),
            Err(ClientError::NotInstalled),
            Err(ClientError::Daemon(apiward_core::ipc::NOT_ALLOWED.into())),
            Ok(Response::Keys(vec![])),
        ] {
            assert!(!refuses_this_user(&FakeDaemon::new(vec![reply])));
        }
    }
}
