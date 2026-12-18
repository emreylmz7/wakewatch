//! What the tray icon and its window say, worked out from the sleep history.
//! Plain data only, so it can be tested without a screen.

use crate::history::{History, Session, Verdict, Wake};
use crate::time;
use crate::{tr, trf};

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
    /// Charge to 100% for a day, then stop at 80% again.
    ChargeOnce,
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
            Action::BatteryApps => tr!("What used the battery?", "Pili ne tüketti?"),
            Action::WhyAwake => tr!("Why won't it sleep?", "Neden uyumuyor?"),
            Action::Details => tr!("Sleep history", "Uyku geçmişi"),
            _ => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Details => tr!("Details", "Ayrıntılar"),
            Action::TurnOffUsbWake => tr!("Turn off", "Kapat"),
            Action::WhyAwake => tr!("Why won't it sleep?", "Neden uyumuyor?"),
            Action::StopAt80 => tr!("Stop at 80%", "%80'de durdur"),
            Action::ChargeFull => tr!("Charge to 100%", "%100'e kadar şarj et"),
            Action::ChargeOnce => tr!("Charge to 100% once", "Bir kereliğine %100'e şarj et"),
            Action::BatteryApps => tr!("What used the battery?", "Pili ne tüketti?"),
            Action::Back => tr!("Back", "Geri"),
            Action::OpenText => tr!("Open as text", "Metin olarak aç"),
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
    /// Charge cycles and where the trend is heading.
    pub outlook: Option<String>,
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
                    no_blue_screen().to_owned()
                } else {
                    trf!("Blue screen, code 0x{:X}.", "Mavi ekran, kod 0x{:X}.", c.bugcheck)
                }),
                flag: Some(Level::Bad),
            })
            .collect();
        sections.push(Section { head: tr!("Died in its sleep", "Uykuda kapandı").into(), rows, empty: None });
    }
    let rows = h
        .sessions
        .iter()
        .rev()
        .take(150)
        .map(|s| {
            let mut sub = vec![s.depth.word().to_owned()];
            if let Some(r) = &s.reason {
                sub.push(r.clone());
            }
            sub.push(trf!("woke by {}", "uyandıran: {}", short_wake(&s.wake)));
            sub.push(match &s.battery {
                Some(b) if !b.on_battery => plugged_in().to_owned(),
                Some(b) => trf!("battery {}", "pil {}", pct_span(b.start_pct, b.end_pct)),
                None => tr!("battery unknown", "pil bilinmiyor").to_owned(),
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
    sections.push(Section {
        head: tr!("Sleeps, newest first", "Uykular, en yenisi üstte").into(),
        rows,
        empty: Some(no_sleep_yet().into()),
    });
    Page {
        title: Action::Details.page_title().into(),
        subtitle: trf!("{} sleeps from the Windows logs", "Windows kayıtlarından {} uyku", h.sessions.len()),
        sections,
        note: Some(
            tr!(
                "A dot marks a sleep worth a look: fast battery drain, or woken up on its own.",
                "Noktalı uykulara bakmaya değer: pil hızlı gitmiş ya da kendi kendine uyanmış."
            )
            .into(),
        ),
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
    match state {
        State::Limited(p) => {
            return Some(ChargeNote {
                text: trf!(
                    "Charging stops at {p}% while plugged in, to slow wear.",
                    "Prizdeyken şarj %{p} olunca duruyor; pil daha yavaş yıpranır."
                ),
                action: Some(Action::ChargeOnce),
            });
        }
        State::FullUntil(until) => {
            let when = format!("{} {}", day_month(until), time::local_hm(until));
            return Some(ChargeNote {
                text: trf!(
                    "Charging to 100% for your trip. It stops at 80% again on {when}.",
                    "Yol için %100'e kadar şarj oluyor. %80 sınırı {when} tarihinde kendiliğinden geri gelecek."
                ),
                action: Some(Action::StopAt80),
            });
        }
        State::TripOver => {
            return Some(ChargeNote {
                text: tr!("The one-time full charge is over.", "Bir kerelik tam şarj bitti.").into(),
                action: Some(Action::StopAt80),
            });
        }
        _ => {}
    }
    let share = plugged_full.filter(|&s| s >= 0.3)?;
    let how = if share >= 0.75 {
        tr!("most of the time", "çoğu zaman")
    } else if share >= 0.55 {
        tr!("more than half the time", "zamanın yarısından fazlasında")
    } else if share >= 0.45 {
        tr!("about half the time", "zamanın yaklaşık yarısında")
    } else if share >= 0.38 {
        tr!("almost half the time", "zamanın neredeyse yarısında")
    } else {
        tr!("a third of the time", "zamanın üçte birinde")
    };
    let (advice, action) = match state {
        State::Unsupported => (
            tr!(
                "Your laptop maker's app may let you stop charging at 80%.",
                "Laptop üreticinin uygulaması şarjı %80'de durdurmana izin verebilir."
            ),
            None,
        ),
        _ => (tr!("Stopping at 80% slows wear.", "%80'de durdurmak yıpranmayı yavaşlatır."), Some(Action::StopAt80)),
    };
    let text = trf!(
        "Plugged in, it sat at 100% {how} lately. {advice}",
        "Son zamanlarda prizdeyken {how} %100'de bekledi. {advice}"
    );
    Some(ChargeNote { text, action })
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
        let since = time::since_month(first.0);
        if diff.abs() < 0.5 {
            trf!("steady {since}", "{since} sabit")
        } else if diff < 0.0 {
            trf!("−{:.0} {since}", "{since} −{:.0}", -diff)
        } else {
            trf!("+{:.0} {since}", "{since} +{:.0}", diff)
        }
    });
    let runtime = match (h.runtime_now, h.runtime_new) {
        (Some(n), Some(d)) => Some(trf!(
            "A full charge lasts about {} ({} when new).",
            "Tam şarj yaklaşık {} gidiyor (yeniyken {}).",
            time::human_duration(n),
            time::human_duration(d)
        )),
        (Some(n), None) => Some(trf!(
            "A full charge lasts about {}.",
            "Tam şarj yaklaşık {} gidiyor.",
            time::human_duration(n)
        )),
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
        outlook: outlook(h.cycles, health, crate::history::months_until(&h.capacity, now, 50.0)),
    })
}

/// `About 13 months until it holds half of what it did new.` and the cycles.
fn outlook(cycles: Option<i64>, health: f64, months: Option<f64>) -> Option<String> {
    let trend = if health <= 50.0 {
        Some(tr!(
            "It holds less than half of what it did new: worth replacing.",
            "Yeniyken tuttuğunun yarısından azını tutuyor: değiştirmeye değer."
        )
        .to_owned())
    } else {
        months.map(|m| {
            let when = if m < 1.5 {
                tr!("about a month", "yaklaşık bir ayda").to_owned()
            } else if m < 24.0 {
                let n = m.round() as i64;
                trf!("about {n} months", "yaklaşık {n} ayda")
            } else if m < 60.0 {
                let n = (m / 12.0).round() as i64;
                trf!("about {n} years", "yaklaşık {n} yılda")
            } else {
                tr!("more than five years", "beş yıldan uzun sürede").to_owned()
            };
            trf!("At this pace it reaches 50% in {when}.", "Bu gidişle {when} %50'ye iner.")
        })
    };
    let cycles = cycles.map(|c| trf!("{c} charge cycles.", "{c} şarj döngüsü."));
    match (cycles, trend) {
        (Some(c), Some(t)) => Some(format!("{c} {t}")),
        (c, t) => c.or(t),
    }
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

pub(crate) fn day_month(ts: i64) -> String {
    day(ts).split_once(' ').map(|(_, dm)| dm.to_owned()).unwrap_or_default()
}

fn short_wake(w: &Wake) -> String {
    match w {
        Wake::Unknown => tr!("lid or a key", "kapak ya da bir tuş").into(),
        Wake::PowerButton => tr!("power button", "güç düğmesi").into(),
        Wake::Device(t) if t.contains("USB") => tr!("a USB device", "bir USB aygıtı").into(),
        Wake::Device(t) if t.to_lowercase().contains("ethernet") || t.contains("GbE") => {
            tr!("the network card", "ağ kartı").into()
        }
        Wake::Device(t) => t.chars().take(32).collect(),
        Wake::Timer(o) if o.is_empty() => tr!("a wake timer", "bir uyandırma zamanlayıcısı").into(),
        Wake::Timer(o) => trf!("timer: {}", "zamanlayıcı: {}", o.chars().take(26).collect::<String>()),
        Wake::SleepToHibernate => tr!("moved to hibernate", "hazırda bekletmeye geçti").into(),
        Wake::Other(n) => trf!("other (type {n})", "diğer (tür {n})"),
    }
}

fn short_reason(r: &str) -> &str {
    if r == crate::history::reason_label(0) {
        tr!("lid or button", "kapak ya da düğme")
    } else {
        r
    }
}

pub(crate) fn plugged_in() -> &'static str {
    tr!("plugged in", "prizde")
}

pub(crate) fn no_sleep_yet() -> &'static str {
    tr!("Windows has no sleep recorded yet.", "Windows'ta henüz kayıtlı uyku yok.")
}

fn no_blue_screen() -> &'static str {
    tr!(
        "No blue screen: the power was lost while asleep.",
        "Mavi ekran yok: uykudayken elektrik kesilmiş gibi kapandı."
    )
}

/// `96% → 90%` / `%96 → %90`
fn pct_span(a: f64, b: f64) -> String {
    format!("{} → {}", crate::lang::pct(a), crate::lang::pct(b))
}

fn battery_text(s: &Session, with_pct_sign_both: bool) -> String {
    match &s.battery {
        Some(b) if !b.on_battery => plugged_in().into(),
        Some(b) if with_pct_sign_both => pct_span(b.start_pct, b.end_pct),
        Some(b) => trf!("{:.0} → {:.0}%", "%{:.0} → {:.0}", b.start_pct, b.end_pct),
        None => match &s.wake {
            Wake::Device(t) if t.contains("USB") => tr!("USB wake", "USB ile").into(),
            Wake::Device(_) => tr!("device wake", "aygıtla").into(),
            Wake::Timer(_) => tr!("timer wake", "zamanlayıcıyla").into(),
            _ => "–".into(),
        },
    }
}

fn count_word(n: usize) -> String {
    match n {
        1 => tr!("once", "1 kez").into(),
        2 => tr!("twice", "2 kez").into(),
        n => trf!("{n} times", "{n} kez"),
    }
}

fn join_dates(ts: &[i64]) -> String {
    let parts: Vec<String> = ts.iter().map(|&t| format!("{} {}", day_month(t), time::local_hm(t))).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        2 => trf!("{} and {}", "{} ve {}", parts[0], parts[1]),
        n => trf!("{}, … and {}", "{}, … ve {}", parts[..2].join(", "), parts[n - 1]),
    }
}

/// `usb_wake_armed`: a mouse or keyboard may still wake the PC.
/// Times the lid guard hibernated the PC: `(when, minutes it was awake,
/// what kept it awake)`, read from our own journal.
pub fn lid_guard_events() -> Vec<(i64, i64, Option<String>)> {
    crate::journal::tail(3000)
        .iter()
        .filter(|l| crate::journal::field(l, "kind").as_deref() == Some("lid_guard"))
        .filter_map(|l| {
            Some((
                crate::journal::field_i64(l, "ts")?,
                crate::journal::field_i64(l, "awake_min").unwrap_or(1),
                crate::journal::field(l, "held_by"),
            ))
        })
        .collect()
}

pub fn build(h: &History, now: i64, usb_wake_armed: bool) -> View {
    build_with(h, now, usb_wake_armed, &[])
}

pub fn build_with(h: &History, now: i64, usb_wake_armed: bool, guards: &[(i64, i64, Option<String>)]) -> View {
    let since = now - WINDOW_DAYS * 86_400;
    let recent: Vec<&Session> = h.sessions.iter().filter(|s| s.end >= since).collect();
    let mut issues = Vec::new();

    let crashes: Vec<_> = h.crashes.iter().filter(|c| c.at >= since).collect();
    if let Some(last) = crashes.last() {
        let times: Vec<i64> = crashes.iter().map(|c| c.at).collect();
        let cause = if crashes.iter().all(|c| c.bugcheck == 0) {
            no_blue_screen()
        } else {
            tr!("Windows stopped with an error (blue screen).", "Windows bir hatayla durdu (mavi ekran).")
        };
        issues.push(Issue {
            level: Level::Bad,
            title: trf!("Died in its sleep {}", "Uykuda {} kapandı", count_word(crashes.len())),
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
        let more = if hot.len() > 1 { trf!(" ({} sleeps like this)", " (böyle {} uyku var)", hot.len()) } else { String::new() };
        issues.push(Issue {
            level,
            title: drained_title().into(),
            body: trf!(
                "Lost {lost:.0}% in {} on {}{more}. It was probably awake in the bag.",
                "{1}: {0} içinde %{lost:.0} gitti{more}. Büyük ihtimalle çantada uyanık kaldı.",
                time::human_duration(worst.duration()),
                day_month(worst.start)
            ),
            action: Action::Details,
            at: hot.iter().map(|s| s.end).max().unwrap_or(worst.end),
        });
    }

    let guards: Vec<&(i64, i64, Option<String>)> = guards.iter().filter(|g| g.0 >= since).collect();
    if let Some((last, minutes, held)) = guards.last() {
        let when = format!("{} {}", day_month(*last), time::local_hm(*last));
        let body = if guards.len() == 1 {
            trf!(
                "On battery, it stayed awake {minutes} min with the lid closed ({when}). Wakewatch hibernated it.",
                "Pildeyken kapak kapalı {minutes} dk uyanık kaldı ({when}). Wakewatch hazırda beklemeye aldı."
            )
        } else {
            trf!(
                "On battery, it stayed awake with the lid closed {}. Last: {when}, {minutes} min. Wakewatch hibernated it each time.",
                "Pildeyken kapak kapalı {} uyanık kaldı. Son: {when}, {minutes} dk. Wakewatch her seferinde hazırda beklemeye aldı.",
                count_word(guards.len())
            )
        };
        let body = match held {
            Some(h) => format!("{body} {}", trf!("Kept awake by: {h}.", "Uyanık tutan: {h}.")),
            None => body,
        };
        issues.push(Issue {
            level: Level::Warn,
            title: tr!("Awake with the lid closed", "Kapak kapalıyken uyanık").into(),
            body,
            action: Action::Details,
            at: *last,
        });
    }

    let woken: Vec<&&Session> = recent.iter().filter(|s| s.wake.is_unattended()).collect();
    if let Some(last) = woken.last() {
        let usb = woken.iter().all(|s| matches!(&s.wake, Wake::Device(t) if t.contains("USB")));
        let who = if usb { mouse_or_keyboard().to_owned() } else { capital(&short_wake(&last.wake)) };
        issues.push(Issue {
            level: Level::Warn,
            title: if usb { tr!("USB wake-ups", "USB uyandırmaları").into() } else { woken_title().into() },
            body: trf!(
                "{who} woke the PC {} on its own. Last: {}.",
                "{who} bilgisayarı {} kendiliğinden uyandırdı. Son: {}.",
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
            s.depth.word(),
            s.reason.as_deref().map(|r| format!(" · {}", short_reason(r))).unwrap_or_default()
        ),
        battery: match &s.battery {
            Some(b) if !b.on_battery => format!("{} ({})", plugged_in(), crate::lang::pct(b.end_pct)),
            Some(_) => battery_text(s, true),
            None => tr!("not recorded", "kayıt yok").into(),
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
            0 => tr!("Sleeping well", "Uykular iyi").into(),
            1 => tr!("1 thing needs attention", "Bakılması gereken 1 şey var").into(),
            n => trf!("{n} things need attention", "Bakılması gereken {n} şey var"),
        }
    }

    /// The text shown when the mouse rests on the tray icon (max 127 chars).
    pub fn tooltip(&self) -> String {
        let mut t = match &self.last {
            Some(l) => match l.drop {
                Some(d) if d >= 0.5 => trf!("Last sleep: {}, battery −{d:.0}%", "Son uyku: {}, pil −%{d:.0}", l.duration),
                _ => trf!("Last sleep: {}", "Son uyku: {}", l.duration),
            },
            None => tr!("Wakewatch: no sleep recorded yet", "Wakewatch: henüz kayıtlı uyku yok").into(),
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

pub(crate) fn drained_title() -> &'static str {
    tr!("Battery drained while asleep", "Uykuda pil hızlı gitti")
}

pub(crate) fn woken_title() -> &'static str {
    tr!("Woken up on its own", "Kendi kendine uyandı")
}

pub(crate) fn mouse_or_keyboard() -> &'static str {
    tr!("The mouse or keyboard", "Fare ya da klavye")
}

pub(crate) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Battery, Crash, Depth};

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
        let v = build_with(&History::default(), now, false, &[(now - 3600, 6, Some("Chrome (Video Wake Lock)".into())), (now - 40 * 86_400, 3, None)]);
        assert_eq!(v.issues.len(), 1);
        assert_eq!(v.issues[0].title, "Awake with the lid closed");
        assert!(v.issues[0].body.contains("6 min"));
        assert!(v.issues[0].body.ends_with("Kept awake by: Chrome (Video Wake Lock)."), "{}", v.issues[0].body);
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
        assert_eq!(n.action, Some(Action::ChargeOnce));
        let n = charge_note(State::FullUntil(1_800_000_000), None).unwrap();
        assert!(n.text.starts_with("Charging to 100% for your trip. It stops at 80% again on "), "{}", n.text);
        assert_eq!(n.action, Some(Action::StopAt80));
        assert_eq!(charge_note(State::TripOver, None).unwrap().action, Some(Action::StopAt80));
    }

    #[test]
    fn battery_outlook() {
        assert_eq!(outlook(None, 60.0, Some(12.6)).unwrap(), "At this pace it reaches 50% in about 13 months.");
        assert_eq!(outlook(Some(412), 60.0, Some(30.0)).unwrap(), "412 charge cycles. At this pace it reaches 50% in about 3 years.");
        assert!(outlook(None, 48.0, None).unwrap().contains("worth replacing"));
        assert_eq!(outlook(None, 60.0, None), None);
    }

    #[test]
    fn speaks_turkish() {
        crate::lang::here(true);
        let now = 1_800_000_000;
        let h = History {
            sessions: vec![s(now - 86_400, 8.0, Wake::Device("USB Root Hub".into()), Some((98.0, 96.0)))],
            ..Default::default()
        };
        let v = build(&h, now, true);
        assert_eq!(v.status(), "Bakılması gereken 1 şey var");
        assert_eq!(v.issues[0].title, "USB uyandırmaları");
        assert!(v.issues[0].body.starts_with("Fare ya da klavye bilgisayarı 1 kez"), "{}", v.issues[0].body);
        assert_eq!(v.last.as_ref().unwrap().battery, "%98 → %96");
        assert_eq!(time::human_duration(8 * 3600 + 5 * 60), "8 sa 05 dk");
        let n = charge_note(crate::charge::State::Limited(80), None).unwrap();
        assert!(n.text.starts_with("Prizdeyken şarj %80"));
        assert_eq!(Action::BatteryApps.label(), "Pili ne tüketti?");
        crate::lang::here(false);
        assert_eq!(v.status(), "1 thing needs attention");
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
