//! The apiward menu bar app. The webview gets the app commands below and no
//! plugin permissions: the dialog and opener plugins are used from Rust only.
//! Every daemon request goes through `apiward_core::client`, which checks the
//! socket peer first.

#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!("release builds of apiward-app must enable the custom-protocol feature");

pub mod api;
pub mod commands;
pub mod daemon;
pub mod rules;
pub mod settings;
pub mod state;
pub mod views;

use std::sync::Arc;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, WindowEvent};

use crate::daemon::{Daemon, SocketDaemon};

const MAIN_WINDOW: &str = "main";
const MENU_OPEN: &str = "open";
const MENU_QUIT: &str = "quit";

fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn build_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, MENU_OPEN, "Open apiward…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit apiward", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let icon = Image::from_bytes(include_bytes!("../icons/tray-normal.png"))?;
    TrayIconBuilder::with_id("main")
        .icon_templated(icon)
        .tooltip("apiward")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_OPEN => show_main_window(app),
            MENU_QUIT => app.exit(0),
            _ => {}
        })
        .build(app)?;
    Ok(())
}

pub fn run() {
    let daemon: Arc<dyn Daemon> = Arc::new(SocketDaemon);
    tauri::Builder::default()
        .manage(daemon)
        // Rust-side only; capabilities grant the webview none of their commands.
        .plugin(tauri_plugin_dialog::init())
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
        ])
        .setup(|app| {
            // Menu bar only: no Dock icon.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            build_tray(app)?;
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
        .run(tauri::generate_context!())
        .expect("error while running apiward");
}
