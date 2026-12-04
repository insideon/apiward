//! What both the daemon and the menu bar app need: data types, the management
//! socket protocol, built-in services, `.env` editing, the clipboard, stats
//! and the fixed macOS locations. No server, HTTP client, async runtime or
//! crypto dependencies.

pub mod calllog;
pub mod client;
pub mod clipboard;
pub mod dotenv;
pub mod ipc;
pub mod link;
pub mod model;
pub mod paths;
pub mod platform;
pub mod services;
pub mod stats;
