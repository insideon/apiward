//! The apiward menu bar app. The webview only gets the read-only commands
//! below and `core:default`; every daemon request goes through
//! `apiward_core::client`, which checks the socket peer first.

#[cfg(all(not(debug_assertions), not(feature = "custom-protocol")))]
compile_error!("release builds of apiward-app must enable the custom-protocol feature");

pub mod api;
pub mod commands;
pub mod daemon;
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
        .invoke_handler(tauri::generate_handler![
            commands::list_keys,
            commands::show_key,
            commands::call_log,
            commands::stats,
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
