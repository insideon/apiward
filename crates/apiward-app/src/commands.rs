//! Thin `#[tauri::command]` wrappers over `api`. Read-only for now.

use std::path::PathBuf;
use std::sync::Arc;

use apiward_core::calllog::CallRecord;
use apiward_core::stats::KeyStats;
use chrono::Local;
use tauri::State;

use crate::api::{self, KeyDetail};
use crate::daemon::Daemon;
use crate::views::KeyView;

/// Expiry dates are calendar dates the user typed, so "today" is local.
fn today() -> chrono::NaiveDate {
    Local::now().date_naive()
}

#[tauri::command]
pub fn list_keys(daemon: State<'_, Arc<dyn Daemon>>) -> Result<Vec<KeyView>, String> {
    api::list_keys(daemon.inner().as_ref(), today())
}

#[tauri::command]
pub fn show_key(daemon: State<'_, Arc<dyn Daemon>>, name: String) -> Result<KeyDetail, String> {
    api::show_key(daemon.inner().as_ref(), &name, today())
}

#[tauri::command]
pub fn call_log(
    daemon: State<'_, Arc<dyn Daemon>>,
    key: Option<String>,
    project: Option<PathBuf>,
    limit: usize,
) -> Result<Vec<CallRecord>, String> {
    api::call_log(daemon.inner().as_ref(), key, project, limit)
}

#[tauri::command]
pub fn stats(daemon: State<'_, Arc<dyn Daemon>>, days: u32) -> Result<Vec<KeyStats>, String> {
    api::stats(daemon.inner().as_ref(), days)
}
