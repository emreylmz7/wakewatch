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
    /// The battery page: health, charging, what used it.
    Battery,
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
            Action::Battery => tr!("Battery", "Pil"),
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
            Action::Battery => tr!("Battery", "Pil"),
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
    /// Sleeps in the last [`WINDOW_DAYS`].
    pub sleeps: usize,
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
    /// How long a full charge lasts now, and lasted when new (`1 h 35 min`).
    pub runtime_now: Option<String>,
    pub runtime_new: Option<String>,
    /// When health reaches 50% at this pace (`in about 2 years`).
    pub to_half: Option<String>,
    pub cycles: Option<i64>,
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
    /// A small line chart under the heading, with the label of its left edge.
    pub chart: Option<(Vec<(i64, f64)>, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct PageRow {
    pub label: String,
    pub value: String,
    pub sub: Option<String>,
    pub flag: Option<Level>,
    /// A link under the row.
    pub action: Option<Action>,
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
                action: None,
            })
            .collect();
        sections.push(Section { head: tr!("Died in its sleep", "Uykuda kapandı").into(), rows, empty: None, chart: None });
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
                action: None,
            }
        })
        .collect();
    sections.push(Section {
        head: tr!("Sleeps, newest first", "Uykular, en yenisi üstte").into(),
        rows,
        empty: Some(no_sleep_yet().into()),
        chart: None,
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
    /// For the main window's row: `at most 80%`.
    pub short: String,
    /// Charging sits at 100% a lot: worth a look.
    pub warn: bool,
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
                short: trf!("stops at {p}%", "en çok %{p}"),
                warn: false,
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
                short: tr!("100% for a trip", "yol için %100").into(),
                warn: false,
                text: trf!(
                    "Charging to 100% for your trip. It stops at 80% again on {when}.",
                    "Yol için %100'e kadar şarj oluyor. %80 sınırı {when} tarihinde kendiliğinden geri gelecek."
                ),
                action: Some(Action::StopAt80),
            });
        }
        State::TripOver => {
            return Some(ChargeNote {
                short: "100%".replace("100%", &crate::lang::pct(100.0)),
                warn: true,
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
    Some(ChargeNote { short: tr!("often at 100%", "çoğu zaman %100").into(), warn: true, text, action })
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
    Some(BatteryView {
        health,
        change,
        points: pts.clone(),
        from: month(first.0),
        runtime_now: h.runtime_now.map(time::human_duration),
        runtime_new: h.runtime_new.map(time::human_duration),
        to_half: (health > 50.0).then(|| crate::history::months_until(&h.capacity, now, 50.0).map(in_months)).flatten(),
        cycles: h.cycles,
        charge: None,
        apps: None,
    })
}

/// `in about 13 months` / `yaklaşık 13 ayda`
fn in_months(m: f64) -> String {
    if m < 1.5 {
        tr!("in about a month", "yaklaşık bir ayda").to_owned()
    } else if m < 24.0 {
        let n = m.round() as i64;
        trf!("in about {n} months", "yaklaşık {n} ayda")
    } else if m < 60.0 {
        let n = (m / 12.0).round() as i64;
        trf!("in about {n} years", "yaklaşık {n} yılda")
    } else {
        tr!("in more than five years", "beş yıldan uzun sürede").to_owned()
    }
}

/// `Holds 60% of what it did new`
pub fn health_text(health: f64) -> String {
    trf!("{:.0}% of its original capacity", "Kapasitesi yeninin %{:.0} kadarı", health)
}

/// The battery page: health over time, runtime, charging and the top apps.
pub fn battery_page(b: &BatteryView) -> Page {
    let mut rows = Vec::new();
    if b.health <= 50.0 {
        rows.push(PageRow {
            label: tr!("Worth replacing", "Değiştirmeye değer").into(),
            sub: Some(tr!("It holds less than half of what it did new.", "Yeniyken tuttuğunun yarısından azını tutuyor.").into()),
            flag: Some(Level::Bad),
            ..Default::default()
        });
    }
    if let Some(n) = &b.runtime_now {
        rows.push(PageRow {
            label: tr!("A full charge lasts", "Tam şarj").into(),
            value: trf!("about {n}", "yaklaşık {n}"),
            sub: b.runtime_new.as_ref().map(|d| trf!("{d} when new.", "Yeniyken {d}.")),
            ..Default::default()
        });
    }
    if let Some(t) = &b.to_half {
        rows.push(PageRow { label: tr!("Reaches 50%", "%50'ye iner").into(), value: t.clone(), ..Default::default() });
    }
    if let Some(c) = b.cycles {
        rows.push(PageRow { label: tr!("Charge cycles", "Şarj döngüsü").into(), value: c.to_string(), ..Default::default() });
    }
    let mut sections = vec![Section {
        head: tr!("Capacity", "Kapasite").into(),
        rows,
        empty: None,
        chart: (b.points.len() >= 3).then(|| (b.points.clone(), b.from.clone())),
    }];
    if let Some(n) = &b.charge {
        sections.push(Section {
            head: tr!("Charging", "Şarj").into(),
            rows: vec![PageRow {
                label: capital(&n.short),
                sub: Some(n.text.clone()),
                flag: n.warn.then_some(Level::Warn),
                action: n.action,
                ..Default::default()
            }],
            ..Default::default()
        });
    }
    let subtitle = match &b.change {
        Some(c) => format!("{} · {c}", health_text(b.health)),
        None => health_text(b.health),
    };
    Page { title: Action::Battery.page_title().into(), subtitle, sections, note: b.apps.clone(), file: None }
}

#[derive(Clone, Debug)]
pub struct LastSleep {
    pub duration: String,
    /// `Fri 18 Dec · 01:03 → 10:16`
    pub span: String,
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
            title: trf!("{who} woke it {}", "{who} {} uyandırdı", count_word(woken.len())),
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
        span: format!("{} · {} → {}", day(s.start), time::local_hm(s.start), time::local_hm(s.end)),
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

    View { last, issues, rows, sleeps: recent.len(), battery_health: h.battery_health, battery: battery_view(h, now) }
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
        assert_eq!(titles, ["Died in its sleep once", "Battery drained while asleep", "The mouse or keyboard woke it once"]);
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
        assert_eq!(in_months(12.6), "in about 13 months");
        assert_eq!(in_months(30.0), "in about 3 years");
        let mut b = BatteryView {
            health: 60.0,
            change: None,
            points: Vec::new(),
            from: String::new(),
            runtime_now: Some("1 h 35 min".into()),
            runtime_new: Some("2 h 40 min".into()),
            to_half: Some(in_months(30.0)),
            cycles: Some(412),
            charge: charge_note(crate::charge::State::Limited(80), None),
            apps: None,
        };
        let p = battery_page(&b);
        let labels: Vec<&str> = p.sections.iter().flat_map(|s| s.rows.iter().map(|r| r.label.as_str())).collect();
        assert_eq!(labels, ["A full charge lasts", "Reaches 50%", "Charge cycles", "Stops at 80%"]);
        assert_eq!(p.sections[1].rows[0].action, Some(Action::ChargeOnce));
        b.health = 48.0;
        assert_eq!(battery_page(&b).sections[0].rows[0].flag, Some(Level::Bad));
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
        assert_eq!(v.issues[0].title, "Fare ya da klavye 1 kez uyandırdı");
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
