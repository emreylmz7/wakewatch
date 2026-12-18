//! The background recorder. No console window, no tray icon: it just listens.
#![windows_subsystem = "windows"]

fn main() {
    if !wakewatch::daemon::run() {
        // Another recorder is already running; nothing to do.
    }
}
