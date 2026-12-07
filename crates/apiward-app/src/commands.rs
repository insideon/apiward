//! Thin `#[tauri::command]` wrappers over `api`.
//!
//! Key values arrive as `Zeroizing<String>` straight from deserialization and
//! are moved (never cloned) into the blocking closure, so they are wiped when
//! the request is dropped. No command returns a key or a placeholder token.
//!
//! Every command that does I/O is an `async fn` that runs its body with
//! `blocking` (`spawn_blocking`): a socket call can wait 30 s and `Check` up
//! to 10 min, which must neither freeze the UI thread nor tie up an async
//! runtime worker. `take_pending_route` only reads a mutex, so it is sync.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use apiward_core::calllog::CallRecord;
use apiward_core::ipc::ExpiryEdit;
use apiward_core::model::CheckRecord;
use apiward_core::stats::KeyStats;
use chrono::{Local, NaiveDate};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

use crate::api::{self, AddInput, KeyDetail, LinkDone, RotateDone};
use crate::daemon::Daemon;
use crate::scheduler::Rescan;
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

// The arguments are the command's IPC fields.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn add_key(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    service: String,
    label: String,
    secret: Zeroizing<String>,
    issued_at: NaiveDate,
    expires_at: Option<NaiveDate>,
    memo: String,
) -> Result<(), String> {
    let d = Arc::clone(&daemon);
    blocking(move || {
        let input = AddInput {
            service,
            label,
            secret,
            issued_at,
            expires_at,
            memo,
        };
        api::add_key(d.as_ref(), input)
    })
    .await
    .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn rotate_key(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
    secret: Zeroizing<String>,
    expires_at: Option<NaiveDate>,
) -> Result<RotateDone, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::rotate_key(d.as_ref(), &name, secret, expires_at))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn mark_old_key_revoked(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
) -> Result<(), String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::mark_old_key_revoked(d.as_ref(), &name))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn edit_key(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
    issued_at: Option<NaiveDate>,
    expires_at: ExpiryEdit,
    memo: Option<String>,
) -> Result<(), String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::edit_key(d.as_ref(), &name, issued_at, expires_at, memo))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn remove_key(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
) -> Result<Vec<PathBuf>, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::remove_key(d.as_ref(), &name))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn clean_env(
    projects: Vec<PathBuf>,
    service: String,
) -> Result<Vec<(PathBuf, Result<(), String>)>, String> {
    blocking(move || Ok(api::clean_env(&projects, &service))).await
}

#[tauri::command]
pub async fn check_keys(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: Option<String>,
) -> Result<Vec<(String, CheckRecord)>, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::check_keys(d.as_ref(), name))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn link_preview(project: PathBuf, service: String) -> Result<[String; 2], String> {
    blocking(move || api::link_preview(&project, &service)).await
}

#[tauri::command]
pub async fn link_project(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
    project: PathBuf,
) -> Result<LinkDone, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::link_project(d.as_ref(), &name, &project))
        .await
        .inspect(|_| rescan.poke())
}

#[tauri::command]
pub async fn unlink_project(
    daemon: State<'_, Arc<dyn Daemon>>,
    rescan: State<'_, Rescan>,
    name: String,
    project: PathBuf,
) -> Result<bool, String> {
    let d = Arc::clone(&daemon);
    blocking(move || api::unlink_project(d.as_ref(), &name, &project))
        .await
        .inspect(|_| rescan.poke())
}

/// The native folder picker. It blocks until the user chooses, so it runs on
/// the blocking pool, never on the main thread. `None` when cancelled.
#[tauri::command]
pub async fn pick_project_folder(app: AppHandle) -> Result<Option<PathBuf>, String> {
    blocking(move || {
        let Some(picked) = app.dialog().file().blocking_pick_folder() else {
            return Ok(None);
        };
        let path = picked
            .into_path()
            .map_err(|e| format!("cannot use the chosen folder: {e}"))?;
        path.canonicalize()
            .map(Some)
            .map_err(|e| format!("cannot use {}: {e}", path.display()))
    })
    .await
}

/// Opens a built-in service's key page in the browser. The webview names a
/// service, never a URL.
#[tauri::command]
pub async fn open_issue_page(app: AppHandle, service: String) -> Result<(), String> {
    blocking(move || {
        let url = api::issue_url(&service).ok_or_else(|| api::UNKNOWN_SERVICE.to_string())?;
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|e| format!("cannot open {url}: {e}"))
    })
    .await
}

pub(crate) fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    app.path()
        .app_config_dir()
        .map(|d| d.join("settings.json"))
        .map_err(|e| format!("cannot find the settings folder: {e}"))
}

#[tauri::command]
pub async fn get_settings(app: AppHandle) -> Result<crate::settings::Settings, String> {
    blocking(move || Ok(crate::settings::Settings::load(&settings_path(&app)?))).await
}

#[tauri::command]
pub async fn set_settings(
    app: AppHandle,
    rescan: State<'_, Rescan>,
    settings: crate::settings::Settings,
) -> Result<(), String> {
    blocking(move || {
        let path = settings_path(&app)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot save settings: {e}"))?;
        }
        settings
            .save(&path)
            .map_err(|e| format!("cannot save settings: {e}"))
    })
    .await
    // A changed setting (auto check, a notice kind) applies at once.
    .inspect(|_| rescan.poke())
}

/// `None` when apiward is not installed (a development run).
#[tauri::command]
pub async fn get_launch_at_login() -> Result<Option<bool>, String> {
    blocking(crate::login::launch_at_login).await
}

#[tauri::command]
pub async fn set_launch_at_login(on: bool) -> Result<(), String> {
    blocking(move || crate::login::set_launch_at_login(on)).await
}

/// Whether the first-run screen has been shown. Read from the shared state.
#[tauri::command]
pub fn get_welcome(shared: State<'_, crate::scheduler::SharedState>) -> bool {
    shared
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .welcomed
}

/// Records that the first-run screen was dealt with. Goes through the shared
/// state and saves it like the scheduler does, so neither overwrites the other.
#[tauri::command]
pub fn set_welcomed(app: AppHandle, shared: State<'_, crate::scheduler::SharedState>) {
    let mut cur = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    cur.mark_welcomed();
    crate::scheduler::save_state(&app, &cur);
}

/// The last route sent with the `navigate` event. The event can fire before
/// the page has loaded and is then lost, so the page takes this on mount.
#[derive(Debug, Default)]
pub struct PendingRoute(Mutex<Option<String>>);

impl PendingRoute {
    /// Replaces any route not taken yet.
    pub fn store(&self, route: &str) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(route.to_string());
    }

    /// Returns the stored route and clears it.
    pub fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

#[tauri::command]
pub fn take_pending_route(pending: State<'_, PendingRoute>) -> Option<String> {
    pending.take()
}

#[cfg(test)]
mod pending_route_tests {
    use super::PendingRoute;

    #[test]
    fn store_overwrites_and_take_clears() {
        let p = PendingRoute::default();
        assert_eq!(p.take(), None);
        p.store("#/keys");
        p.store("#/keys/openai%2Fprod");
        assert_eq!(p.take().as_deref(), Some("#/keys/openai%2Fprod"));
        assert_eq!(p.take(), None);
    }
}
