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
