//! The apiward menu bar app. The webview gets the app commands below and no
//! plugin permissions: the dialog, opener, notification and single-instance
//! plugins are used from Rust only.
//! Every daemon request goes through `apiward_core::client`, which checks the
//! socket peer first.

#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!("release builds of apiward-app must enable the custom-protocol feature");

pub mod api;
pub mod commands;
pub mod daemon;
pub mod login;
pub mod rules;
pub mod scheduler;
pub mod settings;
pub mod state;
pub mod tray;
pub mod views;

use std::sync::{Arc, Mutex, mpsc};

use chrono::{DateTime, Duration, Utc};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

use crate::daemon::{Daemon, SocketDaemon};
use crate::scheduler::{Rescan, SharedState};
use crate::state::State;
use crate::tray::{
    MENU_KEY_PREFIX, MENU_LIST_PREFIX, MENU_OPEN, MENU_QUIT, MENU_SETTINGS, TRAY_ID,
};

const MAIN_WINDOW: &str = "main";
/// The webview listens for this and sets its location hash.
const NAVIGATE: &str = "navigate";
const LIST_ROUTE: &str = "#/keys";
const SETTINGS_ROUTE: &str = "#/settings";

/// `#/keys/{name}`, with the name percent-encoded like `encodeURIComponent`.
pub fn key_route(name: &str) -> String {
    let mut out = String::from("#/keys/");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where the window opens when the app is activated: the key of a notice sent
/// within the last hour (a click on a notification activates the app), or
/// the key list.
pub fn activation_route(
    last_notice: Option<&(String, DateTime<Utc>)>,
    now: DateTime<Utc>,
) -> String {
    match last_notice {
        Some((key, at)) if now - *at < Duration::hours(1) => key_route(key),
        _ => LIST_ROUTE.to_string(),
    }
}

fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
    // A menu bar (Accessory) app is not brought to the front by focusing its
    // window alone.
    #[cfg(target_os = "macos")]
    let _ = app.show();
}

fn open_at(app: &AppHandle, route: &str) {
    // Kept for a page that has not loaded yet and so misses the event.
    app.state::<commands::PendingRoute>().store(route);
    show_main_window(app);
    let _ = app.emit_to(MAIN_WINDOW, NAVIGATE, route);
}

/// The app was activated or "Open apiward…" was chosen. The notice key is used
/// once, so later opens go to the list.
fn open_after_activation(app: &AppHandle) {
    let route = {
        let shared = app.state::<SharedState>();
        let mut state = scheduler::lock(&shared.0);
        let route = activation_route(state.last_notice_key.as_ref(), Utc::now());
        if state.last_notice_key.take().is_some() {
            scheduler::save_state(app, &state);
        }
        route
    };
    open_at(app, &route);
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        MENU_OPEN => open_after_activation(app),
        MENU_SETTINGS => open_at(app, SETTINGS_ROUTE),
        MENU_QUIT => app.exit(0),
        _ => {
            if let Some(key) = id.strip_prefix(MENU_KEY_PREFIX) {
                open_at(app, &key_route(key));
            } else if id.starts_with(MENU_LIST_PREFIX) {
                open_at(app, LIST_ROUTE);
            }
        }
    }
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let menu = tray::initial_menu(app.handle())?;
    let (icon, _) = tray::icon(tray::TrayLevel::Normal)?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon_templated(icon)
        .tooltip("apiward")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}

pub fn run() {
    let daemon: Arc<dyn Daemon> = Arc::new(SocketDaemon);
    let (rescan, rescan_rx) = mpsc::channel();
    let scheduler_daemon = Arc::clone(&daemon);
    let app = tauri::Builder::default()
        .manage(daemon)
        .manage(Rescan(rescan))
        .manage(commands::PendingRoute::default())
        // Registered first, as the plugin requires: a second launch (another
        // `open` of the bundle) exits and shows this instance's window instead.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_after_activation(app)
        }))
        // Rust-side only; capabilities grant the webview none of their commands.
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                // No injected script that opens clicked links.
                .open_js_links_on_click(false)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            commands::list_keys,
            commands::show_key,
            commands::call_log,
            commands::stats,
            commands::add_key,
            commands::rotate_key,
            commands::mark_old_key_revoked,
            commands::edit_key,
            commands::remove_key,
            commands::clean_env,
            commands::check_keys,
            commands::link_preview,
            commands::link_project,
            commands::unlink_project,
            commands::pick_project_folder,
            commands::open_issue_page,
            commands::get_settings,
            commands::set_settings,
            commands::get_launch_at_login,
            commands::set_launch_at_login,
            commands::take_pending_route,
            commands::get_welcome,
            commands::set_welcomed,
        ])
        .setup(|app| {
            // Menu bar only: no Dock icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let state = scheduler::state_path(app.handle())
                .map(|p| State::load(&p))
                .unwrap_or_default();
            app.manage(SharedState(Mutex::new(state)));
            build_tray(app)?;
            scheduler::spawn(app.handle().clone(), scheduler_daemon, rescan_rx);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it; the app keeps running in the menu bar.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN_WINDOW
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building apiward");
    app.run(|app, event| {
        // Clicking a notification (or opening the app again) activates it.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event {
            open_after_activation(app);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app, event);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert_eq!(key_route("openai/prod"), "#/keys/openai%2Fprod");
        assert_eq!(key_route("my-svc/a_b"), "#/keys/my-svc%2Fa_b");
        let now: DateTime<Utc> = "2026-12-04T10:00:00Z".parse().unwrap();
        let recent = ("openai/prod".to_string(), now - Duration::minutes(59));
        assert_eq!(activation_route(Some(&recent), now), "#/keys/openai%2Fprod");
        let old = ("openai/prod".to_string(), now - Duration::minutes(60));
        assert_eq!(activation_route(Some(&old), now), "#/keys");
        assert_eq!(activation_route(None, now), "#/keys");
    }

    /// The installer and the LaunchAgent run `APP_EXECUTABLE`; the bundle's
    /// executable is named by `mainBinaryName` in tauri.conf.json.
    #[test]
    fn bundle_executable_matches_installer() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json");
        let conf: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let expected = std::path::Path::new(apiward_core::platform::macos::APP_EXECUTABLE)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(conf["mainBinaryName"].as_str(), Some(expected));
    }
}
