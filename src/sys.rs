//! Reading the machine: battery, power plan, boot time, Windows logs.

use crate::time;
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, PowerGetActiveScheme, PowerReadFriendlyName, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::core::GUID;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Power {
    /// 0-100, `None` when Windows does not know (or there is no battery).
    pub battery: Option<u8>,
    /// `Some(true)` when plugged in.
    pub ac: Option<bool>,
}

impl Power {
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(b) = self.battery {
            out.push(("battery", b.to_string()));
        }
        if let Some(ac) = self.ac {
            out.push(("ac", ac.to_string()));
        }
        out
    }
}

pub fn power() -> Power {
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return Power::default();
    }
    Power {
        battery: (status.BatteryLifePercent <= 100).then_some(status.BatteryLifePercent),
        ac: match status.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
    }
}

/// The friendly name of the active power plan, e.g. "Balanced".
pub fn power_plan() -> Option<String> {
    unsafe {
        let mut guid: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(std::ptr::null_mut(), &mut guid) != 0 || guid.is_null() {
            return None;
        }
        let mut size: u32 = 0;
        let null = std::ptr::null();
        PowerReadFriendlyName(std::ptr::null_mut(), guid, null, null, std::ptr::null_mut(), &mut size);
        let mut buf = vec![0u16; (size as usize).div_ceil(2).max(1)];
        let ok = PowerReadFriendlyName(
            std::ptr::null_mut(),
            guid,
            null,
            null,
            buf.as_mut_ptr().cast(),
            &mut size,
        ) == 0;
        LocalFree(guid.cast());
        if !ok {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// When Windows last started, as a Unix timestamp.
pub fn boot_ts() -> i64 {
    let uptime = unsafe { GetTickCount64() } / 1000;
    time::unix_now() - uptime as i64
}

/// Run a console tool without flashing a window; returns its text output.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = decode(&out.stdout);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Console tools print in UTF-8 or in the OEM code page; keep whatever reads.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        // Byte-for-byte keeps ASCII intact; non-ASCII letters may look odd.
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

/// What woke the PC last (`powercfg /lastwake`).
pub fn last_wake() -> Option<String> {
    run("powercfg", &["/lastwake"])
}

/// The newest "system rebooted without cleanly shutting down" event
/// (Kernel-Power 41), as XML.
pub fn kernel_power_41() -> Option<String> {
    run(
        "wevtutil",
        &[
            "qe",
            "System",
            "/q:*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)]]",
            "/c:1",
            "/rd:true",
            "/f:xml",
        ],
    )
}

/// `<Data Name='BugcheckCode'>0</Data>` -> `0`
pub fn xml_data(xml: &str, name: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let needle = format!("<Data Name={quote}{name}{quote}>");
        if let Some(i) = xml.find(&needle) {
            let rest = &xml[i + needle.len()..];
            return rest.find('<').map(|end| rest[..end].to_owned());
        }
    }
    None
}

/// `SystemTime='2026-11-28T16:36:12.123Z'` -> that string.
pub fn xml_time(xml: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let needle = format!("SystemTime={quote}");
        if let Some(i) = xml.find(&needle) {
            let rest = &xml[i + needle.len()..];
            return rest.find(quote).map(|end| rest[..end].to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_event_xml() {
        let xml = "<Event><System><TimeCreated SystemTime='2026-11-28T16:36:12.1234567Z'/></System>\
                   <EventData><Data Name='BugcheckCode'>0</Data><Data Name='SleepInProgress'>4</Data></EventData></Event>";
        assert_eq!(xml_time(xml).as_deref(), Some("2026-11-28T16:36:12.1234567Z"));
        assert_eq!(xml_data(xml, "SleepInProgress").as_deref(), Some("4"));
        assert_eq!(xml_data(xml, "Nope"), None);
    }
}
