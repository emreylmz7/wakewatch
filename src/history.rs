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

impl Depth {
    pub fn word(&self) -> &'static str {
        match self {
            Depth::Sleep => crate::tr!("sleep", "uyku"),
            Depth::Hibernate => crate::tr!("hibernate", "hazırda bekletme"),
        }
    }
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
            Wake::Unknown => crate::tr!("not recorded (usually the lid or a key)", "kayıtlı değil (genelde kapak ya da bir tuş)").into(),
            Wake::PowerButton => crate::tr!("power button", "güç düğmesi").into(),
            Wake::Device(name) => crate::trf!("device: {name}", "aygıt: {name}"),
            Wake::Timer(owner) if owner.is_empty() => crate::tr!("a wake timer", "bir uyandırma zamanlayıcısı").into(),
            Wake::Timer(owner) => crate::trf!("wake timer: {owner}", "uyandırma zamanlayıcısı: {owner}"),
            Wake::SleepToHibernate => crate::tr!("Windows switched sleep to hibernate", "Windows uykuyu hazırda bekletmeye çevirdi").into(),
            Wake::Other(n) => crate::trf!("other (type {n})", "diğer (tür {n})"),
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
            let r = crate::lang::dec1(rate);
            if rate >= bad {
                return Verdict::Bad(crate::trf!(
                    "lost {r}% per hour - it was probably awake, not sleeping",
                    "saatte %{r} gitti - büyük ihtimalle uyumadı, uyanıktı"
                ));
            }
            if rate >= warn {
                return Verdict::Warn(crate::trf!("lost {r}% per hour - more than normal", "saatte %{r} gitti - normalden fazla"));
            }
        }
        if self.wake.is_unattended() {
            return Verdict::Warn(crate::trf!("woken by {}", "uyandıran: {}", self.wake.label()));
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
    /// Weekly health readings from Windows, `(time, percent)`, with the
    /// gauge's obvious misreadings left out.
    pub capacity: Vec<(i64, f64)>,
    /// How long a full charge lasts now, and lasted when new (Windows' estimate).
    pub runtime_now: Option<i64>,
    pub runtime_new: Option<i64>,
    /// Share of the recent plugged-in time the battery sat at (nearly) 100%.
    pub plugged_full: Option<f64>,
    /// Charge cycles, when the battery reports them.
    pub cycles: Option<i64>,
}

/// Months until health falls to `target`, going by the trend of the last six
/// months. `None` without enough history or when it is not falling.
pub fn months_until(points: &[(i64, f64)], now: i64, target: f64) -> Option<f64> {
    let recent: Vec<(f64, f64)> = points
        .iter()
        .filter(|(t, _)| now - t <= 183 * 86_400)
        .map(|&(t, v)| ((t - now) as f64 / (30.44 * 86_400.0), v))
        .collect();
    let first = recent.first()?.0;
    let last = recent.last()?;
    if recent.len() < 4 || last.0 - first < 2.0 {
        return None;
    }
    let n = recent.len() as f64;
    let (mx, my) = (recent.iter().map(|p| p.0).sum::<f64>() / n, recent.iter().map(|p| p.1).sum::<f64>() / n);
    let sxx: f64 = recent.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let sxy: f64 = recent.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let slope = sxy / sxx; // percent per month
    if slope > -0.1 {
        return None;
    }
    let now_value = my + slope * (0.0 - mx);
    (now_value > target).then(|| (now_value - target) / -slope)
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

pub(crate) fn reason_label(code: i64) -> String {
    match code {
        0 => crate::tr!("lid or power button", "kapak ya da güç düğmesi").into(),
        4 => crate::tr!("Start menu or an app", "Başlat menüsü ya da bir uygulama").into(),
        6 => crate::tr!("sleep turned into hibernate", "uyku hazırda bekletmeye döndü").into(),
        7 => crate::tr!("left idle", "boşta bırakıldı").into(),
        n => crate::trf!("other (code {n})", "diğer (kod {n})"),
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

/// `PT2H40M4S`, `P1DT13H22M15S` -> seconds.
pub fn iso_duration(s: &str) -> Option<i64> {
    let s = s.strip_prefix('P')?;
    let (days, rest) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => (s, ""),
    };
    let mut total = 0f64;
    let mut num = String::new();
    for (part, units) in [(days, &[('D', 86_400.0)][..]), (rest, &[('H', 3600.0), ('M', 60.0), ('S', 1.0)][..])] {
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                num.push(c);
            } else {
                let mult = units.iter().find(|(u, _)| *u == c)?.1;
                total += num.parse::<f64>().ok()? * mult;
                num.clear();
            }
        }
    }
    Some(total as i64)
}

/// Share of plugged-in time spent at 97% or more, from `(time, on battery,
/// charge %)` readings in order; `None` with under 3 h plugged in.
pub fn plugged_full(readings: &[(i64, bool, f64)]) -> Option<f64> {
    let (mut plugged, mut full) = (0i64, 0i64);
    for w in readings.windows(2) {
        let (t, on_battery, pct) = w[0];
        let dt = (w[1].0 - t).clamp(0, 6 * 3600);
        if !on_battery {
            plugged += dt;
            if pct >= 97.0 {
                full += dt;
            }
        }
    }
    (plugged >= 3 * 3600).then(|| full as f64 / plugged as f64)
}

/// Drop readings far below the typical one: the battery gauge sometimes
/// reports half its capacity for a week, then recovers.
pub fn clean_capacity(points: Vec<(i64, f64)>) -> Vec<(i64, f64)> {
    let mut sorted: Vec<f64> = points.iter().map(|p| p.1).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let Some(median) = sorted.get(sorted.len() / 2).copied() else { return points };
    points.into_iter().filter(|p| p.1 >= median * 0.9 && p.1 <= median * 1.1).collect()
}

struct Report {
    usage: Vec<UsageEntry>,
    health: Option<f64>,
    capacity: Vec<(i64, f64)>,
    runtime_now: Option<i64>,
    runtime_new: Option<i64>,
    cycles: Option<i64>,
}

fn section<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let i = xml.find(&open)? + open.len();
    Some(&xml[i..i + xml[i..].find(&close)?])
}

fn text_tag(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let i = xml.find(&open)? + open.len();
    Some(xml[i..i + xml[i..].find('<')?].trim().to_owned())
}

/// What `powercfg /batteryreport /xml` knows.
fn battery_report() -> Report {
    let path = std::env::temp_dir().join(format!("wakewatch-battery-{}.xml", std::process::id()));
    let path_s = path.display().to_string();
    run("powercfg", &["/batteryreport", "/xml", "/output", &path_s]);
    let xml = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);

    let health = match (tag(&xml, "DesignCapacity"), tag(&xml, "FullChargeCapacity")) {
        (Some(design), Some(full)) if design > 0.0 => Some(full / design * 100.0),
        _ => None,
    };
    let capacity = clean_capacity(
        xml.split("<HistoryEntry")
            .skip(1)
            .filter_map(|chunk| {
                let design: f64 = attr(chunk, "DesignCapacity")?.parse().ok()?;
                let full: f64 = attr(chunk, "FullChargeCapacity")?.parse().ok()?;
                let ts = time::parse_utc_iso(&attr(chunk, "EndDate")?)?;
                (design > 0.0 && full > 0.0).then(|| (ts, full / design * 100.0))
            })
            .collect(),
    );
    let runtimes = section(&xml, "RuntimeEstimates").unwrap_or("");
    let runtime = |name: &str| {
        section(runtimes, name).and_then(|s| text_tag(s, "ActiveRuntime")).and_then(|d| iso_duration(&d)).filter(|&s| s > 0)
    };
    let (runtime_now, runtime_new) = (runtime("FullChargeCapacity"), runtime("DesignCapacity"));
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
    // Many laptops report 0: then we do not know.
    let cycles = section(&xml, "Batteries").and_then(|s| text_tag(s, "CycleCount")).and_then(|c| c.parse().ok()).filter(|&c| c > 0);
    Report { usage: entries, health, capacity, runtime_now, runtime_new, cycles }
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
    let report = battery_report();
    let usage = report.usage;
    let readings: Vec<(i64, bool, f64)> = usage
        .iter()
        .filter(|e| e.full > 0.0)
        .map(|e| (e.ts, e.on_battery, e.charge / e.full * 100.0))
        .collect();
    let plugged_full = plugged_full(&readings);
    let battery_health = report.health;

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

    History {
        sessions,
        crashes,
        battery_health,
        capacity: report.capacity,
        runtime_now: report.runtime_now,
        runtime_new: report.runtime_new,
        plugged_full,
        cycles: report.cycles,
    }
}

/// The last `n` sleeps as plain text, newest last (used by `wakewatch nights`
/// and the "Details" link).
pub fn text(h: &History, n: usize) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    if h.sessions.is_empty() {
        return crate::tr!(
            "Windows has no sleep or hibernate records yet.\n",
            "Windows'ta henüz uyku ya da hazırda bekletme kaydı yok.\n"
        )
        .into();
    }
    let skip = h.sessions.len().saturating_sub(n);
    for s in &h.sessions[skip..] {
        let mark = match s.verdict() {
            Verdict::Good => "  ",
            Verdict::Warn(_) => "! ",
            Verdict::Bad(_) => "!!",
        };
        let depth = s.depth.word();
        let battery = match &s.battery {
            Some(b) => format!(
                "{:>4} -> {:>4}{}",
                crate::lang::pct(b.start_pct),
                crate::lang::pct(b.end_pct),
                if b.on_battery { String::new() } else { format!(" ({})", crate::view::plugged_in()) }
            ),
            None => crate::tr!("battery: -", "pil: -").into(),
        };
        let _ = writeln!(out, 
            "{mark} {} -> {}  {:>9}  {:<9}  {}",
            time::local_short(s.start),
            time::local_hm(s.end),
            time::human_duration(s.duration()),
            depth,
            battery
        );
        let mut notes = vec![crate::trf!("why: {}", "neden: {}", s.reason.as_deref().unwrap_or("-"))];
        notes.push(crate::trf!("woke: {}", "uyandıran: {}", s.wake.label()));
        if let Some(rate) = s.drain_per_hour() {
            let r = crate::lang::dec1(rate);
            notes.push(crate::trf!("{r}%/h", "%{r}/sa"));
        }
        if let Verdict::Warn(t) | Verdict::Bad(t) = s.verdict() {
            // "woken by ..." would repeat the "woke:" note above.
            if !t.starts_with(crate::tr!("woken by", "uyandıran")) {
                notes.push(t);
            }
        }
        let _ = writeln!(out, "     {}", notes.join(" · "));
    }
    let first = h.sessions[skip].start;
    let crashes: Vec<_> = h.crashes.iter().filter(|c| c.at >= first).collect();
    for c in &crashes {
        let _ = writeln!(
            out,
            "{}",
            crate::trf!(
                "!! {}  the PC died while asleep (Kernel-Power 41)",
                "!! {}  bilgisayar uykudayken kapandı (Kernel-Power 41)",
                time::local_short(c.at)
            )
        );
    }
    let shown = &h.sessions[skip..];
    let woken = shown.iter().filter(|s| s.wake.is_unattended()).count();
    let bad = shown.iter().filter(|s| !matches!(s.verdict(), Verdict::Good)).count();
    let _ = writeln!(
        out,
        "{}",
        crate::trf!(
            "\n{} sleeps · {} woken by a device or timer · {} with a warning · {} crashes",
            "\n{} uyku · {} kez aygıt ya da zamanlayıcı uyandırdı · {} uyarılı · {} çökme",
            shown.len(),
            woken,
            bad,
            crashes.len()
        )
    );
    if let Some(health) = h.battery_health {
        let _ = writeln!(
            out,
            "{}",
            crate::trf!(
                "Battery health: {health:.0}% of its original capacity",
                "Pil sağlığı: yeninin %{health:.0} kadarı"
            )
        );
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
    fn time_at_full() {
        let h = 3600;
        // 2 h plugged at 100%, 2 h plugged at 60%, 2 h on battery.
        let r = [(0, false, 100.0), (2 * h, false, 60.0), (4 * h, true, 90.0), (6 * h, false, 50.0)];
        assert_eq!(plugged_full(&r), Some(0.5));
        assert_eq!(plugged_full(&r[..2]), None);
    }

    #[test]
    fn trend_to_half() {
        let now = 1_800_000_000;
        let month = (30.44 * 86_400.0) as i64;
        // One point a month, losing one point a month, 60% now.
        let pts: Vec<(i64, f64)> = (0..6).map(|i| (now - (5 - i) * month, 65.0 - i as f64)).collect();
        let m = months_until(&pts, now, 50.0).unwrap();
        assert!((m - 10.0).abs() < 0.2, "{m}");
        let flat: Vec<(i64, f64)> = (0..6).map(|i| (now - i * month, 60.0)).collect();
        assert_eq!(months_until(&flat, now, 50.0), None);
        assert_eq!(months_until(&pts[4..], now, 50.0), None);
    }

    #[test]
    fn durations_and_capacity() {
        assert_eq!(iso_duration("PT2H40M4S"), Some(9604));
        assert_eq!(iso_duration("P1DT13H22M15S"), Some(86_400 + 13 * 3600 + 22 * 60 + 15));
        assert_eq!(iso_duration("PT0S"), Some(0));
        let pts = vec![(1, 64.0), (2, 63.0), (3, 33.0), (4, 43.0), (5, 62.0), (6, 61.0)];
        let clean: Vec<f64> = clean_capacity(pts).into_iter().map(|p| p.1).collect();
        assert_eq!(clean, [64.0, 63.0, 62.0, 61.0]);
    }

    #[test]
    fn reads_battery_attrs() {
        let chunk = r#" Timestamp="2026-12-17T22:03:54Z" Ac="0" EntryType="Suspend" ChargeCapacity="30712" FullChargeCapacity="31156" />"#;
        assert_eq!(attr(chunk, "EntryType").as_deref(), Some("Suspend"));
        assert_eq!(attr(chunk, "ChargeCapacity").as_deref(), Some("30712"));
    }
}
