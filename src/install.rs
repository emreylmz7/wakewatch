//! Install, start, stop, uninstall. No admin rights needed: the recorder
//! starts from the current user's `Run` key at sign-in.

use crate::daemon::{WINDOW_CLASS, wide};
use crate::paths;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Wakewatch";
const DAEMON_EXE: &str = "wakewatchd.exe";
const CLI_EXE: &str = "wakewatch.exe";
const WM_CLOSE: u32 = 0x0010;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn recorder_window() -> Option<*mut core::ffi::c_void> {
    let class = wide(WINDOW_CLASS);
    let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    (!hwnd.is_null()).then_some(hwnd)
}

pub fn is_running() -> bool {
    recorder_window().is_some()
}

/// Ask the recorder to write a clean "stop" line and exit.
pub fn stop() -> bool {
    let Some(hwnd) = recorder_window() else {
        return false;
    };
    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

pub fn start(daemon: &Path) -> io::Result<()> {
    Command::new(daemon)
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .map(|_| ())
}

fn reg(args: &[&str]) -> io::Result<bool> {
    Command::new("reg")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
}

/// The installed recorder if present, else the one next to this program.
pub fn daemon_path() -> PathBuf {
    let installed = paths::install_dir().join(DAEMON_EXE);
    if installed.exists() {
        return installed;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(DAEMON_EXE)))
        .unwrap_or(installed)
}

pub fn install() -> io::Result<PathBuf> {
    let here = std::env::current_exe()?;
    let src_dir = here.parent().unwrap_or(Path::new("."));
    let target = paths::install_dir();
    let was_running = stop();
    fs::create_dir_all(&target)?;
    for exe in [DAEMON_EXE, CLI_EXE] {
        let from = src_dir.join(exe);
        let to = target.join(exe);
        if from == to {
            continue;
        }
        fs::copy(&from, &to).map_err(|e| {
            io::Error::new(e.kind(), format!("could not copy {}: {e}", from.display()))
        })?;
    }
    let daemon = target.join(DAEMON_EXE);
    let command = format!("\"{}\"", daemon.display());
    if !reg(&["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &command, "/f"])? {
        return Err(io::Error::other("could not add the sign-in entry (reg add failed)"));
    }
    let _ = was_running;
    start(&daemon)?;
    // Keep the helper's admin copy in step (asks once, only if it is set up).
    crate::helper::refresh_copy();
    Ok(target)
}

pub fn uninstall() -> io::Result<()> {
    if crate::helper::installed() {
        let _ = crate::winutil::run_elevated(std::ptr::null_mut(), &daemon_path().display().to_string(), "--helper-uninstall");
    }
    stop();
    let _ = reg(&["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]);
    crate::ui::unregister_app();
    let daemon = paths::install_dir().join(DAEMON_EXE);
    if daemon.exists() {
        fs::remove_file(daemon)?;
    }
    Ok(())
}
