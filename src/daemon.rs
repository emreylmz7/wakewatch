//! The background recorder: a hidden window that hears power events.
//!
//! Windows sends sleep, wake, power and shutdown notices to top-level
//! windows, so we create one and never show it.

use crate::report::{self, Previous};
use crate::{journal, lidguard, sys, time, ui};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
    PostQuitMessage, RegisterClassExW, SetTimer, TranslateMessage, WNDCLASSEXW,
};

pub const WINDOW_CLASS: &str = "WakewatchRecorder";
const MUTEX_NAME: &str = "Local\\WakewatchRecorder";
const SAMPLE_MS: u32 = 30_000;
const TIMER_SAMPLE: usize = 1;

const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
const WM_TIMER: u32 = 0x0113;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;
const ENDSESSION_LOGOFF: isize = 0x8000_0000;
const ERROR_ALREADY_EXISTS: u32 = 183;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct State {
    /// Battery and time when we went to sleep, to measure drain overnight.
    suspended: Option<(i64, Option<u8>)>,
    last_ac: Option<bool>,
    ended: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    suspended: None,
    last_ac: None,
    ended: false,
});

fn sample(kind: &str, extra: Vec<(&str, String)>) {
    let power = sys::power();
    let mut fields = power.fields();
    fields.extend(extra);
    journal::write(kind, &fields);
    if let Ok(mut st) = STATE.lock() {
        st.last_ac = power.ac;
    }
}

fn on_suspend() {
    let power = sys::power();
    if let Ok(mut st) = STATE.lock() {
        st.suspended = Some((time::unix_now(), power.battery));
    }
    journal::write("suspend", &power.fields());
}

fn on_resume() {
    let power = sys::power();
    let mut fields = power.fields();
    let before = STATE.lock().ok().and_then(|mut st| st.suspended.take());
    if let Some((since, battery_before)) = before {
        let slept = time::unix_now() - since;
        fields.push(("slept", journal::q(&time::human_duration(slept))));
        if let (Some(a), Some(b)) = (battery_before, power.battery) {
            let hours = slept as f64 / 3600.0;
            if hours >= 0.25 && a > b {
                let rate = (a - b) as f64 / hours;
                fields.push(("drain_per_hour", journal::q(&format!("{rate:.1}%"))));
            }
        }
    }
    journal::write("resume", &fields);
    // Asking powercfg takes a moment; do it off the window thread.
    std::thread::spawn(|| {
        if let Some(src) = sys::last_wake() {
            journal::write("wake_source", &[("source", journal::q(&src))]);
        }
    });
}

fn end(kind: &str, note: Option<&str>) {
    let mut st = match STATE.lock() {
        Ok(st) => st,
        Err(_) => return,
    };
    if st.ended {
        return;
    }
    st.ended = true;
    drop(st);
    let mut fields = sys::power().fields();
    if let Some(n) = note {
        fields.push(("note", journal::q(n)));
    }
    journal::write(kind, &fields);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if let Some(result) = ui::handle(hwnd, msg, wparam, lparam) {
        return result;
    }
    match msg {
        WM_TIMER if wparam == TIMER_SAMPLE => {
            sample("sample", Vec::new());
            ui::check_trip();
            ui::check_idle();
        }
        WM_TIMER if wparam == lidguard::TIMER_LID => lidguard::tick(hwnd),
        WM_POWERBROADCAST => match wparam {
            PBT_APMSUSPEND => {
                lidguard::on_suspend();
                on_suspend();
            }
            PBT_POWERSETTINGCHANGE => {
                if lidguard::on_setting_change(hwnd, lparam) == Some(true) {
                    if let Some((_, minutes, held)) = lidguard::take_report() {
                        let mut body = crate::trf!(
                            "With the lid closed and on battery, your PC stayed awake for {minutes} min. Wakewatch hibernated it to save the battery.",
                            "Kapak kapalı ve pildeyken bilgisayar {minutes} dk uyanık kaldı. Wakewatch pili korumak için hazırda beklemeye aldı."
                        );
                        if let Some(h) = held {
                            body.push(' ');
                            body.push_str(&crate::trf!("Kept awake by: {}.", "Uyanık tutan: {}.", h.as_str()));
                        }
                        ui::notify(crate::tr!("Hibernated in the bag", "Çantada hazırda beklemeye alındı"), &body);
                        ui::refresh();
                    }
                }
                return 1;
            }
            PBT_APMRESUMEAUTOMATIC => {
                on_resume();
                lidguard::on_resume(hwnd);
                ui::after_wake(hwnd);
            }
            PBT_APMPOWERSTATUSCHANGE => {
                let now = sys::power().ac;
                let changed = STATE.lock().map(|st| st.last_ac != now).unwrap_or(false);
                if changed {
                    let what = if now == Some(true) { "plugged in" } else { "unplugged" };
                    sample("power", vec![("note", journal::q(what))]);
                }
            }
            _ => {}
        },
        WM_QUERYENDSESSION => return 1,
        WM_ENDSESSION if wparam != 0 => {
            let logoff = lparam & ENDSESSION_LOGOFF != 0;
            end("shutdown", Some(if logoff { "sign out" } else { "Windows shutdown or restart" }));
        }
        WM_CLOSE => {
            end("stop", Some("recorder stopped"));
            unsafe { DestroyWindow(hwnd) };
            return 0;
        }
        WM_DESTROY => {
            ui::shutdown();
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Run until Windows shuts down or `wakewatch stop` closes us.
/// Returns `false` when another recorder is already running.
/// Ask the running recorder to show a sample notification.
pub fn notify_test() -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    let hwnd = unsafe { FindWindowW(wide(WINDOW_CLASS).as_ptr(), std::ptr::null()) };
    if hwnd.is_null() {
        return 1;
    }
    unsafe { PostMessageW(hwnd, ui::WM_NOTIFY_TEST, 0, 0) };
    0
}

pub fn run() -> bool {
    crate::lang::init();
    let mutex_name = wide(MUTEX_NAME);
    unsafe {
        let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
        if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            return false;
        }
    }

    // Draw the tray icon and window sharply on high-DPI screens.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    ui::register_app();

    let boot = sys::boot_ts();
    let mut crash = None;
    match report::check_previous(boot) {
        Previous::Crash { report, summary } => {
            journal::write("crash_found", &[("report", journal::q(&report.display().to_string()))]);
            crash = Some((summary, report));
        }
        Previous::RecorderLost { last_ts } => journal::write(
            "note",
            &[("note", journal::q(&format!(
                "recorder was not running since {}; Windows did not restart",
                time::local_string(last_ts)
            )))],
        ),
        Previous::FirstRun | Previous::Clean => {}
    }

    let mut extra = vec![
        ("version", journal::q(crate::VERSION)),
        ("boot", journal::q(&time::local_string(boot))),
    ];
    if let Some(plan) = sys::power_plan() {
        extra.push(("plan", journal::q(&plan)));
    }
    sample("start", extra);

    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(WINDOW_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);
        // A plain top-level window that is never shown: it still gets broadcasts.
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            journal::write("note", &[("note", journal::q("could not create the hidden window"))]);
            return true;
        }
        SetTimer(hwnd, TIMER_SAMPLE, SAMPLE_MS, None);
        ui::init(hwnd);
        lidguard::register(hwnd);
        if let Some((summary, report)) = crash {
            ui::crash_found(&summary, report);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}
