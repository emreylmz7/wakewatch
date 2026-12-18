//! Lid guard: on battery, with the lid closed, the PC should not be awake.
//!
//! The "hot bag" happens two ways: the PC never went to sleep when the lid
//! closed (a program held it awake, or the lid is set to "Do nothing"), or it
//! slept and something woke it up in the bag. Either way, once it has been
//! awake with the lid closed for a while, we hibernate it. After a wake with
//! the lid closed and nobody touching it, we step in sooner. Hibernate rather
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
/// Woke up with the lid closed and nobody has touched it: no need to wait long.
const GRACE_WOKE_SECS: i64 = 45;
/// Input this soon after the wake is the bump that woke it, not a person.
const WAKE_INPUT_SECS: i64 = 5;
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

/// What kept it awake, as a short text (a fixed buffer keeps `State` `Copy`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeldBy([u8; 160], usize);

impl HeldBy {
    fn new(s: &str) -> Self {
        let mut b = [0u8; 160];
        let mut n = s.len().min(160);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        b[..n].copy_from_slice(&s.as_bytes()[..n]);
        HeldBy(b, n)
    }
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0[..self.1]).unwrap_or("")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// `Some(ts)`: the lid is closed, and the PC has been awake since `ts`
    /// (when the lid closed, or when it woke with the lid closed).
    pub awake_closed_since: Option<i64>,
    pub lid_closed: bool,
    pub last_action: Option<i64>,
    /// Set when we hibernated it; reported when the lid opens again.
    pub pending_report: Option<(i64, i64, Option<HeldBy>)>,
    /// Windows has told us the lid state at least once (it does so right
    /// after we register).
    pub known: bool,
    /// The clock started at a wake with the lid already closed.
    pub woke_closed: bool,
}

/// Decide whether to step in now. `last_input` is when a key or the mouse
/// was last used. Pure, so it can be tested.
pub fn should_act(st: &State, now: i64, on_battery: bool, action: LidAction, last_input: i64) -> bool {
    let Some(since) = st.awake_closed_since else { return false };
    if !st.lid_closed || !on_battery {
        return false;
    }
    if st.last_action.is_some_and(|t| now - t < COOLDOWN_SECS) {
        return false;
    }
    let untouched = last_input <= since + WAKE_INPUT_SECS;
    let grace = if action == LidAction::DoNothing {
        GRACE_DO_NOTHING_SECS
    } else if st.woke_closed && untouched {
        GRACE_WOKE_SECS
    } else {
        GRACE_SECS
    };
    now - since >= grace
}

/// When a key or the mouse was last used, in Unix seconds.
pub fn last_input(now: i64) -> i64 {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return 0;
    }
    // Both counters are milliseconds since boot; the 32-bit one wraps.
    let idle_ms = (unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() }).wrapping_sub(info.dwTime);
    now - i64::from(idle_ms / 1000)
}

static STATE: Mutex<State> = Mutex::new(State {
    awake_closed_since: None,
    lid_closed: false,
    last_action: None,
    pending_report: None,
    known: false,
    woke_closed: false,
});

/// On unless the user turned it off from the tray menu.
pub fn enabled() -> bool {
    paths::setting("lid_guard").as_deref() != Some("off")
}

pub fn set_enabled(on: bool) {
    paths::set_setting("lid_guard", if on { "on" } else { "off" });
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
        if open || st.awake_closed_since.is_none() {
            st.woke_closed = false;
        }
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
                st.woke_closed = true;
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
pub fn take_report() -> Option<(i64, i64, Option<HeldBy>)> {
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
    if !should_act(&st, now, on_battery, action, last_input(now)) {
        return;
    }
    let since = st.awake_closed_since.unwrap_or(now);
    let minutes = ((now - since) / 60).max(1);
    if let Ok(mut s) = STATE.lock() {
        s.last_action = Some(now);
        s.pending_report = Some((now, minutes, None));
    }
    let mut fields = power.fields();
    fields.push(("awake_min", minutes.to_string()));
    fields.push(("lid_setting", journal::q(&format!("{action:?}"))));
    // Asking what held it awake takes a moment: not on the window's thread.
    std::thread::spawn(move || {
        let held = crate::fixes::holders_quietly().map(|h| crate::fixes::holders_text(&h)).filter(|s| !s.is_empty());
        if let Some(h) = &held {
            fields.push(("held_by", journal::q(h)));
            if let Ok(mut s) = STATE.lock() {
                s.pending_report = Some((now, minutes, Some(HeldBy::new(h))));
            }
        }
        journal::write("lid_guard", &fields);
        enable_shutdown_privilege();
        // Hibernate; wake-up events off so a bump of the mouse cannot wake it.
        let ok = unsafe { SetSuspendState(1, 0, 1) } != 0;
        if !ok {
            journal::write("note", &[("note", journal::q("lid guard: Windows refused to hibernate"))]);
        }
    });
}

/// Seconds of no input after which Windows turns the screen off or sleeps,
/// whichever comes first (`0`: never).
pub fn idle_timeout(on_battery: bool) -> u32 {
    use windows_sys::Win32::System::Power::PowerReadACValueIndex;
    const SUB_VIDEO: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99);
    const VIDEOIDLE: GUID = GUID::from_u128(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e);
    const SUB_SLEEP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
    const STANDBYIDLE: GUID = GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da);
    unsafe {
        let mut scheme = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) != 0 || scheme.is_null() {
            return 0;
        }
        let read = |sub: &GUID, setting: &GUID| {
            let mut v = 0u32;
            let err = if on_battery {
                PowerReadDCValueIndex(std::ptr::null_mut(), scheme, sub, setting, &mut v)
            } else {
                PowerReadACValueIndex(std::ptr::null_mut(), scheme, sub, setting, &mut v)
            };
            if err == 0 { v } else { 0 }
        };
        let (screen, sleep) = (read(&SUB_VIDEO, &VIDEOIDLE), read(&SUB_SLEEP, &STANDBYIDLE));
        windows_sys::Win32::Foundation::LocalFree(scheme.cast());
        [screen, sleep].into_iter().filter(|&s| s > 0).min().unwrap_or(0)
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
        assert!(!should_act(&closed(1000), 1000 + 60, true, LidAction::Sleep, 0));
        assert!(should_act(&closed(1000), 1000 + 120, true, LidAction::Sleep, 0));
        assert!(!should_act(&closed(1000), 1000 + 200, true, LidAction::DoNothing, 0));
        assert!(should_act(&closed(1000), 1000 + 300, true, LidAction::DoNothing, 0));
    }

    #[test]
    fn sooner_after_an_untouched_wake() {
        let woke = State { woke_closed: true, ..closed(1000) };
        assert!(!should_act(&woke, 1000 + 30, true, LidAction::Hibernate, 0));
        assert!(should_act(&woke, 1000 + 45, true, LidAction::Hibernate, 0));
        // Touched since the wake: the usual wait.
        assert!(should_act(&woke, 1000 + 45, true, LidAction::Hibernate, 1003));
        assert!(!should_act(&woke, 1000 + 70, true, LidAction::Hibernate, 1020));
        assert!(should_act(&woke, 1000 + 120, true, LidAction::Hibernate, 1020));
    }

    #[test]
    fn never_when_plugged_in_or_open() {
        assert!(!should_act(&closed(0), 10_000, false, LidAction::Sleep, 0));
        let open = State { lid_closed: false, ..closed(0) };
        assert!(!should_act(&open, 10_000, true, LidAction::Sleep, 0));
        assert!(!should_act(&State::default(), 10_000, true, LidAction::Sleep, 0));
    }

    #[test]
    fn cooldown() {
        let st = State { last_action: Some(9_900), ..closed(0) };
        assert!(!should_act(&st, 10_000, true, LidAction::Sleep, 0));
        assert!(should_act(&st, 9_900 + COOLDOWN_SECS, true, LidAction::Sleep, 0));
    }
}
