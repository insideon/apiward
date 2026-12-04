//! The apiward daemon: proxy, management socket, key storage and install.
//! Shared types come from `apiward_core` and are re-exported here so
//! `crate::model` and friends keep working.

pub use apiward_core::{client, clipboard, dotenv, ipc, link, model, paths, services, stats};

pub mod calllog;
pub mod check;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod meta_store;
pub mod platform;
pub mod proxy;
pub mod ratelimit;
pub mod redact;
pub mod secret_store;
pub mod tokens;
pub mod vault;
