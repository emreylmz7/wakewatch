//! Which apps used the battery, from Windows' own per-app energy estimates
//! (the Energy Estimation Engine, kept in SRUM and exported by
//! `powercfg /srumutil`). The export needs admin, so it runs behind a UAC
//! prompt; the raw file is deleted right after reading.

use crate::{journal, paths, time, winutil};
use std::collections::HashMap;
use std::fmt::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, QueryDosDeviceW, VerQueryValueW,
};

#[derive(Clone, Debug, PartialEq)]
pub struct AppUse {
    /// What the app is called (`chrome.exe`, `Claude`, `Windows`).
    pub name: String,
    /// The first full path seen, to look up a nicer name.
    pub path: Option<String>,
    /// Energy on battery, in millijoules.
    pub energy: u64,
    /// The part used while the app was not in front.
    pub background: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub apps: Vec<AppUse>,
    /// First and last day covered, `YYYY-MM-DD`.
    pub from: String,
    pub to: String,
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.apps.iter().map(|a| a.energy).sum()
    }
}

const WINDOWS: &str = "Windows";

/// Group an `AppId` under one app. `None` for rows that are not apps: the
/// processor's own energy meters and what Windows could not attribute.
fn group(app_id: &str) -> Option<(String, Option<String>)> {
    let id = app_id.trim();
    if id.is_empty() || id == "Unknown" || id.starts_with("EMI_") {
        return None;
    }
    if ["System", "System Interrupts", "MemCompression", "Idle", "Registry", "Secure System"].contains(&id) {
        return Some((WINDOWS.to_owned(), None));
    }
    if !id.contains('\\') {
        // A Store app: `Claude_1.2.3.0_x64__pzs8sxrjxfjjc`.
        let name = match id.find("__") {
            Some(_) => id.split('_').next().unwrap_or(id),
            None => id,
        };
        // `5319275A.WhatsAppDesktop` -> `WhatsAppDesktop`
        let name = name.rsplit('.').next().unwrap_or(name);
        return Some((name.to_owned(), None));
    }
    // `\Device\HarddiskVolume3\...\svchost.exe [netsvcs] [Winmgmt]`
    let path = id.split(" [").next().unwrap_or(id).trim();
    let lower = path.to_lowercase();
    if lower.contains("\\windows\\") || lower.contains("\\windows defender\\") {
        return Some((WINDOWS.to_owned(), None));
    }
    let exe = path.rsplit('\\').next().unwrap_or(path);
    Some((exe.to_owned(), Some(path.to_owned())))
}

/// Battery-time totals per app from the `/srumutil /csv` export.
pub fn parse(csv: &str) -> Usage {
    let mut lines = csv.lines();
    let Some(header) = lines.next() else { return Usage::default() };
    let cols: Vec<&str> = header.trim_start_matches('\u{feff}').split(',').map(str::trim).collect();
    let at = |name: &str| cols.iter().position(|c| c.eq_ignore_ascii_case(name));
    let (Some(stamp), Some(battery), Some(front), Some(committed), Some(total)) =
        (at("TimeStamp"), at("OnBattery"), at("Foreground"), at("Committed"), at("TotalEnergyConsumption"))
    else {
        return Usage::default();
    };
    // The app id comes first and may hold commas; the rest never do.
    let rest = cols.len() - 1;
    let mut by: HashMap<String, AppUse> = HashMap::new();
    let (mut from, mut to) = (String::new(), String::new());
    for line in lines {
        let mut parts: Vec<&str> = line.rsplitn(rest + 1, ',').map(str::trim).collect();
        if parts.len() != cols.len() {
            continue;
        }
        parts.reverse();
        let day = parts[stamp].get(..10).unwrap_or("");
        if !day.is_empty() {
            if from.is_empty() || day < from.as_str() {
                from = day.to_owned();
            }
            if day > to.as_str() {
                to = day.to_owned();
            }
        }
        if !parts[battery].eq_ignore_ascii_case("true") || !parts[committed].eq_ignore_ascii_case("true") {
            continue;
        }
        let Some((name, path)) = group(parts[0]) else { continue };
        let Ok(energy) = parts[total].parse::<u64>() else { continue };
        let e = by.entry(name.to_lowercase()).or_insert_with(|| AppUse { name, path, energy: 0, background: 0 });
        e.energy += energy;
        if !parts[front].eq_ignore_ascii_case("true") {
            e.background += energy;
        }
    }
    let mut apps: Vec<AppUse> = by.into_values().filter(|a| a.energy > 0).collect();
    apps.sort_by(|a, b| b.energy.cmp(&a.energy));
    Usage { apps, from, to }
}

// ---------------------------------------------------------------- names

/// `\Device\HarddiskVolume3\x` -> `C:\x`.
fn dos_path(path: &str) -> Option<String> {
    for letter in b'A'..=b'Z' {
        let drive = format!("{}:", letter as char);
        let mut buf = [0u16; 260];
        let n = unsafe { QueryDosDeviceW(winutil::wide(&drive).as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            continue;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
        let device = String::from_utf16_lossy(&buf[..end]);
        if let Some(rest) = path.strip_prefix(&device) {
            if rest.starts_with('\\') {
                return Some(format!("{drive}{rest}"));
            }
        }
    }
    None
}

/// The program's own description (`Google Chrome`), if it has one.
fn description(file: &str) -> Option<String> {
    let w = winutil::wide(file);
    unsafe {
        let size = GetFileVersionInfoSizeW(w.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        let mut langs = vec![(0x0409u16, 0x04B0u16)];
        if VerQueryValueW(data.as_ptr().cast(), winutil::wide(r"\VarFileInfo\Translation").as_ptr(), &mut ptr, &mut len) != 0
            && len >= 4
        {
            let p = ptr as *const u16;
            langs.insert(0, (*p, *p.add(1)));
        }
        for (lang, cp) in langs {
            let key = format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription");
            if VerQueryValueW(data.as_ptr().cast(), winutil::wide(&key).as_ptr(), &mut ptr, &mut len) != 0 && len > 1 {
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr as *const u16, len as usize - 1));
                let s = s.trim().to_owned();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }
}

fn nice_name(a: &AppUse) -> String {
    a.path
        .as_deref()
        .and_then(dos_path)
        .and_then(|p| description(&p))
        .filter(|d| d.len() <= 40)
        .unwrap_or_else(|| a.name.clone())
}

// ---------------------------------------------------------------- report

fn day(s: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let m: usize = s.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(0);
    let d: u32 = s.get(8..10).and_then(|d| d.parse().ok()).unwrap_or(0);
    match MONTHS.get(m.wrapping_sub(1)) {
        Some(name) if d > 0 => format!("{d} {name}"),
        _ => s.to_owned(),
    }
}

/// `(name, percent)` for the biggest users, with display names resolved.
pub fn shares(u: &Usage, names: impl Fn(&AppUse) -> String) -> Vec<(String, f64, f64)> {
    let total = u.total().max(1) as f64;
    u.apps
        .iter()
        .map(|a| (names(a), a.energy as f64 / total * 100.0, a.background as f64 / total * 100.0))
        .collect()
}

pub fn report(u: &Usage, rows: &[(String, f64, f64)]) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "WHAT USED THE BATTERY\n=====================\n");
    if rows.is_empty() {
        let _ = writeln!(o, "Windows has no on-battery records for the last few days.");
        return o;
    }
    let _ = writeln!(o, "On battery, {} to {}. Share of the energy apps used:\n", day(&u.from), day(&u.to));
    for (name, pct, bg) in rows.iter().take(15) {
        if *pct < 0.5 {
            break;
        }
        let note = if *bg >= 1.0 && *bg >= pct / 2.0 { format!("   ({bg:.0}% while in the background)") } else { String::new() };
        let _ = writeln!(o, "  {pct:>3.0}%  {name}{note}");
    }
    let _ = writeln!(
        o,
        "\nThis is Windows' own estimate. The screen's energy counts for the app in front,\n\
         so the apps you use most come first. Look for apps that use a lot while in the\n\
         background, or ones you did not expect: closing them saves battery.\n\
         \"Windows\" is the system itself: services, antivirus, drivers."
    );
    o
}

/// The report for an export already on disk (for trying things out).
pub fn report_from_file(path: &str) -> String {
    let u = parse(&String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()));
    report(&u, &shares(&u, nice_name))
}

/// `Most battery use lately: Google Chrome 46%, Claude 10%.` from the last
/// check, if it was in the last two weeks.
pub fn summary_line(now: i64) -> Option<String> {
    let (checked, apps) = last_summary()?;
    if now - checked > 14 * 86_400 || apps.is_empty() {
        return None;
    }
    let list: Vec<String> = apps.iter().map(|(n, p)| format!("{n} {p:.0}%")).collect();
    Some(format!("Most battery use lately: {}.", list.join(", ")))
}

fn summary_file() -> PathBuf {
    paths::data_dir().join("app-energy.txt")
}

/// The top apps from the last check: `(checked at, [(name, percent)])`.
pub fn last_summary() -> Option<(i64, Vec<(String, f64)>)> {
    let text = std::fs::read_to_string(summary_file()).ok()?;
    let mut lines = text.lines();
    let checked = lines.next()?.strip_prefix("checked=")?.parse().ok()?;
    let apps = lines
        .filter_map(|l| {
            let (pct, name) = l.split_once('\t')?;
            Some((name.to_owned(), pct.parse().ok()?))
        })
        .collect();
    Some((checked, apps))
}

/// Turn an export into the report and the summary, both in `dir`, and
/// delete the export.
fn from_export(csv: &Path, dir: &Path) -> PathBuf {
    let raw = std::fs::read(csv).unwrap_or_default();
    let _ = std::fs::remove_file(csv);
    let text = match raw.as_slice() {
        [0xFF, 0xFE, rest @ ..] => {
            String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        }
        _ => String::from_utf8_lossy(&raw).into_owned(),
    };
    let usage = parse(&text);
    let rows = shares(&usage, nice_name);
    let path = dir.join("battery-apps.txt");
    let _ = std::fs::write(&path, report(&usage, &rows).replace('\n', "\r\n"));
    let mut s = format!("checked={}\n", time::unix_now());
    for (name, pct, _) in rows.iter().take(3) {
        let _ = writeln!(s, "{pct:.1}\t{name}");
    }
    let _ = std::fs::write(dir.join("app-energy.txt"), s);
    journal::write("app_energy", &[("apps", usage.apps.len().to_string()), ("bytes", raw.len().to_string())]);
    path
}

fn powercfg() -> String {
    format!(r"{}\System32\powercfg.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned()))
}

/// Export and report into `dir`, already elevated (the helper's job).
pub fn produce(dir: &Path) -> Option<PathBuf> {
    let csv = dir.join("srum-export.csv");
    let _ = std::fs::remove_file(&csv);
    let ok = std::process::Command::new(powercfg())
        .args(["/srumutil", "/output", &csv.display().to_string(), "/csv"])
        .creation_flags(0x0800_0000)
        .status()
        .is_ok_and(|s| s.success());
    ok.then(|| from_export(&csv, dir))
}

/// Ask Windows for the estimates (through the helper, else UAC), write the
/// report and remember the top apps. `None` if the prompt was declined.
pub fn check(owner: HWND) -> Option<PathBuf> {
    let dir = paths::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if crate::helper::run("energy") == Some(0) {
        let from = crate::helper::out_dir();
        for f in ["battery-apps.txt", "app-energy.txt"] {
            let _ = std::fs::copy(from.join(f), dir.join(f));
        }
        return Some(dir.join("battery-apps.txt"));
    }
    let csv = dir.join("srum-export.csv");
    let _ = std::fs::remove_file(&csv);
    winutil::run_elevated(owner, &powercfg(), &format!("/srumutil /output \"{}\" /csv", csv.display()))?;
    Some(from_export(&csv, &dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSV: &str = "AppId, UserId, TimeStamp, OnBattery, Foreground, Committed, TotalEnergyConsumption
\\Device\\HarddiskVolume3\\Program Files\\Google\\Chrome\\Application\\chrome.exe, S-1, 2026-12-11T17:39:44.0000, TRUE, TRUE, TRUE, 600
\\Device\\HarddiskVolume3\\Program Files\\Google\\Chrome\\Application\\chrome.exe, S-1, 2026-12-12T10:00:00.0000, TRUE, FALSE, TRUE, 200
Claude_19.9903.1.0_x64__pzs8sxrjxfjjc, S-1, 2026-12-12T10:00:00.0000, TRUE, TRUE, TRUE, 75
Claude_19.28495.1.0_x64__pzs8sxrjxfjjc, S-1, 2026-12-13T10:00:00.0000, TRUE, TRUE, TRUE, 75
5319275A.WhatsAppDesktop_2.0.0.0_x64__cv1g1gvanyjgm, S-1, 2026-12-13T10:00:00.0000, TRUE, TRUE, TRUE, 0
\\Device\\HarddiskVolume3\\Windows\\System32\\svchost.exe [netsvcs] [Winmgmt], S-1, 2026-12-13T10:00:00.0000, TRUE, FALSE, TRUE, 30
System Interrupts, S-1, 2026-12-13T10:00:00.0000, TRUE, FALSE, TRUE, 20
Unknown, S-1, 2026-12-13T10:00:00.0000, TRUE, FALSE, TRUE, 9999
EMI_RAPL_Package0_PKG, S-1, 2026-12-13T10:00:00.0000, TRUE, FALSE, TRUE, 9999
\\Device\\HarddiskVolume3\\x\\plugged.exe, S-1, 2026-12-18T10:00:00.0000, FALSE, TRUE, TRUE, 9999
\\Device\\HarddiskVolume3\\x\\pending.exe, S-1, 2026-12-14T10:00:00.0000, TRUE, TRUE, FALSE, 9999";

    #[test]
    fn groups_apps_on_battery() {
        let u = parse(CSV);
        let got: Vec<(&str, u64, u64)> = u.apps.iter().map(|a| (a.name.as_str(), a.energy, a.background)).collect();
        assert_eq!(got, [("chrome.exe", 800, 200), ("Claude", 150, 0), ("Windows", 50, 50)]);
        assert_eq!((u.from.as_str(), u.to.as_str()), ("2026-12-11", "2026-12-18"));
        let rows = shares(&u, |a| a.name.clone());
        assert_eq!(rows[0].1, 80.0);
        let r = report(&u, &rows);
        assert!(r.contains("11 Dec to 18 Dec"));
        assert!(r.contains(" 80%  chrome.exe\n"));
        assert!(r.contains("   5%  Windows   (5% while in the background)"));
        assert!(r.contains(" 15%  Claude\n"));
    }

    #[test]
    fn ignores_unknown_layout() {
        assert!(parse("a, b, c\n1, 2, 3").apps.is_empty());
        assert!(parse("").apps.is_empty());
        assert_eq!(group("5319275A.WhatsAppDesktop_2.0.0.0_x64__cv1g1gvanyjgm").unwrap().0, "WhatsAppDesktop");
    }
}
