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

/// Records each request (as JSON) and answers with the queued replies in order.
#[cfg(test)]
pub struct FakeDaemon {
    pub requests: std::sync::Mutex<Vec<serde_json::Value>>,
    replies: std::sync::Mutex<std::collections::VecDeque<Result<Response, ClientError>>>,
}

#[cfg(test)]
impl FakeDaemon {
    pub fn new(replies: Vec<Result<Response, ClientError>>) -> FakeDaemon {
        FakeDaemon {
            requests: std::sync::Mutex::new(Vec::new()),
            replies: std::sync::Mutex::new(replies.into()),
        }
    }

    pub fn requests(&self) -> Vec<serde_json::Value> {
        self.requests.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl Daemon for FakeDaemon {
    fn call(&self, req: &Request) -> Result<Response, ClientError> {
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
