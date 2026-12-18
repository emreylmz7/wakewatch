//! Lid guard: on battery, with the lid closed, the PC should not be awake.
//!
//! The "hot bag" happens two ways: the PC never went to sleep when the lid
//! closed (a program held it awake, or the lid is set to "Do nothing"), or it
//! slept and something woke it up in the bag. Either way, once it has been
//! awake with the lid closed for a while, we hibernate it. Hibernate rather
//! than sleep: it uses no battery and it cannot crash in its sleep.
//!
//! Plugged in, nothing happens: a closed lid with an external screen is normal.

use crate::{journal, paths, sys, time};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Power::{
    POWERBROADCAST_SETTING, PowerGetActiveScheme, PowerReadDCValueIndex,
    RegisterPowerSettingNotification, SetSuspendState,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_WINDOW_HANDLE, KillTimer, SetTimer,
};

pub const TIMER_LID: usize = 5;
const GUID_LIDSWITCH_STATE_CHANGE: GUID = GUID::from_u128(0xba3e0f4d_b817_4094_a2d1_d56379e6a0f3);
const GUID_LIDCLOSE_ACTION: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);
const GUID_SYSTEM_BUTTON_SUBGROUP: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
const TICK_MS: u32 = 15_000;
/// Windows should have slept on its own by now.
const GRACE_SECS: i64 = 120;
/// The lid is set to "Do nothing": give a longer while before stepping in.
const GRACE_DO_NOTHING_SECS: i64 = 300;
/// Never act twice within this time (e.g. if hibernate keeps failing).
const COOLDOWN_SECS: i64 = 300;

/// What the lid close button is set to do on battery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LidAction {
    DoNothing,
    Sleep,
    Hibernate,
    ShutDown,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// `Some(ts)`: the lid is closed, and the PC has been awake since `ts`
    /// (when the lid closed, or when it woke with the lid closed).
    pub awake_closed_since: Option<i64>,
    pub lid_closed: bool,
    pub last_action: Option<i64>,
    /// Set when we hibernated it; reported when the lid opens again.
    pub pending_report: Option<(i64, i64)>,
    /// Windows has told us the lid state at least once (it does so right
    /// after we register).
    pub known: bool,
}

/// Decide whether to step in now. Pure, so it can be tested.
pub fn should_act(st: &State, now: i64, on_battery: bool, action: LidAction) -> bool {
    let Some(since) = st.awake_closed_since else { return false };
    if !st.lid_closed || !on_battery {
        return false;
    }
    if st.last_action.is_some_and(|t| now - t < COOLDOWN_SECS) {
        return false;
    }
    let grace = if action == LidAction::DoNothing { GRACE_DO_NOTHING_SECS } else { GRACE_SECS };
    now - since >= grace
}

static STATE: Mutex<State> = Mutex::new(State {
    awake_closed_since: None,
    lid_closed: false,
    last_action: None,
    pending_report: None,
    known: false,
});

fn settings_file() -> std::path::PathBuf {
    paths::data_dir().join("settings.txt")
}

/// On unless the user turned it off from the tray menu.
pub fn enabled() -> bool {
    !std::fs::read_to_string(settings_file())
        .unwrap_or_default()
        .lines()
        .any(|l| l.trim() == "lid_guard=off")
}

pub fn set_enabled(on: bool) {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(settings_file(), if on { "lid_guard=on\n" } else { "lid_guard=off\n" });
    journal::write("note", &[("note", journal::q(if on { "lid guard turned on" } else { "lid guard turned off" }))]);
}

pub fn lid_action() -> LidAction {
    unsafe {
        let mut scheme = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) != 0 || scheme.is_null() {
            return LidAction::Unknown;
        }
        let mut value = u32::MAX;
        let err = PowerReadDCValueIndex(
            std::ptr::null_mut(),
            scheme,
            &GUID_SYSTEM_BUTTON_SUBGROUP,
            &GUID_LIDCLOSE_ACTION,
            &mut value,
        );
        windows_sys::Win32::Foundation::LocalFree(scheme.cast());
        match (err, value) {
            (0, 0) => LidAction::DoNothing,
            (0, 1) => LidAction::Sleep,
            (0, 2) => LidAction::Hibernate,
            (0, 3) => LidAction::ShutDown,
            _ => LidAction::Unknown,
        }
    }
}

/// Ask Windows to tell us when the lid opens or closes. Windows answers at
/// once with the current state.
pub fn register(hwnd: HWND) {
    let handle = unsafe {
        RegisterPowerSettingNotification(hwnd as HANDLE, &GUID_LIDSWITCH_STATE_CHANGE, DEVICE_NOTIFY_WINDOW_HANDLE)
    };
    if handle == 0 {
        journal::write("note", &[("note", journal::q("lid guard: Windows would not report the lid"))]);
    }
}

/// `WM_POWERBROADCAST` / `PBT_POWERSETTINGCHANGE`. Returns `Some(open)` for a
/// lid change, after updating our state.
pub fn on_setting_change(hwnd: HWND, lparam: isize) -> Option<bool> {
    let setting = unsafe { &*(lparam as *const POWERBROADCAST_SETTING) };
    let g = setting.PowerSetting;
    let lid = GUID_LIDSWITCH_STATE_CHANGE;
    if (g.data1, g.data2, g.data3, g.data4) != (lid.data1, lid.data2, lid.data3, lid.data4) || setting.DataLength < 4 {
        return None;
    }
    let value = unsafe { std::ptr::read_unaligned(setting.Data.as_ptr().cast::<u32>()) };
    let open = value != 0;
    let now = time::unix_now();
    let changed = {
        let mut st = STATE.lock().ok()?;
        let changed = !st.known || st.lid_closed == open;
        st.known = true;
        st.lid_closed = !open;
        st.awake_closed_since = if open { None } else { st.awake_closed_since.or(Some(now)) };
        changed
    };
    if changed {
        journal::write("lid", &[("lid", journal::q(if open { "open" } else { "closed" }))]);
    }
    if open {
        unsafe { KillTimer(hwnd, TIMER_LID) };
    } else {
        unsafe { SetTimer(hwnd, TIMER_LID, TICK_MS, None) };
    }
    Some(open)
}

/// The PC is going to sleep or hibernate: it is not awake any more.
pub fn on_suspend() {
    if let Ok(mut st) = STATE.lock() {
        st.awake_closed_since = None;
    }
}

/// The PC woke up. If the lid is still closed, the clock starts again.
pub fn on_resume(hwnd: HWND) {
    let closed = STATE
        .lock()
        .map(|mut st| {
            if st.lid_closed {
                st.awake_closed_since = Some(time::unix_now());
            }
            st.lid_closed
        })
        .unwrap_or(false);
    if closed {
        unsafe { SetTimer(hwnd, TIMER_LID, TICK_MS, None) };
    }
}

/// Take back the report of what we did while the lid was closed, if any:
/// `(when, minutes awake)`.
pub fn take_report() -> Option<(i64, i64)> {
    STATE.lock().ok().and_then(|mut st| st.pending_report.take())
}

fn enable_shutdown_privilege() {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) == 0 {
            return;
        }
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        if LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN_NAME, &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        }
        CloseHandle(token);
    }
}

/// Every 15 seconds while the lid is closed.
pub fn tick(hwnd: HWND) {
    let now = time::unix_now();
    let st = match STATE.lock() {
        Ok(st) => *st,
        Err(_) => return,
    };
    if !st.lid_closed {
        unsafe { KillTimer(hwnd, TIMER_LID) };
        return;
    }
    if !enabled() {
        return;
    }
    let power = sys::power();
    let on_battery = power.ac == Some(false);
    let action = lid_action();
    if !should_act(&st, now, on_battery, action) {
        return;
    }
    let since = st.awake_closed_since.unwrap_or(now);
    let minutes = ((now - since) / 60).max(1);
    if let Ok(mut s) = STATE.lock() {
        s.last_action = Some(now);
        s.pending_report = Some((now, minutes));
    }
    let mut fields = power.fields();
    fields.push(("awake_min", minutes.to_string()));
    fields.push(("lid_setting", journal::q(&format!("{action:?}"))));
    journal::write("lid_guard", &fields);
    enable_shutdown_privilege();
    // Hibernate; wake-up events off so a bump of the mouse cannot wake it.
    let ok = unsafe { SetSuspendState(1, 0, 1) } != 0;
    if !ok {
        journal::write("note", &[("note", journal::q("lid guard: Windows refused to hibernate"))]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(since: i64) -> State {
        State { awake_closed_since: Some(since), lid_closed: true, ..Default::default() }
    }

    #[test]
    fn waits_for_grace() {
        assert!(!should_act(&closed(1000), 1000 + 60, true, LidAction::Sleep));
        assert!(should_act(&closed(1000), 1000 + 120, true, LidAction::Sleep));
        assert!(!should_act(&closed(1000), 1000 + 200, true, LidAction::DoNothing));
        assert!(should_act(&closed(1000), 1000 + 300, true, LidAction::DoNothing));
    }

    #[test]
    fn never_when_plugged_in_or_open() {
        assert!(!should_act(&closed(0), 10_000, false, LidAction::Sleep));
        let open = State { lid_closed: false, ..closed(0) };
        assert!(!should_act(&open, 10_000, true, LidAction::Sleep));
        assert!(!should_act(&State::default(), 10_000, true, LidAction::Sleep));
    }

    #[test]
    fn cooldown() {
        let st = State { last_action: Some(9_900), ..closed(0) };
        assert!(!should_act(&st, 10_000, true, LidAction::Sleep));
        assert!(should_act(&st, 9_900 + COOLDOWN_SECS, true, LidAction::Sleep));
    }
}
