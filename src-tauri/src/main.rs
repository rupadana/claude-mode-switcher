// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(code) = claude_mode_switcher_lib::cli() {
        std::process::exit(code);
    }
    claude_mode_switcher_lib::run()
}
