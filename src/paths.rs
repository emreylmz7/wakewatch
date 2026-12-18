//! Where Wakewatch keeps its files.

use std::env;
use std::path::PathBuf;

fn local_app_data() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Journal and reports. `WAKEWATCH_DIR` overrides it (handy for tests).
pub fn data_dir() -> PathBuf {
    match env::var_os("WAKEWATCH_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => local_app_data().join("Wakewatch"),
    }
}

pub fn journal() -> PathBuf {
    data_dir().join("journal.log")
}

pub fn old_journal() -> PathBuf {
    data_dir().join("journal.1.log")
}

pub fn reports_dir() -> PathBuf {
    data_dir().join("reports")
}

/// Where `wakewatch install` copies the two programs.
pub fn install_dir() -> PathBuf {
    local_app_data().join("Programs").join("Wakewatch")
}

fn settings_file() -> PathBuf {
    data_dir().join("settings.txt")
}

/// A `key=value` line from settings.txt.
pub fn setting(key: &str) -> Option<String> {
    std::fs::read_to_string(settings_file())
        .ok()?
        .lines()
        .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('=').map(|v| v.trim().to_owned()))
}

/// Set one key in settings.txt, keeping the others.
pub fn set_setting(key: &str, value: &str) {
    let old = std::fs::read_to_string(settings_file()).unwrap_or_default();
    let mut out: String = old
        .lines()
        .filter(|l| l.trim().split('=').next() != Some(key) && !l.trim().is_empty())
        .map(|l| format!("{l}\n"))
        .collect();
    out.push_str(&format!("{key}={value}\n"));
    let _ = std::fs::create_dir_all(data_dir());
    let _ = std::fs::write(settings_file(), out);
}
