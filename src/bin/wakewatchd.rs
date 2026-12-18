//! The background recorder. No console window, no tray icon: it just listens.
#![windows_subsystem = "windows"]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--helper") => std::process::exit(wakewatch::helper::job_main(args.get(1).map_or("", String::as_str))),
        Some("--helper-install") => std::process::exit(wakewatch::helper::install_main()),
        Some("--helper-uninstall") => std::process::exit(wakewatch::helper::uninstall_main()),
        Some("--notify-test") => std::process::exit(wakewatch::daemon::notify_test()),
        _ => {}
    }
    if !wakewatch::daemon::run() {
        // Another recorder is already running; nothing to do.
    }
}
