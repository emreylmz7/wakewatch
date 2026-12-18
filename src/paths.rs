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
