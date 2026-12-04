// Release builds on Windows would otherwise open a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    apiward_app_lib::run()
}
