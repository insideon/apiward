//! Thin `#[tauri::command]` wrappers over `api`. Read-only for now.
//!
//! Every command is an `async fn` that runs its body with `blocking`
//! (`spawn_blocking`): a socket call can wait 30 s and `Check` up to 10 min,
//! which must neither freeze the UI thread nor tie up an async runtime worker.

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

/// Runs a daemon call on the blocking thread pool.
async fn blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("internal error: {e}"))?
}

#[tauri::command]
pub async fn list_keys(daemon: State<'_, Arc<dyn Daemon>>) -> Result<Vec<KeyView>, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::list_keys(d.as_ref(), today())).await
}

#[tauri::command]
pub async fn show_key(
    daemon: State<'_, Arc<dyn Daemon>>,
    name: String,
) -> Result<KeyDetail, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::show_key(d.as_ref(), &name, today())).await
}

#[tauri::command]
pub async fn call_log(
    daemon: State<'_, Arc<dyn Daemon>>,
    key: Option<String>,
    project: Option<PathBuf>,
    limit: usize,
) -> Result<Vec<CallRecord>, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::call_log(d.as_ref(), key, project, limit)).await
}

#[tauri::command]
pub async fn stats(daemon: State<'_, Arc<dyn Daemon>>, days: u32) -> Result<Vec<KeyStats>, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::stats(d.as_ref(), days)).await
}
