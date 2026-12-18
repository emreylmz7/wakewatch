//! What the tray icon and its window say, worked out from the sleep history.
//! Plain data only, so it can be tested without a screen.

use crate::history::{Depth, History, Session, Verdict, Wake};
use crate::time;

/// Only the last four weeks count: older problems are history.
pub const WINDOW_DAYS: i64 = 28;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Warn,
    Bad,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Open the full sleep history as a text file.
    Details,
    /// Stop the mouse and keyboard from waking the PC (asks for admin).
    TurnOffUsbWake,
    /// What keeps the PC awake and what may wake it (asks for admin).
    WhyAwake,
    /// Stop charging at 80% (MSI, asks for admin).
    StopAt80,
    /// Charge to 100% again (asks for admin).
    ChargeFull,
    /// Which apps used the battery (asks for admin).
    BatteryApps,
    /// Back from a page to the main view.
    Back,
    /// Open the page's text file.
    OpenText,
}

impl Action {
    /// The title of the page an action opens.
    pub fn page_title(self) -> &'static str {
        match self {
            Action::BatteryApps => "What used the battery?",
            Action::WhyAwake => "Why won't it sleep?",
            Action::Details => "Sleep history",
            _ => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Details => "Details",
            Action::TurnOffUsbWake => "Turn off",
            Action::WhyAwake => "Why won't it sleep?",
            Action::StopAt80 => "Stop at 80%",
            Action::ChargeFull => "Charge to 100%",
            Action::BatteryApps => "What used the battery?",
            Action::Back => "Back",
            Action::OpenText => "Open as text",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub level: Level,
    pub title: String,
    pub body: String,
    pub action: Action,
    /// When it last happened, to tell new problems from ones already seen.
    pub at: i64,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub flagged: bool,
    pub day: String,
    pub span: String,
    pub duration: String,
    pub battery: String,
}

#[derive(Clone, Debug, Default)]
pub struct View {
    pub last: Option<LastSleep>,
    pub issues: Vec<Issue>,
    pub rows: Vec<Row>,
    pub battery_health: Option<f64>,
    pub battery: Option<BatteryView>,
}

#[derive(Clone, Debug)]
pub struct BatteryView {
    /// Full charge as a share of what it held when new.
    pub health: f64,
    /// `−3 since Jul`
    pub change: Option<String>,
    /// Health readings `(time, percent)`, oldest first (the last one is now).
    pub points: Vec<(i64, f64)>,
    /// Month of the first reading, for the chart's left edge.
    pub from: String,
    /// `A full charge lasts about 1 h 35 min (2 h 40 min when new)`
    pub runtime: Option<String>,
    /// About keeping it at 100% while plugged in, and what to do.
    pub charge: Option<ChargeNote>,
    /// The top apps from the last "What used the battery?" check.
    pub apps: Option<String>,
}

/// A second page inside the window: a report shown in place of the main view.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub title: String,
    pub subtitle: String,
    pub sections: Vec<Section>,
    /// A short explanation at the bottom.
    pub note: Option<String>,
    /// The same report as a text file, for "Open as text".
    pub file: Option<std::path::PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct Section {
    pub head: String,
    pub rows: Vec<PageRow>,
    /// Shown when there are no rows.
    pub empty: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PageRow {
    pub label: String,
    pub value: String,
    pub sub: Option<String>,
    pub flag: Option<Level>,
}

/// Every sleep Windows remembers, newest first, and any crash while asleep.
pub fn history_page(h: &History) -> Page {
    let mut sections = Vec::new();
    if !h.crashes.is_empty() {
        let rows = h
            .crashes
            .iter()
            .rev()
            .map(|c| PageRow {
                label: time::local_short(c.at),
                value: String::new(),
                sub: Some(if c.bugcheck == 0 {
                    "No blue screen: the power was lost while asleep.".to_owned()
                } else {
                    format!("Blue screen, code 0x{:X}.", c.bugcheck)
                }),
                flag: Some(Level::Bad),
            })
            .collect();
        sections.push(Section { head: "Died in its sleep".into(), rows, empty: None });
    }
    let rows = h
        .sessions
        .iter()
        .rev()
        .take(150)
        .map(|s| {
            let depth = match s.depth {
                crate::history::Depth::Sleep => "sleep",
                crate::history::Depth::Hibernate => "hibernate",
            };
            let mut sub = vec![depth.to_owned()];
            if let Some(r) = &s.reason {
                sub.push(r.clone());
            }
            sub.push(format!("woke by {}", short_wake(&s.wake)));
            sub.push(match &s.battery {
                Some(b) if !b.on_battery => "plugged in".to_owned(),
                Some(b) => format!("battery {:.0}% → {:.0}%", b.start_pct, b.end_pct),
                None => "battery unknown".to_owned(),
            });
            let (flag, why) = match s.verdict() {
                Verdict::Good => (None, None),
                Verdict::Warn(t) => (Some(Level::Warn), Some(t)),
                Verdict::Bad(t) => (Some(Level::Bad), Some(t)),
            };
            let mut sub = sub.join(" · ");
            if let Some(w) = why {
                sub = format!("{sub}\n{w}");
            }
            PageRow {
                label: format!("{}   {} → {}", day(s.start), time::local_hm(s.start), time::local_hm(s.end)),
                value: time::human_duration(s.duration()),
                sub: Some(sub),
                flag,
            }
        })
        .collect();
    sections.push(Section { head: "Sleeps, newest first".into(), rows, empty: Some("Windows has no sleep recorded yet.".into()) });
    Page {
        title: "Sleep history".into(),
        subtitle: format!("{} sleeps from the Windows logs", h.sessions.len()),
        sections,
        note: Some("A dot marks a sleep worth a look: fast battery drain, or woken up on its own.".into()),
        file: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChargeNote {
    pub text: String,
    pub action: Option<Action>,
}

/// What to say about charging, given what Wakewatch has set and how much of
/// the plugged-in time lately the battery sat at 100%.
pub fn charge_note(state: crate::charge::State, plugged_full: Option<f64>) -> Option<ChargeNote> {
    use crate::charge::State;
    if let State::Limited(p) = state {
        return Some(ChargeNote {
            text: format!("Charging stops at {p}% while plugged in, to slow wear."),
            action: Some(Action::ChargeFull),
        });
    }
    let share = plugged_full.filter(|&s| s >= 0.3)?;
    let how = if share >= 0.75 {
        "most of the time"
    } else if share >= 0.55 {
        "more than half the time"
    } else if share >= 0.45 {
        "about half the time"
    } else if share >= 0.38 {
        "almost half the time"
    } else {
        "a third of the time"
    };
    let (advice, action) = match state {
        State::Unsupported => ("Your laptop maker's app may let you stop charging at 80%.", None),
        _ => ("Stopping at 80% slows wear.", Some(Action::StopAt80)),
    };
    Some(ChargeNote { text: format!("Plugged in, it sat at 100% {how} lately. {advice}"), action })
}

fn month(ts: i64) -> String {
    time::local_short(ts).split(' ').nth(2).unwrap_or("").to_owned()
}

fn battery_view(h: &History, now: i64) -> Option<BatteryView> {
    let health = h.battery_health.or_else(|| h.capacity.last().map(|p| p.1))?;
    let mut pts: Vec<(i64, f64)> = h.capacity.clone();
    pts.push((now, health));
    let first = pts.first().copied()?;
    let change = (pts.len() >= 3).then(|| {
        let diff = health - first.1;
        if diff.abs() < 0.5 {
            format!("steady since {}", month(first.0))
        } else if diff < 0.0 {
            format!("−{:.0} since {}", -diff, month(first.0))
        } else {
            format!("+{:.0} since {}", diff, month(first.0))
        }
    });
    let runtime = match (h.runtime_now, h.runtime_new) {
        (Some(n), Some(d)) => Some(format!(
            "A full charge lasts about {} ({} when new).",
            time::human_duration(n),
            time::human_duration(d)
        )),
        (Some(n), None) => Some(format!("A full charge lasts about {}.", time::human_duration(n))),
        _ => None,
    };
    Some(BatteryView {
        health,
        change,
        points: pts.clone(),
        from: month(first.0),
        runtime,
        charge: None,
        apps: None,
    })
}

#[derive(Clone, Debug)]
pub struct LastSleep {
    pub duration: String,
    pub when: String,
    pub battery: String,
    pub woke: String,
    pub drop: Option<f64>,
}

fn day(ts: i64) -> String {
    // "Fri 18 Dec 01:03" -> "Fri 18 Dec"
    let s = time::local_short(ts);
    s.rsplit_once(' ').map(|(d, _)| d.to_owned()).unwrap_or(s)
}

fn day_month(ts: i64) -> String {
    day(ts).split_once(' ').map(|(_, dm)| dm.to_owned()).unwrap_or_default()
}

fn short_wake(w: &Wake) -> String {
    match w {
        Wake::Unknown => "lid or a key".into(),
        Wake::PowerButton => "power button".into(),
        Wake::Device(t) if t.contains("USB") => "a USB device".into(),
        Wake::Device(t) if t.to_lowercase().contains("ethernet") || t.contains("GbE") => {
            "the network card".into()
        }
        Wake::Device(t) => t.chars().take(32).collect(),
        Wake::Timer(o) if o.is_empty() => "a wake timer".into(),
        Wake::Timer(o) => format!("timer: {}", o.chars().take(26).collect::<String>()),
        Wake::SleepToHibernate => "moved to hibernate".into(),
        Wake::Other(n) => format!("other (type {n})"),
    }
}

fn short_reason(r: &str) -> &str {
    match r {
        "lid or power button" => "lid or button",
        other => other,
    }
}

fn battery_text(s: &Session, with_pct_sign_both: bool) -> String {
    match &s.battery {
        Some(b) if !b.on_battery => "plugged in".into(),
        Some(b) if with_pct_sign_both => format!("{:.0}% → {:.0}%", b.start_pct, b.end_pct),
        Some(b) => format!("{:.0} → {:.0}%", b.start_pct, b.end_pct),
        None => match &s.wake {
            Wake::Device(t) if t.contains("USB") => "USB wake".into(),
            Wake::Device(_) => "device wake".into(),
            Wake::Timer(_) => "timer wake".into(),
            _ => "–".into(),
        },
    }
}

fn count_word(n: usize) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

fn join_dates(ts: &[i64]) -> String {
    let parts: Vec<String> = ts.iter().map(|&t| format!("{} {}", day_month(t), time::local_hm(t))).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        2 => format!("{} and {}", parts[0], parts[1]),
        n => format!("{}, … and {}", parts[..2].join(", "), parts[n - 1]),
    }
}

/// `usb_wake_armed`: a mouse or keyboard may still wake the PC.
/// Times the lid guard hibernated the PC: `(when, minutes it was awake)`,
/// read from our own journal.
pub fn lid_guard_events() -> Vec<(i64, i64)> {
    crate::journal::tail(3000)
        .iter()
        .filter(|l| crate::journal::field(l, "kind").as_deref() == Some("lid_guard"))
        .filter_map(|l| Some((crate::journal::field_i64(l, "ts")?, crate::journal::field_i64(l, "awake_min").unwrap_or(1))))
        .collect()
}

pub fn build(h: &History, now: i64, usb_wake_armed: bool) -> View {
    build_with(h, now, usb_wake_armed, &[])
}

pub fn build_with(h: &History, now: i64, usb_wake_armed: bool, guards: &[(i64, i64)]) -> View {
    let since = now - WINDOW_DAYS * 86_400;
    let recent: Vec<&Session> = h.sessions.iter().filter(|s| s.end >= since).collect();
    let mut issues = Vec::new();

    let crashes: Vec<_> = h.crashes.iter().filter(|c| c.at >= since).collect();
    if let Some(last) = crashes.last() {
        let times: Vec<i64> = crashes.iter().map(|c| c.at).collect();
        let cause = if crashes.iter().all(|c| c.bugcheck == 0) {
            "No blue screen: the power was lost while asleep."
        } else {
            "Windows stopped with an error (blue screen)."
        };
        issues.push(Issue {
            level: Level::Bad,
            title: format!("Died in its sleep {}", count_word(crashes.len())),
            body: format!("{}. {cause}", join_dates(&times)),
            action: Action::Details,
            at: last.at,
        });
    }

    let hot: Vec<&&Session> = recent
        .iter()
        .filter(|s| s.drain_per_hour().is_some() && !matches!(s.verdict(), Verdict::Good) && !s.wake.is_unattended())
        .collect();
    if let Some(worst) = hot.iter().max_by(|a, b| a.drain_per_hour().partial_cmp(&b.drain_per_hour()).unwrap()) {
        let b = worst.battery.as_ref().unwrap();
        let lost = b.start_pct - b.end_pct;
        let level = if matches!(worst.verdict(), Verdict::Bad(_)) { Level::Bad } else { Level::Warn };
        let more = if hot.len() > 1 { format!(" ({} sleeps like this)", hot.len()) } else { String::new() };
        issues.push(Issue {
            level,
            title: "Battery drained while asleep".into(),
            body: format!(
                "Lost {lost:.0}% in {} on {}{more}. It was probably awake in the bag.",
                time::human_duration(worst.duration()),
                day_month(worst.start)
            ),
            action: Action::Details,
            at: hot.iter().map(|s| s.end).max().unwrap_or(worst.end),
        });
    }

    let guards: Vec<&(i64, i64)> = guards.iter().filter(|(t, _)| *t >= since).collect();
    if let Some((last, minutes)) = guards.last() {
        let when = format!("{} {}", day_month(*last), time::local_hm(*last));
        let body = if guards.len() == 1 {
            format!("On battery, it stayed awake {minutes} min with the lid closed ({when}). Wakewatch hibernated it.")
        } else {
            format!(
                "On battery, it stayed awake with the lid closed {}. Last: {when}, {minutes} min. Wakewatch hibernated it each time.",
                count_word(guards.len())
            )
        };
        issues.push(Issue {
            level: Level::Warn,
            title: "Awake with the lid closed".into(),
            body,
            action: Action::Details,
            at: *last,
        });
    }

    let woken: Vec<&&Session> = recent.iter().filter(|s| s.wake.is_unattended()).collect();
    if let Some(last) = woken.last() {
        let usb = woken.iter().all(|s| matches!(&s.wake, Wake::Device(t) if t.contains("USB")));
        let who = if usb { "The mouse or keyboard".to_owned() } else { short_wake(&last.wake) };
        let who = if usb { who } else { format!("{}{}", who[..1].to_uppercase(), &who[1..]) };
        issues.push(Issue {
            level: Level::Warn,
            title: if usb { "USB wake-ups".into() } else { "Woken up on its own".into() },
            body: format!(
                "{who} woke the PC {} on its own. Last: {}.",
                count_word(woken.len()),
                day_month(last.end)
            ),
            action: if usb && usb_wake_armed { Action::TurnOffUsbWake } else { Action::Details },
            at: last.end,
        });
    }

    let last = h.sessions.last().map(|s| LastSleep {
        duration: time::human_duration(s.duration()),
        when: format!(
            "{}, {} → {} · {}{}",
            day(s.start),
            time::local_hm(s.start),
            time::local_hm(s.end),
            match s.depth {
                Depth::Sleep => "sleep",
                Depth::Hibernate => "hibernate",
            },
            s.reason.as_deref().map(|r| format!(" · {}", short_reason(r))).unwrap_or_default()
        ),
        battery: match &s.battery {
            Some(b) if !b.on_battery => format!("plugged in ({:.0}%)", b.end_pct),
            Some(_) => battery_text(s, true),
            None => "not recorded".into(),
        },
        woke: short_wake(&s.wake),
        drop: s.battery.as_ref().filter(|b| b.on_battery).map(|b| b.start_pct - b.end_pct),
    });

    let rows = h
        .sessions
        .iter()
        .rev()
        .take(6)
        .map(|s| Row {
            flagged: !matches!(s.verdict(), Verdict::Good),
            day: day(s.start),
            span: format!("{} → {}", time::local_hm(s.start), time::local_hm(s.end)),
            duration: time::human_duration(s.duration()),
            battery: battery_text(s, false),
        })
        .collect();

    View { last, issues, rows, battery_health: h.battery_health, battery: battery_view(h, now) }
}

impl View {
    pub fn status(&self) -> String {
        match self.issues.len() {
            0 => "Sleeping well".into(),
            1 => "1 thing needs attention".into(),
            n => format!("{n} things need attention"),
        }
    }

    /// The text shown when the mouse rests on the tray icon (max 127 chars).
    pub fn tooltip(&self) -> String {
        let mut t = match &self.last {
            Some(l) => match l.drop {
                Some(d) if d >= 0.5 => format!("Last sleep: {}, battery −{d:.0}%", l.duration),
                _ => format!("Last sleep: {}", l.duration),
            },
            None => "Wakewatch: no sleep recorded yet".into(),
        };
        if !self.issues.is_empty() {
            t.push_str(" · ");
            t.push_str(&self.status());
        }
        t.chars().take(127).collect()
    }

    /// Problems newer than `seen` light the dot on the tray icon.
    pub fn has_new(&self, seen: i64) -> bool {
        self.issues.iter().any(|i| i.at > seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Battery, Crash};

    fn s(start: i64, hours: f64, wake: Wake, bat: Option<(f64, f64)>) -> Session {
        Session {
            start,
            end: start + (hours * 3600.0) as i64,
            depth: Depth::Sleep,
            reason: Some("left idle".into()),
            wake,
            battery: bat.map(|(a, b)| Battery { start_pct: a, end_pct: b, on_battery: true }),
        }
    }

    #[test]
    fn finds_issues() {
        let now = 1_800_000_000;
        let usb = Wake::Device("Intel(R) USB 3.20 eXtensible Host Controller".into());
        let h = History {
            sessions: vec![
                s(now - 40 * 86_400, 1.0, usb.clone(), None), // too old
                s(now - 10 * 86_400, 0.2, usb.clone(), None),
                s(now - 9 * 86_400, 3.0, Wake::Unknown, Some((90.0, 70.0))),
                s(now - 86_400, 8.0, Wake::Unknown, Some((98.0, 96.0))),
            ],
            crashes: vec![Crash { at: now - 5 * 86_400, bugcheck: 0 }],
            battery_health: Some(60.0),
            ..Default::default()
        };
        let v = build(&h, now, true);
        let titles: Vec<&str> = v.issues.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["Died in its sleep once", "Battery drained while asleep", "USB wake-ups"]);
        assert_eq!(v.issues[2].action, Action::TurnOffUsbWake);
        assert!(v.issues[2].body.contains("once"));
        assert_eq!(v.rows.len(), 4);
        assert!(v.tooltip().starts_with("Last sleep: 8 h"));
        assert!(v.tooltip().contains("−2%"));
        assert!(v.has_new(now - 6 * 86_400));
        assert!(!v.has_new(now));
    }

    #[test]
    fn shows_lid_guard() {
        let now = 1_800_000_000;
        let v = build_with(&History::default(), now, false, &[(now - 3600, 6), (now - 40 * 86_400, 3)]);
        assert_eq!(v.issues.len(), 1);
        assert_eq!(v.issues[0].title, "Awake with the lid closed");
        assert!(v.issues[0].body.contains("6 min"));
    }

    #[test]
    fn charge_notes() {
        use crate::charge::State;
        assert_eq!(charge_note(State::Full, Some(0.1)), None);
        assert_eq!(charge_note(State::Full, None), None);
        let n = charge_note(State::Full, Some(0.52)).unwrap();
        assert!(n.text.contains("about half the time"));
        assert_eq!(n.action, Some(Action::StopAt80));
        assert_eq!(charge_note(State::Unsupported, Some(0.9)).unwrap().action, None);
        let n = charge_note(State::Limited(80), Some(0.9)).unwrap();
        assert!(n.text.starts_with("Charging stops at 80%"));
        assert_eq!(n.action, Some(Action::ChargeFull));
    }

    #[test]
    fn quiet_when_fine() {
        let now = 1_800_000_000;
        let h = History {
            sessions: vec![s(now - 86_400, 8.0, Wake::Unknown, Some((98.0, 96.0)))],
            ..Default::default()
        };
        let v = build(&h, now, true);
        assert!(v.issues.is_empty());
        assert_eq!(v.status(), "Sleeping well");
    }
}
