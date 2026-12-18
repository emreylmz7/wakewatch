//! Sleep history from what Windows already logs, readable without admin rights:
//!
//! - `Power-Troubleshooter 1`: every resume, with sleep time, wake time,
//!   sleep or hibernate, and what woke the PC.
//! - `Kernel-Power 42`: every entry into sleep, with the reason (lid, idle, app).
//! - `Kernel-Power 41` with `SleepInProgress`: the PC died asleep.
//! - `powercfg /batteryreport`: battery charge when each sleep started and ended.

use crate::{sys, time};
use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Depth {
    Sleep,
    Hibernate,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Wake {
    Unknown,
    PowerButton,
    Device(String),
    Timer(String),
    /// Windows moved a long sleep into hibernate on its own; not a real wake.
    SleepToHibernate,
    Other(u32),
}

impl Wake {
    pub fn label(&self) -> String {
        match self {
            Wake::Unknown => "not recorded (usually the lid or a key)".into(),
            Wake::PowerButton => "power button".into(),
            Wake::Device(name) => format!("device: {name}"),
            Wake::Timer(owner) if owner.is_empty() => "a wake timer".into(),
            Wake::Timer(owner) => format!("wake timer: {owner}"),
            Wake::SleepToHibernate => "Windows switched sleep to hibernate".into(),
            Wake::Other(n) => format!("other (type {n})"),
        }
    }

    /// Woke without a person touching it.
    pub fn is_unattended(&self) -> bool {
        matches!(self, Wake::Device(_) | Wake::Timer(_))
    }
}

#[derive(Clone, Debug)]
pub struct Battery {
    pub start_pct: f64,
    pub end_pct: f64,
    pub on_battery: bool,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub start: i64,
    pub end: i64,
    pub depth: Depth,
    pub reason: Option<String>,
    pub wake: Wake,
    pub battery: Option<Battery>,
}

impl Session {
    pub fn duration(&self) -> i64 {
        self.end - self.start
    }

    /// Battery lost per hour, in percentage points, when on battery.
    pub fn drain_per_hour(&self) -> Option<f64> {
        let b = self.battery.as_ref()?;
        let hours = self.duration() as f64 / 3600.0;
        (b.on_battery && hours >= 0.5).then(|| ((b.start_pct - b.end_pct) / hours).max(0.0))
    }

    pub fn verdict(&self) -> Verdict {
        if let Some(rate) = self.drain_per_hour() {
            let (warn, bad) = match self.depth {
                Depth::Sleep => (2.0, 6.0),
                Depth::Hibernate => (0.5, 2.0),
            };
            if rate >= bad {
                return Verdict::Bad(format!(
                    "lost {rate:.1}% per hour - it was probably awake, not sleeping"
                ));
            }
            if rate >= warn {
                return Verdict::Warn(format!("lost {rate:.1}% per hour - more than normal"));
            }
        }
        if self.wake.is_unattended() {
            return Verdict::Warn(format!("woken by {}", self.wake.label()));
        }
        Verdict::Good
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Good,
    Warn(String),
    Bad(String),
}

/// The PC died while asleep (Kernel-Power 41 with SleepInProgress set).
#[derive(Clone, Debug)]
pub struct Crash {
    pub at: i64,
    /// 0 when there was no blue screen (the power just went away).
    pub bugcheck: i64,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    pub sessions: Vec<Session>,
    pub crashes: Vec<Crash>,
    /// Battery health: full charge as a share of the design capacity.
    pub battery_health: Option<f64>,
}

// ---------------------------------------------------------------- reading

fn run(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn query_events(xpath: &str, count: u32) -> Vec<String> {
    let text = run(
        "wevtutil",
        &["qe", "System", &format!("/q:{xpath}"), &format!("/c:{count}"), "/rd:true", "/f:xml"],
    );
    text.split("<Event ")
        .skip(1)
        .map(|chunk| format!("<Event {chunk}"))
        .collect()
}

fn data_i64(xml: &str, name: &str) -> Option<i64> {
    sys::xml_data(xml, name)?.trim().parse().ok()
}

fn data_time(xml: &str, name: &str) -> Option<i64> {
    // Windows sometimes puts invisible left-to-right marks in these values.
    let raw = sys::xml_data(xml, name)?;
    let clean: String = raw.chars().filter(|c| c.is_ascii()).collect();
    time::parse_utc_iso(&clean)
}

fn event_time(xml: &str) -> Option<i64> {
    time::parse_utc_iso(&sys::xml_time(xml)?)
}

fn wake_of(xml: &str) -> Wake {
    let text = sys::xml_data(xml, "WakeSourceText").unwrap_or_default().trim().to_owned();
    let owner = sys::xml_data(xml, "WakeTimerOwner").unwrap_or_default().trim().to_owned();
    if !owner.is_empty() {
        return Wake::Timer(owner);
    }
    match data_i64(xml, "WakeSourceType").unwrap_or(0) {
        0 => Wake::Unknown,
        1 => Wake::PowerButton,
        3 => Wake::SleepToHibernate,
        4 => Wake::Timer(text),
        5 => Wake::Device(text),
        n if !text.is_empty() => {
            let _ = n;
            Wake::Device(text)
        }
        n => Wake::Other(n as u32),
    }
}

fn reason_label(code: i64) -> String {
    match code {
        0 => "lid or power button".into(),
        4 => "Start menu or an app".into(),
        6 => "sleep turned into hibernate".into(),
        7 => "left idle".into(),
        n => format!("other (code {n})"),
    }
}

struct UsageEntry {
    ts: i64,
    kind: String,
    on_battery: bool,
    charge: f64,
    full: f64,
}

fn attr(chunk: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let i = chunk.find(&needle)? + needle.len();
    let rest = &chunk[i..];
    Some(rest[..rest.find('"')?].to_owned())
}

fn tag(xml: &str, name: &str) -> Option<f64> {
    let open = format!("<{name}>");
    let i = xml.find(&open)? + open.len();
    let rest = &xml[i..];
    rest[..rest.find('<')?].trim().parse().ok()
}

/// `(usage entries, battery health)` from `powercfg /batteryreport /xml`.
fn battery_report() -> (Vec<UsageEntry>, Option<f64>) {
    let path = std::env::temp_dir().join(format!("wakewatch-battery-{}.xml", std::process::id()));
    let path_s = path.display().to_string();
    run("powercfg", &["/batteryreport", "/xml", "/output", &path_s]);
    let xml = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);

    let health = match (tag(&xml, "DesignCapacity"), tag(&xml, "FullChargeCapacity")) {
        (Some(design), Some(full)) if design > 0.0 => Some(full / design * 100.0),
        _ => None,
    };
    let entries = xml
        .split("<UsageEntry")
        .skip(1)
        .filter_map(|chunk| {
            Some(UsageEntry {
                ts: time::parse_utc_iso(&attr(chunk, "Timestamp")?)?,
                kind: attr(chunk, "EntryType")?,
                on_battery: attr(chunk, "Ac")? == "0",
                charge: attr(chunk, "ChargeCapacity")?.parse().ok()?,
                full: attr(chunk, "FullChargeCapacity")?.parse().ok()?,
            })
        })
        .collect();
    (entries, health)
}

fn battery_for(entries: &[UsageEntry], start: i64, end: i64) -> Option<Battery> {
    let near = |e: &UsageEntry, t: i64, slack: i64| (e.ts - t).abs() <= slack;
    let first = entries
        .iter()
        .find(|e| e.kind == "Suspend" && near(e, start, 180))?;
    let last = entries
        .iter()
        .find(|e| e.ts >= end - 120 && e.ts <= end + 600 && e.kind != "Suspend")?;
    let pct = |e: &UsageEntry| if e.full > 0.0 { e.charge / e.full * 100.0 } else { 0.0 };
    Some(Battery {
        start_pct: pct(first),
        end_pct: pct(last),
        on_battery: first.on_battery,
    })
}

/// Read the last few weeks of sleep from Windows. Takes a second or two.
pub fn load(max_events: u32) -> History {
    let resumes = query_events(
        "*[System[Provider[@Name='Microsoft-Windows-Power-Troubleshooter'] and (EventID=1)]]",
        max_events,
    );
    let entries = query_events(
        "*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=42)]]",
        max_events,
    );
    let deaths = query_events(
        "*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)]]",
        50,
    );
    let (usage, battery_health) = battery_report();

    let sleep_reasons: Vec<(i64, i64)> = entries
        .iter()
        .filter_map(|x| Some((event_time(x)?, data_i64(x, "Reason")?)))
        .collect();

    let mut sessions: Vec<Session> = resumes
        .iter()
        .filter_map(|x| {
            // TargetState 6 is a "Fast Startup" shutdown, not a sleep.
            let depth = match data_i64(x, "TargetState")? {
                4 => Depth::Sleep,
                5 => Depth::Hibernate,
                _ => return None,
            };
            let start = data_time(x, "SleepTime")?;
            let end = data_time(x, "WakeTime")?;
            let reason = sleep_reasons
                .iter()
                .filter(|(t, _)| (*t - start).abs() <= 120)
                .map(|(_, r)| reason_label(*r))
                .next();
            Some(Session {
                start,
                end,
                depth,
                reason,
                wake: wake_of(x),
                battery: battery_for(&usage, start, end),
            })
        })
        .collect();
    sessions.sort_by_key(|s| s.start);

    let mut crashes: Vec<Crash> = deaths
        .iter()
        .filter(|x| data_i64(x, "SleepInProgress").unwrap_or(0) != 0)
        .filter_map(|x| Some(Crash { at: event_time(x)?, bugcheck: data_i64(x, "BugcheckCode").unwrap_or(0) }))
        .collect();
    crashes.sort_by_key(|c| c.at);

    History { sessions, crashes, battery_health }
}

/// The last `n` sleeps as plain text, newest last (used by `wakewatch nights`
/// and the "Details" link).
pub fn text(h: &History, n: usize) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    if h.sessions.is_empty() {
        return "Windows has no sleep or hibernate records yet.\n".into();
    }
    let skip = h.sessions.len().saturating_sub(n);
    for s in &h.sessions[skip..] {
        let mark = match s.verdict() {
            Verdict::Good => "  ",
            Verdict::Warn(_) => "! ",
            Verdict::Bad(_) => "!!",
        };
        let depth = match s.depth {
            Depth::Sleep => "sleep",
            Depth::Hibernate => "hibernate",
        };
        let battery = match &s.battery {
            Some(b) => format!(
                "{:>3.0}% -> {:>3.0}%{}",
                b.start_pct,
                b.end_pct,
                if b.on_battery { "" } else { " (plugged in)" }
            ),
            None => "battery: -".into(),
        };
        let _ = writeln!(out, 
            "{mark} {} -> {}  {:>9}  {:<9}  {}",
            time::local_short(s.start),
            time::local_hm(s.end),
            time::human_duration(s.duration()),
            depth,
            battery
        );
        let mut notes = vec![format!("why: {}", s.reason.as_deref().unwrap_or("-"))];
        notes.push(format!("woke: {}", s.wake.label()));
        if let Some(rate) = s.drain_per_hour() {
            notes.push(format!("{rate:.1}%/h"));
        }
        if let Verdict::Warn(t) | Verdict::Bad(t) = s.verdict() {
            // "woken by ..." would repeat the "woke:" note above.
            if !t.starts_with("woken by") {
                notes.push(t);
            }
        }
        let _ = writeln!(out, "     {}", notes.join(" · "));
    }
    let first = h.sessions[skip].start;
    let crashes: Vec<_> = h.crashes.iter().filter(|c| c.at >= first).collect();
    for c in &crashes {
        let _ = writeln!(out, "!! {}  the PC died while asleep (Kernel-Power 41)", time::local_short(c.at));
    }
    let shown = &h.sessions[skip..];
    let woken = shown.iter().filter(|s| s.wake.is_unattended()).count();
    let bad = shown.iter().filter(|s| !matches!(s.verdict(), Verdict::Good)).count();
    let _ = writeln!(out, 
        "\n{} sleeps · {} woken by a device or timer · {} with a warning · {} crashes",
        shown.len(),
        woken,
        bad,
        crashes.len()
    );
    if let Some(health) = h.battery_health {
        let _ = writeln!(out, "Battery health: {health:.0}% of its original capacity");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(hours: f64, start_pct: f64, end_pct: f64, depth: Depth) -> Session {
        Session {
            start: 0,
            end: (hours * 3600.0) as i64,
            depth,
            reason: None,
            wake: Wake::Unknown,
            battery: Some(Battery { start_pct, end_pct, on_battery: true }),
        }
    }

    #[test]
    fn verdicts() {
        assert_eq!(session(8.0, 90.0, 85.0, Depth::Sleep).verdict(), Verdict::Good);
        assert!(matches!(session(8.0, 90.0, 60.0, Depth::Sleep).verdict(), Verdict::Warn(_)));
        assert!(matches!(session(2.0, 90.0, 60.0, Depth::Sleep).verdict(), Verdict::Bad(_)));
        assert!(matches!(session(8.0, 90.0, 80.0, Depth::Hibernate).verdict(), Verdict::Warn(_)));
    }

    #[test]
    fn reads_resume_event() {
        let xml = "<Event><System><TimeCreated SystemTime='2026-11-28T16:36:47Z'/></System><EventData>\
            <Data Name='SleepTime'>\u{200e}2026-11-28T16:36:35.58Z</Data><Data Name='WakeTime'>2026-11-28T16:36:47.74Z</Data>\
            <Data Name='TargetState'>4</Data><Data Name='WakeSourceType'>5</Data>\
            <Data Name='WakeSourceText'>Intel(R) USB 3.20 eXtensible Host Controller</Data>\
            <Data Name='WakeTimerOwner'></Data></EventData></Event>";
        assert_eq!(data_time(xml, "SleepTime"), time::parse_utc_iso("2026-11-28T16:36:35Z"));
        assert_eq!(wake_of(xml), Wake::Device("Intel(R) USB 3.20 eXtensible Host Controller".into()));
    }

    #[test]
    fn reads_battery_attrs() {
        let chunk = r#" Timestamp="2026-12-17T22:03:54Z" Ac="0" EntryType="Suspend" ChargeCapacity="30712" FullChargeCapacity="31156" />"#;
        assert_eq!(attr(chunk, "EntryType").as_deref(), Some("Suspend"));
        assert_eq!(attr(chunk, "ChargeCapacity").as_deref(), Some("30712"));
    }
}
