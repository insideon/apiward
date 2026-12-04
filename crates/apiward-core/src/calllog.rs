//! Call log records and the filter for reading them: stored by the daemon, shown by clients.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub at: DateTime<Utc>,
    /// OS uid of the token owner.
    pub owner: u32,
    pub token: String,
    pub key: String,
    pub project: PathBuf,
    pub method: String,
    pub path: String,
    pub status: u16,
    pub elapsed_ms: u64,
    /// The proxy refused the request itself (never forwarded). Lines written before
    /// this field existed read as `false`.
    #[serde(default)]
    pub refused: bool,
}

#[derive(Debug, Clone)]
pub struct LogFilter {
    /// Only this owner's records are returned.
    pub owner: u32,
    pub key: Option<String>,
    pub project: Option<PathBuf>,
}
