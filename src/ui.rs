//! The icon next to the clock and the small window it opens.
//!
//! Everything here runs on the recorder's window thread. Reading the sleep
//! history takes a second or two, so that happens on a helper thread, which
//! posts `WM_DATA` back when it is done.

use crate::history::{self, History, Verdict, Wake};
use crate::view::{self, Action, Level, Page, View};
use crate::winutil::{self, wide};
use crate::{fixes, paths, time};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipCreateFromHDC, GdipCreatePen1, GdipDeleteGraphics, GdipDeletePen, GdipDrawLines,
    GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap, GdipSetSmoothingMode, GdiplusStartup,
    GdiplusStartupInput, LineCapRound, LineJoinRound, PointF, SmoothingModeAntiAlias, UnitPixel,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::{tr, trf};

pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_DATA: u32 = WM_APP + 2;
/// A slow action finished on its thread; the result waits in `JOB`.
pub const WM_JOB: u32 = WM_APP + 3;
/// `wakewatchd --notify-test`: show a sample notification.
pub const WM_NOTIFY_TEST: u32 = WM_APP + 9;
/// Who the notifications come from, for Windows.
const APP_ID: &str = "Wakewatch.Recorder";
pub const TIMER_REFRESH: usize = 2;
pub const TIMER_AFTER_WAKE: usize = 3;
const TIMER_RETRY_ICON: usize = 4;
const REFRESH_MS: u32 = 30 * 60 * 1000;
const POPUP_CLASS: &str = "WakewatchPopup";
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
const WIDTH: f32 = 380.0;

// ---------------------------------------------------------------- state

enum Click {
    OpenPopup,
    OpenFile(PathBuf),
    Run(Action),
}

struct Tray {
    owner: HWND,
    popup: HWND,
    icon: HICON,
    has_icon: bool,
    taskbar_created: u32,
    loading: bool,
    history: Option<History>,
    view: Option<View>,
    light: bool,
    scale: f32,
    links: Vec<(RECT, Action)>,
    hidden_at: u64,
    /// The window got the focus at least once since it was shown. Only then
    /// does losing the focus close it (Windows may refuse to give it focus).
    focused: bool,
    balloon_click: Option<Click>,
    pending_balloon: Option<(String, String, Click)>,
    /// A report shown in place of the main view, and how far it is scrolled.
    page: Option<Page>,
    scroll: i32,
    max_scroll: i32,
    /// The page action still running, if the user is waiting for it.
    waiting: Option<Action>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// History read on the helper thread, waiting for the window thread.
static LOADED: Mutex<Option<(History, bool)>> = Mutex::new(None);

/// What a slow action found, waiting for the window thread.
enum JobResult {
    Page(Action, Option<Page>),
    Charge(Option<u8>, Result<u8, Option<String>>),
    /// "Charge to 100% once" started: until when.
    Trip(Result<i64, Option<String>>),
    /// The trip ended and we tried to stop at 80% again (`None`: no helper,
    /// so it needs a click).
    TripEnded(Option<Result<u8, Option<String>>>),
    /// Programs that kept the screen on or the PC awake while nobody used it.
    Holders(String),
}

/// Whether this stretch of idle time was already looked at, and what was
/// told on which day (once a day for the same culprits).
static IDLE: Mutex<(bool, i64, String)> = Mutex::new((false, 0, String::new()));

/// Decide whether to ask what keeps the PC awake. Pure, so it can be tested.
pub fn should_check_idle(idle: i64, timeout: u32, checked: bool) -> bool {
    timeout > 0 && !checked && idle >= i64::from(timeout) + 120
}
static JOB: Mutex<Vec<JobResult>> = Mutex::new(Vec::new());
/// When we last tried to end a trip, so a failure is not retried every 30 s.
static TRIP_TRIED: Mutex<i64> = Mutex::new(0);

/// Borrow the state briefly. Never call into Windows while holding it:
/// Windows may call straight back into our window procedures.
fn with<R>(f: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.with(|t| t.try_borrow_mut().ok().and_then(|mut t| t.as_mut().map(f)))
}

// ---------------------------------------------------------------- saved marks

/// `seen`: problems up to this time were already shown to the user.
/// `notified`: sleeps up to this time were already announced.
fn load_marks() -> (i64, Option<i64>) {
    let text = std::fs::read_to_string(paths::data_dir().join("ui-state.txt")).unwrap_or_default();
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('=')?.trim().parse::<i64>().ok())
    };
    (get("seen").unwrap_or(0), get("notified"))
}

fn save_marks(seen: i64, notified: Option<i64>) {
    let mut s = format!("seen={seen}\n");
    if let Some(n) = notified {
        s.push_str(&format!("notified={n}\n"));
    }
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(paths::data_dir().join("ui-state.txt"), s);
}

// ---------------------------------------------------------------- icon

macro_rules! png {
    ($v:literal, $s:literal) => {
        ($v, $s, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/", $v, "-", $s, ".png")) as &[u8])
    };
}

static ICONS: [(&str, i32, &[u8]); 12] = [
    png!("icon", 16), png!("icon", 20), png!("icon", 24), png!("icon", 32), png!("icon", 40), png!("icon", 48),
    png!("icon-dot", 16), png!("icon-dot", 20), png!("icon-dot", 24), png!("icon-dot", 32), png!("icon-dot", 40), png!("icon-dot", 48),
];

fn make_icon(owner: HWND, _light_taskbar: bool, dot: bool) -> HICON {
    // The violet tile has its own colour: the same icon on light and dark taskbars.
    let variant = if dot { "icon-dot" } else { "icon" };
    let want = unsafe { GetSystemMetricsForDpiSafe(SM_CXSMICON, GetDpiForWindow(owner)) };
    let (_, size, bytes) = ICONS
        .iter()
        .filter(|(v, _, _)| *v == variant)
        .find(|(_, s, _)| *s >= want)
        .or_else(|| ICONS.iter().filter(|(v, _, _)| *v == variant).last())
        .copied()
        .unwrap();
    unsafe { CreateIconFromResourceEx(bytes.as_ptr(), bytes.len() as u32, 1, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }
}

#[allow(non_snake_case)]
unsafe fn GetSystemMetricsForDpiSafe(index: SYSTEM_METRICS_INDEX, dpi: u32) -> i32 {
    let v = unsafe { windows_sys::Win32::UI::HiDpi::GetSystemMetricsForDpi(index, dpi.max(96)) };
    if v > 0 { v } else { 16 }
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

fn base_data(owner: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = owner;
    d.uID = 1;
    d
}

/// Add or update the tray icon to match the current view.
fn update_icon(add: bool) {
    let Some((owner, light, tip, dot, old)) = with(|t| {
        let (seen, _) = load_marks();
        let tip = match &t.view {
            Some(v) => v.tooltip(),
            None => tr!("Wakewatch: reading sleep history…", "Wakewatch: uyku geçmişi okunuyor…").to_owned(),
        };
        let dot = t.view.as_ref().is_some_and(|v| v.has_new(seen));
        (t.owner, winutil::light_theme(), tip, dot, t.icon)
    }) else {
        return;
    };
    let icon = make_icon(owner, light, dot);
    let mut d = base_data(owner);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = icon;
    copy_into(&mut d.szTip, &tip);
    let ok = unsafe {
        if add {
            let ok = Shell_NotifyIconW(NIM_ADD, &d) != 0;
            if ok {
                d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &d);
            }
            ok
        } else {
            Shell_NotifyIconW(NIM_MODIFY, &d) != 0
        }
    };
    if !old.is_null() {
        unsafe { DestroyIcon(old) };
    }
    let pending = with(|t| {
        t.icon = icon;
        if add {
            t.has_icon = ok;
        }
        if t.has_icon { t.pending_balloon.take() } else { None }
    })
    .flatten();
    if add && !ok {
        unsafe { SetTimer(owner, TIMER_RETRY_ICON, 5_000, None) };
    }
    if let Some((title, body, click)) = pending {
        balloon(&title, &body, click);
    }
}

fn balloon(title: &str, body: &str, click: Click) {
    let Some(ready) = with(|t| t.has_icon) else { return };
    if !ready {
        with(|t| t.pending_balloon = Some((title.to_owned(), body.to_owned(), click)));
        return;
    }
    let Some(owner) = with(|t| {
        t.balloon_click = Some(click);
        t.owner
    }) else {
        return;
    };
    let mut d = base_data(owner);
    d.uFlags = NIF_INFO;
    // Our own icon in the notification, not Windows' yellow warning sign.
    let big = balloon_icon();
    if big.is_null() {
        d.dwInfoFlags = NIIF_INFO;
    } else {
        d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        d.hBalloonIcon = big;
    }
    copy_into(&mut d.szInfoTitle, title);
    copy_into(&mut d.szInfo, body);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

fn icon_png(size: i32) -> &'static [u8] {
    ICONS.iter().find(|(v, s, _)| *v == "icon" && *s == size).map(|i| i.2).unwrap_or(&[])
}

/// The large icon shown inside notifications (made once).
fn balloon_icon() -> HICON {
    static ICON: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    *ICON.get_or_init(|| {
        let b = icon_png(48);
        unsafe { CreateIconFromResourceEx(b.as_ptr(), b.len() as u32, 1, 0x0003_0000, 48, 48, LR_DEFAULTCOLOR) as isize }
    }) as HICON
}

/// Tell Windows our name and icon, so notifications say "Wakewatch" with the
/// violet icon instead of "wakewatchd.exe". Call before any window exists.
pub fn register_app() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let icon = paths::data_dir().join("wakewatch.png");
    let _ = std::fs::create_dir_all(paths::data_dir());
    if std::fs::read(&icon).ok().as_deref() != Some(icon_png(48)) {
        let _ = std::fs::write(&icon, icon_png(48));
    }
    let key = wide(&format!(r"Software\Classes\AppUserModelId\{APP_ID}"));
    for (name, value) in [("DisplayName", "Wakewatch".to_owned()), ("IconUri", icon.display().to_string())] {
        let v = wide(&value);
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                wide(name).as_ptr(),
                REG_SZ,
                v.as_ptr().cast(),
                (v.len() * 2) as u32,
            )
        };
    }
    unsafe { SetCurrentProcessExplicitAppUserModelID(wide(APP_ID).as_ptr()) };
}

/// Remove what [`register_app`] wrote (on uninstall).
pub fn unregister_app() {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
    let key = wide(&format!(r"Software\Classes\AppUserModelId\{APP_ID}"));
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
}

/// A notification that opens the window when clicked.
pub fn notify(title: &str, body: &str) {
    balloon(title, body, Click::OpenPopup);
}

/// Tell the user the recorder found a crash (called once at start).
pub fn crash_found(summary: &str, report: PathBuf) {
    balloon(tr!("Your PC crashed", "Bilgisayarın çöktü"), summary, Click::OpenFile(report));
}

// ---------------------------------------------------------------- data

pub fn refresh() {
    let Some(owner) = with(|t| {
        if t.loading {
            return None;
        }
        t.loading = true;
        Some(t.owner as isize)
    })
    .flatten() else {
        return;
    };
    std::thread::spawn(move || {
        let h = history::load(400);
        let armed = !fixes::input_devices_armed().is_empty();
        if let Ok(mut slot) = LOADED.lock() {
            *slot = Some((h, armed));
        }
        unsafe { PostMessageW(owner as HWND, WM_DATA, 0, 0) };
    });
}

/// A short message about a sleep that went wrong, or `None` when it was fine.
fn sleep_warning(s: &history::Session) -> Option<(String, String)> {
    if let (Some(rate), Some(b)) = (s.drain_per_hour(), s.battery.as_ref()) {
        if !matches!(s.verdict(), Verdict::Good) && !s.wake.is_unattended() {
            let _ = rate;
            return Some((
                view::drained_title().into(),
                trf!(
                    "Lost {:.0}% in {} ({} → {}). It was probably awake, not sleeping.",
                    "{1} içinde %{0:.0} gitti ({2} → {3}). Büyük ihtimalle uyumadı, uyanık kaldı.",
                    b.start_pct - b.end_pct,
                    time::human_duration(s.duration()),
                    time::local_hm(s.start),
                    time::local_hm(s.end)
                ),
            ));
        }
    }
    if s.wake.is_unattended() {
        let who = match &s.wake {
            Wake::Device(t) if t.contains("USB") => view::mouse_or_keyboard().to_owned(),
            other => view::capital(&other.label()),
        };
        let body = trf!("{who} woke the PC at {}.", "{who} bilgisayarı uyandırdı (saat {}).", time::local_hm(s.end));
        return Some((view::woken_title().into(), body));
    }
    None
}

fn on_data() {
    let Some((h, armed)) = LOADED.lock().ok().and_then(|mut s| s.take()) else { return };
    let now = time::unix_now();
    let mut v = view::build_with(&h, now, armed, &view::lid_guard_events());
    if let Some(b) = v.battery.as_mut() {
        b.charge = view::charge_note(crate::charge::state(), h.plugged_full);
        b.apps = crate::appenergy::summary_line(now);
    }
    let newest = h.sessions.last().map(|s| s.end);
    let (seen, notified) = load_marks();
    // Announce the newest problem sleep we have not announced yet. On the
    // very first run, start from now instead of announcing old history.
    let warning = match notified {
        Some(n) => h.sessions.iter().rev().filter(|s| s.end > n).find_map(sleep_warning),
        None => None,
    };
    if newest.is_some() {
        save_marks(seen, newest.max(notified));
    }
    let visible = with(|t| {
        t.loading = false;
        t.history = Some(h);
        t.view = Some(v);
        unsafe { IsWindowVisible(t.popup) != 0 }
    })
    .unwrap_or(false);
    update_icon(false);
    if visible {
        show_popup(false);
    }
    if let Some((title, body)) = warning {
        balloon(&title, &body, Click::OpenPopup);
    }
}

// ---------------------------------------------------------------- actions

/// Write the full sleep history as text; returns the file.
fn write_history() -> Option<PathBuf> {
    let text = with(|t| t.history.as_ref().map(|h| history::text(h, 300))).flatten()?;
    let path = paths::data_dir().join("sleep-history.txt");
    let header = tr!(
        "SLEEP HISTORY (from Windows logs, newest last)\n\
        ==============================================\n\
        !  = needs a look,  !! = a real problem\n\
        why  = what sent it to sleep, woke = what woke it up\n\
        %/h  = battery lost per hour while asleep on battery\n\n",
        "UYKU GEÇMİŞİ (Windows kayıtlarından, en yenisi sonda)\n\
        =====================================================\n\
        !  = bakmaya değer,  !! = gerçek sorun\n\
        neden = uykuya ne gönderdi, uyandıran = ne uyandırdı\n\
        %/sa  = pildeyken uykuda saatte giden pil\n\n"
    );
    std::fs::write(&path, format!("{header}{text}")).ok()?;
    Some(path)
}

fn open_details() {
    let Some(mut page) = with(|t| t.history.as_ref().map(view::history_page)).flatten() else { return };
    page.file = write_history();
    show_page(page);
}

fn show_page(page: Page) {
    with(|t| {
        t.page = Some(page);
        t.scroll = 0;
    });
    show_popup(true);
}

/// Actions that open a page keep the window open; the rest close it first.
fn keeps_window(a: Action) -> bool {
    matches!(a, Action::Back | Action::Details | Action::BatteryApps | Action::WhyAwake | Action::OpenText)
}

fn run_action(action: Action) {
    let Some(owner) = with(|t| t.owner) else { return };
    match action {
        Action::Details => open_details(),
        Action::TurnOffUsbWake => {
            if let Some(changed) = fixes::turn_off_input_wake(owner) {
                let body = if changed.is_empty() {
                    tr!(
                        "Nothing changed. Windows may have refused; try again.",
                        "Hiçbir şey değişmedi. Windows reddetmiş olabilir; yeniden dene."
                    )
                    .to_owned()
                } else {
                    trf!(
                        "{} can no longer wake the PC. The lid and the power button still do.",
                        "{} artık bilgisayarı uyandıramaz. Kapak ve güç düğmesi yine uyandırır.",
                        changed.join(", ")
                    )
                };
                balloon(tr!("USB wake-ups turned off", "USB uyandırmaları kapandı"), &body, Click::OpenPopup);
                refresh();
            }
        }
        Action::ChargeOnce => {
            let o = owner as isize;
            std::thread::spawn(move || {
                let r = crate::charge::charge_once(o as HWND);
                finish(o, JobResult::Trip(r));
            });
        }
        Action::StopAt80 | Action::ChargeFull => {
            let limit = (action == Action::StopAt80).then_some(crate::charge::LIMIT);
            let o = owner as isize;
            std::thread::spawn(move || {
                let r = crate::charge::set(o as HWND, limit);
                finish(o, JobResult::Charge(limit, r));
            });
        }
        Action::BatteryApps | Action::WhyAwake => {
            // Asking Windows takes seconds: show the page at once (the last
            // result if there is one), fill it in when the answer comes.
            let cached = (action == Action::BatteryApps)
                .then(crate::appenergy::last_summary)
                .flatten()
                .map(|s| {
                    let mut p = crate::appenergy::page(&s, None);
                    p.subtitle = trf!("{} · updating…", "{} · güncelleniyor…", p.subtitle);
                    p
                });
            show_page(cached.unwrap_or_else(|| Page {
                title: action.page_title().to_owned(),
                subtitle: tr!("Asking Windows…", "Windows'a soruluyor…").into(),
                note: Some(tr!("This takes a few seconds.", "Birkaç saniye sürer.").into()),
                ..Default::default()
            }));
            with(|t| t.waiting = Some(action));
            let h = with(|t| t.history.clone()).flatten();
            let o = owner as isize;
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let page = if action == Action::BatteryApps {
                    crate::appenergy::check(o as HWND)
                        .and_then(|path| crate::appenergy::last_summary().map(|s| crate::appenergy::page(&s, Some(path))))
                } else {
                    fixes::why_awake(o as HWND, h.as_ref()).map(|(_, p)| p)
                };
                crate::journal::write(
                    "action",
                    &[
                        ("what", crate::journal::q(action.label())),
                        ("ms", started.elapsed().as_millis().to_string()),
                        ("ok", page.is_some().to_string()),
                    ],
                );
                finish(o, JobResult::Page(action, page));
            });
        }
        Action::Back => {
            with(|t| {
                t.page = None;
                t.scroll = 0;
                t.waiting = None;
            });
            show_popup(true);
        }
        Action::OpenText => {
            let file = with(|t| t.page.as_ref().and_then(|p| p.file.clone())).flatten();
            hide_popup();
            if let Some(f) = file {
                winutil::open(&f.display().to_string());
            }
        }
    }
}

/// Hand a finished job to the window thread.
fn finish(owner: isize, r: JobResult) {
    if let Ok(mut slot) = JOB.lock() {
        slot.push(r);
    }
    unsafe { PostMessageW(owner as HWND, WM_JOB, 0, 0) };
}

fn on_job() {
    let jobs: Vec<JobResult> = JOB.lock().map(|mut s| s.drain(..).collect()).unwrap_or_default();
    for r in jobs {
        on_one_job(r);
    }
}

/// After the trip day, stop at 80% again (called every 30 s by the recorder).
pub fn check_trip() {
    if crate::charge::state() != crate::charge::State::TripOver {
        return;
    }
    let now = time::unix_now();
    match TRIP_TRIED.lock() {
        Ok(mut t) if now - *t >= 3600 => *t = now,
        _ => return,
    }
    let Some(o) = with(|t| t.owner as isize) else { return };
    std::thread::spawn(move || {
        let r = match crate::charge::set_quietly(Some(crate::charge::LIMIT)) {
            Err(None) => None,
            other => Some(other),
        };
        finish(o, JobResult::TripEnded(r));
    });
}

/// Nobody has used the PC for longer than the screen-off or sleep time, yet
/// it is still awake: ask (through the helper, never a prompt) what holds it,
/// and say so. Called every 30 s by the recorder.
pub fn check_idle() {
    let now = time::unix_now();
    let idle = now - crate::lidguard::last_input(now);
    let on_battery = crate::sys::power().ac == Some(false);
    let checked = match IDLE.lock() {
        Ok(mut s) => {
            if idle < 60 {
                s.0 = false;
            }
            s.0
        }
        Err(_) => return,
    };
    if !should_check_idle(idle, crate::lidguard::idle_timeout(on_battery), checked) {
        return;
    }
    if let Ok(mut s) = IDLE.lock() {
        s.0 = true;
    }
    let Some(o) = with(|t| t.owner as isize) else { return };
    std::thread::spawn(move || {
        let Some(h) = fixes::holders_quietly() else { return };
        let text = fixes::holders_text(&h);
        if text.is_empty() {
            return;
        }
        let day = now / 86_400;
        let told = IDLE.lock().map(|s| s.1 == day && s.2 == text).unwrap_or(true);
        if !told {
            if let Ok(mut s) = IDLE.lock() {
                s.1 = day;
                s.2 = text.clone();
            }
            crate::journal::write("held_awake", &[("held_by", crate::journal::q(&text))]);
            finish(o, JobResult::Holders(text));
        }
    });
}

fn on_one_job(r: JobResult) {
    match r {
        JobResult::Page(action, page) => {
            let still_waiting = with(|t| t.waiting.take() == Some(action)).unwrap_or(false);
            match page {
                Some(p) if still_waiting => {
                    let scroll = with(|t| t.scroll).unwrap_or(0);
                    show_page(p);
                    with(|t| t.scroll = scroll);
                    show_popup(false);
                }
                // Declined at the UAC prompt or nothing came back: leave the page.
                None if still_waiting => {
                    with(|t| t.page = None);
                    hide_popup();
                }
                _ => {}
            }
            if action == Action::BatteryApps {
                refresh();
            }
        }
        JobResult::Charge(limit, r) => {
            match r {
                Ok(_) if limit.is_some() => balloon(
                    tr!("Charging stops at 80%", "Şarj %80'de duracak"),
                    tr!(
                        "While plugged in, the battery now stops at 80%, which slows wear. Before a long trip, choose Charge to 100%.",
                        "Prizdeyken pil artık %80'de duruyor; bu yıpranmayı yavaşlatır. Uzun yoldan önce \"%100'e kadar şarj et\"i seç."
                    ),
                    Click::OpenPopup,
                ),
                Ok(_) => balloon(
                    tr!("Charging to 100%", "%100'e kadar şarj"),
                    tr!("The battery charges fully again.", "Pil yeniden tam doluyor."),
                    Click::OpenPopup,
                ),
                Err(None) => return,
                Err(Some(e)) => balloon(tr!("Couldn't change the charge limit", "Şarj sınırı değiştirilemedi"), &e, Click::OpenPopup),
            }
            refresh();
        }
        JobResult::Trip(r) => {
            match r {
                Ok(until) => {
                    let when = format!("{} {}", view::day_month(until), time::local_hm(until));
                    balloon(
                        tr!("Full charge for your trip", "Yol için tam şarj"),
                        &trf!(
                            "The battery charges to 100% now. On {when}, it stops at 80% again by itself.",
                            "Pil şimdi %100'e kadar dolacak. {when} tarihinde sınır kendiliğinden yine %80 olacak."
                        ),
                        Click::OpenPopup,
                    )
                }
                Err(None) => return,
                Err(Some(e)) => balloon(tr!("Couldn't change the charge limit", "Şarj sınırı değiştirilemedi"), &e, Click::OpenPopup),
            }
            refresh();
        }
        JobResult::Holders(text) => balloon(
            tr!("Something is keeping your PC awake", "Bilgisayarı uyanık tutan bir şey var"),
            &trf!(
                "{text}. Windows cannot turn off the screen or sleep while it is there.",
                "{text}. Bu varken Windows ekranı kapatamıyor ya da uyuyamıyor."
            ),
            Click::Run(Action::WhyAwake),
        ),
        JobResult::TripEnded(r) => {
            match r {
                Some(Ok(_)) => balloon(
                    tr!("Back to stopping at 80%", "Şarj yine %80'de duracak"),
                    tr!("The one-time full charge is over.", "Bir kerelik tam şarj bitti."),
                    Click::OpenPopup,
                ),
                None => balloon(
                    tr!("The one-time full charge is over", "Bir kerelik tam şarj bitti"),
                    tr!("Click to stop charging at 80% again.", "Şarjı yine %80'de durdurmak için tıkla."),
                    Click::Run(Action::StopAt80),
                ),
                Some(Err(e)) => balloon(
                    tr!("Couldn't change the charge limit", "Şarj sınırı değiştirilemedi"),
                    &e.unwrap_or_default(),
                    Click::OpenPopup,
                ),
            }
            refresh();
        }
    }
}

// ---------------------------------------------------------------- drawing

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

#[derive(Clone, Copy)]
struct Palette {
    bg: COLORREF,
    text: COLORREF,
    muted: COLORREF,
    faint: COLORREF,
    line: COLORREF,
    accent: COLORREF,
    warn: COLORREF,
    bad: COLORREF,
    good: COLORREF,
}

fn palette(light: bool) -> Palette {
    if light {
        Palette {
            bg: rgb(0xf9, 0xf9, 0xf9),
            text: rgb(0x1b, 0x1b, 0x1b),
            muted: rgb(0x5f, 0x5f, 0x5f),
            faint: rgb(0x8a, 0x8a, 0x8a),
            line: rgb(0xe5, 0xe5, 0xe5),
            accent: rgb(0x00, 0x5f, 0xb8),
            warn: rgb(0xc2, 0x7c, 0x0e),
            bad: rgb(0xc4, 0x2b, 0x1c),
            good: rgb(0x0f, 0x7b, 0x0f),
        }
    } else {
        Palette {
            bg: rgb(0x2b, 0x2b, 0x2b),
            text: rgb(0xff, 0xff, 0xff),
            muted: rgb(0xc5, 0xc5, 0xc5),
            faint: rgb(0x9a, 0x9a, 0x9a),
            line: rgb(0x3d, 0x3d, 0x3d),
            accent: rgb(0x60, 0xcd, 0xff),
            warn: rgb(0xf0, 0xa8, 0x30),
            bad: rgb(0xff, 0x99, 0xa4),
            good: rgb(0x6c, 0xcb, 0x5f),
        }
    }
}

#[derive(Clone, Copy)]
enum Font {
    Title,
    Head,
    Big,
    Body,
    BodyBold,
    Small,
    Dot,
}

const FONTS: [(Font, f32, i32); 7] = [
    (Font::Title, 14.0, 600),
    (Font::Head, 12.0, 600),
    (Font::Big, 24.0, 600),
    (Font::Body, 13.0, 400),
    (Font::BodyBold, 13.0, 600),
    (Font::Small, 12.5, 400),
    (Font::Dot, 9.0, 400),
];

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Right,
}

struct Canvas {
    hdc: HDC,
    scale: f32,
    width: i32,
    pal: Palette,
    fonts: Vec<HFONT>,
    draw: bool,
    links: Vec<(RECT, Action)>,
}

impl Canvas {
    fn new(hdc: HDC, scale: f32, width: i32, light: bool, draw: bool) -> Canvas {
        let face = wide("Segoe UI");
        let fonts = FONTS
            .iter()
            .map(|(_, size, weight)| unsafe {
                CreateFontW(-((size * scale).round() as i32), 0, 0, 0, *weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr())
            })
            .collect();
        unsafe { SetBkMode(hdc, TRANSPARENT as _) };
        Canvas { hdc, scale, width, pal: palette(light), fonts, draw, links: Vec::new() }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn text(&mut self, x: i32, y: i32, w: i32, s: &str, font: Font, color: COLORREF, align: Align, wrap: bool) -> RECT {
        let ws: Vec<u16> = s.encode_utf16().collect();
        let flags = DT_NOPREFIX | if wrap { DT_WORDBREAK } else { DT_SINGLELINE };
        let mut r = RECT { left: x, top: y, right: x + w, bottom: y };
        unsafe {
            SelectObject(self.hdc, self.fonts[font as usize]);
            DrawTextW(self.hdc, ws.as_ptr(), ws.len() as i32, &mut r, flags | DT_CALCRECT);
        }
        let tw = (r.right - r.left).min(w);
        let h = r.bottom - r.top;
        let mut out = match align {
            Align::Left => RECT { left: x, top: y, right: x + tw, bottom: y + h },
            Align::Right => RECT { left: x + w - tw, top: y, right: x + w, bottom: y + h },
        };
        if self.draw {
            let align_flag = if align == Align::Right { DT_RIGHT } else { DT_LEFT };
            unsafe {
                SetTextColor(self.hdc, color);
                DrawTextW(self.hdc, ws.as_ptr(), ws.len() as i32, &mut out, flags | align_flag | DT_END_ELLIPSIS);
            }
        }
        out
    }

    fn line(&mut self, x1: i32, x2: i32, y: i32) {
        if self.draw {
            let r = RECT { left: x1, top: y, right: x2, bottom: y + self.px(1.0).max(1) };
            unsafe {
                let b = CreateSolidBrush(self.pal.line);
                FillRect(self.hdc, &r, b);
                DeleteObject(b);
            }
        }
    }

    fn link(&mut self, r: RECT, action: Action) {
        let p = self.px(4.0);
        self.links.push((RECT { left: r.left - p, top: r.top - p, right: r.right + p, bottom: r.bottom + p }, action));
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        for f in &self.fonts {
            unsafe { DeleteObject(*f) };
        }
    }
}

/// A small coloured dot whose centre sits on `y_mid`.
fn dot(c: &mut Canvas, x: i32, y_mid: i32, color: COLORREF) {
    let ws: Vec<u16> = "●".encode_utf16().collect();
    let mut r = RECT { left: 0, top: 0, right: 100, bottom: 0 };
    unsafe {
        SelectObject(c.hdc, c.fonts[Font::Dot as usize]);
        DrawTextW(c.hdc, ws.as_ptr(), 1, &mut r, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let mut at = RECT { left: x, top: y_mid - h / 2, right: x + w, bottom: y_mid - h / 2 + h };
    if c.draw {
        unsafe {
            SetTextColor(c.hdc, color);
            DrawTextW(c.hdc, ws.as_ptr(), 1, &mut at, DT_SINGLELINE | DT_NOPREFIX);
        }
    }
}

/// A thin, smooth line through `points`, scaled to fit the box.
fn chart(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, points: &[(i64, f64)]) {
    if !c.draw || points.len() < 2 {
        return;
    }
    // Placed by date: Windows records weekly, sometimes daily.
    let lo = points.iter().map(|p| p.1).fold(f64::MAX, f64::min) - 1.0;
    let hi = points.iter().map(|p| p.1).fold(f64::MIN, f64::max) + 1.0;
    let (t0, t1) = (points[0].0, points[points.len() - 1].0);
    let span = (t1 - t0).max(1) as f32;
    let stroke = 1.6 * c.scale;
    let inset = stroke;
    let pts: Vec<PointF> = points
        .iter()
        .map(|&(t, v)| PointF {
            X: x as f32 + inset + (w as f32 - 2.0 * inset) * (t - t0) as f32 / span,
            Y: y as f32 + inset + (h as f32 - 2.0 * inset) * ((hi - v) / (hi - lo)) as f32,
        })
        .collect();
    let col = c.pal.accent;
    let argb = 0xFF00_0000 | ((col & 0xFF) << 16) | (col & 0xFF00) | ((col >> 16) & 0xFF);
    unsafe {
        gdiplus_start();
        let mut g = std::ptr::null_mut();
        if GdipCreateFromHDC(c.hdc, &mut g) != 0 {
            return;
        }
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let mut pen = std::ptr::null_mut();
        GdipCreatePen1(argb, stroke, UnitPixel, &mut pen);
        GdipSetPenLineJoin(pen, LineJoinRound);
        GdipSetPenStartCap(pen, LineCapRound);
        GdipSetPenEndCap(pen, LineCapRound);
        GdipDrawLines(g, pen, pts.as_ptr(), pts.len() as i32);
        GdipDeletePen(pen);
        GdipDeleteGraphics(g);
    }
}

fn gdiplus_start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        GdiplusStartup(&mut token, &input, std::ptr::null_mut());
    });
}

fn mid(r: &RECT) -> i32 {
    (r.top + r.bottom) / 2
}

fn fill(c: &Canvas, top: i32, bottom: i32) {
    if c.draw {
        unsafe {
            let b = CreateSolidBrush(c.pal.bg);
            FillRect(c.hdc, &RECT { left: 0, top, right: c.width, bottom }, b);
            DeleteObject(b);
        }
    }
}

/// The page's fixed top: title, Back, subtitle and a rule. Returns its height.
fn page_header(c: &mut Canvas, p: &Page) -> i32 {
    let pal = c.pal;
    let pad = c.px(18.0);
    let inner = c.width - 2 * pad;
    let mut y = c.px(14.0);
    let back = c.text(pad, y + c.px(2.0), inner, &format!("‹ {}", Action::Back.label()), Font::Small, pal.accent, Align::Right, false);
    c.link(back, Action::Back);
    let r = c.text(pad, y, inner - (back.right - back.left) - c.px(12.0), &p.title, Font::Title, pal.text, Align::Left, false);
    y = r.bottom + c.px(2.0);
    y = c.text(pad, y, inner, &p.subtitle, Font::Small, pal.muted, Align::Left, true).bottom + c.px(12.0);
    c.line(0, c.width, y);
    y + c.px(1.0).max(1)
}

/// Draw (or only measure) a page, scrolled by `scroll`. Returns the height
/// of the whole page, unscrolled.
fn layout_page(c: &mut Canvas, p: &Page, scroll: i32) -> i32 {
    let pal = c.pal;
    let pad = c.px(18.0);
    let w = c.width;
    let inner = w - 2 * pad;
    let tx = pad + c.px(14.0);
    let tw = inner - c.px(14.0);

    // Measure the header without drawing it: the content goes under it.
    let (draw, links) = (c.draw, c.links.len());
    c.draw = false;
    let head = page_header(c, p);
    c.draw = draw;
    c.links.truncate(links);

    let mut y = head - scroll;
    for (i, s) in p.sections.iter().enumerate() {
        if i > 0 {
            c.line(0, w, y);
        }
        y += c.px(12.0);
        y = c.text(pad, y, inner, &s.head, Font::Head, pal.muted, Align::Left, false).bottom + c.px(6.0);
        if s.rows.is_empty() {
            if let Some(e) = &s.empty {
                y = c.text(tx, y, tw, e, Font::Small, pal.muted, Align::Left, true).bottom + c.px(7.0);
            }
        }
        for row in &s.rows {
            let vw = if row.value.is_empty() {
                0
            } else {
                let r = c.text(pad, y, inner, &row.value, Font::Body, pal.text, Align::Right, false);
                r.right - r.left + c.px(12.0)
            };
            let lr = c.text(tx, y, tw - vw, &row.label, Font::Body, pal.text, Align::Left, false);
            if let Some(level) = row.flag {
                dot(c, pad, mid(&lr), if level == Level::Bad { pal.bad } else { pal.warn });
            }
            y = lr.bottom;
            if let Some(sub) = &row.sub {
                y = c.text(tx, y + c.px(1.0), tw, sub, Font::Small, pal.muted, Align::Left, true).bottom;
            }
            y += c.px(8.0);
        }
        y += c.px(4.0);
    }
    if let Some(n) = &p.note {
        c.line(0, w, y);
        y += c.px(12.0);
        y = c.text(pad, y, inner, n, Font::Small, pal.muted, Align::Left, true).bottom + c.px(12.0);
    }
    if p.file.is_some() {
        c.line(0, w, y);
        y += c.px(11.0);
        let l = c.text(pad, y, inner, Action::OpenText.label(), Font::Small, pal.accent, Align::Left, false);
        c.link(l, Action::OpenText);
        y = l.bottom + c.px(12.0);
    }

    // Links scrolled under the header must not catch clicks.
    c.links.retain(|(r, _)| r.top >= head);
    fill(c, 0, head);
    page_header(c, p);
    y + scroll
}

/// Draw (or only measure) the window: the page if one is open, else the main
/// view. Returns its full height.
fn layout(c: &mut Canvas, v: Option<&View>, page: Option<&Page>, scroll: i32) -> i32 {
    match page {
        Some(p) => layout_page(c, p, scroll),
        None => layout_main(c, v),
    }
}

fn layout_main(c: &mut Canvas, v: Option<&View>) -> i32 {
    let pal = c.pal;
    let pad = c.px(18.0);
    let w = c.width;
    let inner = w - 2 * pad;
    let mut y = c.px(14.0);

    let r = c.text(pad, y, inner, "Wakewatch", Font::Title, pal.text, Align::Left, false);
    let days = view::WINDOW_DAYS;
    c.text(pad, y + c.px(2.0), inner, &trf!("last {days} days", "son {days} gün"), Font::Small, pal.faint, Align::Right, false);
    y = r.bottom + c.px(4.0);

    let (status, color) = match v {
        None => (tr!("Reading Windows sleep records…", "Windows uyku kayıtları okunuyor…").to_owned(), pal.faint),
        Some(v) if v.issues.is_empty() => (v.status(), pal.good),
        Some(v) if v.issues.iter().any(|i| i.level == Level::Bad) => (v.status(), pal.bad),
        Some(v) => (v.status(), pal.warn),
    };
    let r = c.text(pad + c.px(14.0), y, inner, &status, Font::Body, pal.muted, Align::Left, false);
    dot(c, pad, mid(&r), color);
    y = r.bottom + c.px(12.0);
    let Some(v) = v else { return y };

    // Last sleep
    c.line(0, w, y);
    y += c.px(12.0);
    y = c.text(pad, y, inner, tr!("Last sleep", "Son uyku"), Font::Head, pal.muted, Align::Left, false).bottom + c.px(2.0);
    match &v.last {
        None => {
            y = c.text(pad, y, inner, view::no_sleep_yet(), Font::Body, pal.muted, Align::Left, true).bottom;
        }
        Some(l) => {
            y = c.text(pad, y, inner, &l.duration, Font::Big, pal.text, Align::Left, false).bottom;
            y = c.text(pad, y, inner, &l.when, Font::Small, pal.muted, Align::Left, true).bottom + c.px(8.0);
            for (k, val) in [(tr!("Battery", "Pil"), &l.battery), (tr!("Woke by", "Uyandıran"), &l.woke)] {
                let r = c.text(pad, y, inner, k, Font::Body, pal.muted, Align::Left, false);
                c.text(pad, y, inner, val, Font::Body, pal.text, Align::Right, false);
                y = r.bottom + c.px(4.0);
            }
        }
    }
    y += c.px(8.0);

    // Needs attention
    if !v.issues.is_empty() {
        c.line(0, w, y);
        y += c.px(12.0);
        y = c.text(pad, y, inner, tr!("Needs attention", "Bakılması gereken"), Font::Head, pal.muted, Align::Left, false).bottom;
        let tx = pad + c.px(14.0);
        for (i, issue) in v.issues.iter().enumerate() {
            if i > 0 {
                c.line(tx, w - pad, y);
            }
            y += c.px(9.0);
            let lr = c.text(pad, y, inner, issue.action.label(), Font::Small, pal.accent, Align::Right, false);
            c.link(lr, issue.action);
            let tw = inner - c.px(14.0) - (lr.right - lr.left) - c.px(14.0);
            let t = c.text(tx, y, tw, &issue.title, Font::BodyBold, pal.text, Align::Left, false);
            let color = if issue.level == Level::Bad { pal.bad } else { pal.warn };
            dot(c, pad, mid(&t), color);
            y = c.text(tx, t.bottom + c.px(1.0), tw, &issue.body, Font::Small, pal.muted, Align::Left, true).bottom
                + c.px(9.0);
        }
        y += c.px(3.0);
    }

    // Recent sleeps
    if !v.rows.is_empty() {
        c.line(0, w, y);
        y += c.px(12.0);
        y = c.text(pad, y, inner, tr!("Recent sleeps", "Son uykular"), Font::Head, pal.muted, Align::Left, false).bottom + c.px(4.0);
        for row in &v.rows {
            let r = c.text(pad + c.px(14.0), y, c.px(80.0), &row.day, Font::Small, pal.text, Align::Left, false);
            if row.flagged {
                dot(c, pad, mid(&r), pal.warn);
            }
            c.text(pad + c.px(94.0), y, c.px(96.0), &row.span, Font::Small, pal.muted, Align::Left, false);
            c.text(pad, y, inner - c.px(76.0), &row.duration, Font::Small, pal.muted, Align::Right, false);
            c.text(pad, y, inner, &row.battery, Font::Small, pal.muted, Align::Right, false);
            y = r.bottom + c.px(5.0);
        }
        y += c.px(7.0);
    }

    // Battery
    if let Some(b) = &v.battery {
        c.line(0, w, y);
        y += c.px(12.0);
        y = c.text(pad, y, inner, tr!("Battery", "Pil"), Font::Head, pal.muted, Align::Left, false).bottom + c.px(2.0);
        let health = trf!("{:.0}% of its original capacity", "Kapasitesi yeninin %{:.0} kadarı", b.health);
        let r = c.text(pad, y, inner, &health, Font::Body, pal.text, Align::Left, false);
        if let Some(ch) = &b.change {
            c.text(pad, y + c.px(1.0), inner, ch, Font::Small, pal.muted, Align::Right, false);
        }
        y = r.bottom + c.px(8.0);
        if b.points.len() >= 3 {
            let ch = c.px(34.0);
            chart(c, pad, y, inner, ch, &b.points);
            y += ch + c.px(3.0);
            let r = c.text(pad, y, inner, &b.from, Font::Small, pal.faint, Align::Left, false);
            c.text(pad, y, inner, tr!("now", "şimdi"), Font::Small, pal.faint, Align::Right, false);
            y = r.bottom + c.px(4.0);
        }
        if let Some(rt) = &b.runtime {
            y = c.text(pad, y, inner, rt, Font::Small, pal.muted, Align::Left, true).bottom;
        }
        if let Some(o) = &b.outlook {
            y = c.text(pad, y, inner, o, Font::Small, pal.muted, Align::Left, true).bottom;
        }
        if let Some(apps) = &b.apps {
            y = c.text(pad, y, inner, apps, Font::Small, pal.muted, Align::Left, true).bottom;
        }
        if let Some(n) = &b.charge {
            y += c.px(8.0);
            y = c.text(pad, y, inner, &n.text, Font::Small, pal.text, Align::Left, true).bottom;
            if let Some(a) = n.action {
                y += c.px(2.0);
                let l = c.text(pad, y, inner, a.label(), Font::Small, pal.accent, Align::Left, false);
                c.link(l, a);
                y = l.bottom;
            }
        }
        y += c.px(12.0);
    }

    // Footer
    c.line(0, w, y);
    y += c.px(11.0);
    let a = c.text(pad, y, inner, Action::BatteryApps.label(), Font::Small, pal.accent, Align::Left, false);
    c.link(a, Action::BatteryApps);
    let l = c.text(pad, y, inner, Action::WhyAwake.label(), Font::Small, pal.accent, Align::Right, false);
    c.link(l, Action::WhyAwake);
    l.bottom.max(a.bottom) + c.px(12.0)
}

fn measure(scale: f32, light: bool, v: Option<&View>, page: Option<&Page>) -> (i32, i32) {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let width = (WIDTH * scale).round() as i32;
        let h = {
            let mut c = Canvas::new(dc, scale, width, light, false);
            layout(&mut c, v, page, 0)
        };
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        (width, h)
    }
}

/// Paint into `hdc` through an off-screen bitmap (no flicker).
#[allow(clippy::too_many_arguments)]
fn paint_into(
    hdc: HDC,
    width: i32,
    height: i32,
    scale: f32,
    light: bool,
    v: Option<&View>,
    page: Option<&Page>,
    scroll: i32,
) -> Vec<(RECT, Action)> {
    unsafe {
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, width, height);
        let old = SelectObject(mem, bmp);
        let pal = palette(light);
        let brush = CreateSolidBrush(pal.bg);
        FillRect(mem, &RECT { left: 0, top: 0, right: width, bottom: height }, brush);
        DeleteObject(brush);
        let links = {
            let mut c = Canvas::new(mem, scale, width, light, true);
            layout(&mut c, v, page, scroll);
            std::mem::take(&mut c.links)
        };
        BitBlt(hdc, 0, 0, width, height, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        links
    }
}

/// Render the window to a .bmp file without showing anything (for checking
/// the look, and for screenshots in the README).
pub fn render_to_file(v: Option<&View>, page: Option<&Page>, light: bool, scale: f32, path: &std::path::Path) -> std::io::Result<()> {
    let (width, height) = measure(scale, light, v, page);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, width, height);
        let old = SelectObject(dc, bmp);
        paint_into(dc, width, height, scale, light, v, page, 0);
        SelectObject(dc, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        GetDIBits(dc, bmp, 0, height as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(bmp);
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    let mut f = Vec::with_capacity(54 + pixels.len());
    let size = 54 + pixels.len() as u32;
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    f.extend_from_slice(&54u32.to_le_bytes());
    f.extend_from_slice(&40u32.to_le_bytes());
    f.extend_from_slice(&width.to_le_bytes());
    f.extend_from_slice(&(-height).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&32u16.to_le_bytes());
    f.extend_from_slice(&[0; 24]);
    f.extend_from_slice(&pixels);
    std::fs::write(path, f)
}

// ---------------------------------------------------------------- popup window

fn show_popup(activate: bool) {
    let Some((popup, view, page)) = with(|t| (t.popup, t.view.clone(), t.page.clone())) else { return };
    let light = winutil::light_theme();
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx as f32 / 96.0;
        let (w, full_h) = measure(scale, light, view.as_ref(), page.as_ref());
        let gap = (12.0 * scale).round() as i32;
        let (work, full) = (mi.rcWork, mi.rcMonitor);
        // Taller than the screen: show what fits and scroll the rest.
        let h = full_h.min(work.bottom - work.top - 2 * gap);
        // Sit in the corner next to the taskbar, wherever the taskbar is.
        let x = if work.left > full.left { work.left + gap } else { work.right - w - gap };
        let y = if work.top > full.top { work.top + gap } else { work.bottom - h - gap };
        with(|t| {
            t.light = light;
            t.scale = scale;
            t.max_scroll = full_h - h;
            t.scroll = t.scroll.clamp(0, t.max_scroll);
        });
        let dark: u32 = if light { 0 } else { 1 };
        DwmSetWindowAttribute(popup, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const u32).cast(), 4);
        SetWindowPos(popup, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        InvalidateRect(popup, std::ptr::null(), 0);
        if activate {
            ShowWindow(popup, SW_SHOW);
            SetForegroundWindow(popup);
        }
    }
    if activate {
        // Opening the window counts as having seen the problems.
        let (_, notified) = load_marks();
        save_marks(time::unix_now(), notified);
        update_icon(false);
    }
}

fn hide_popup() {
    let Some(popup) = with(|t| {
        t.hidden_at = unsafe { GetTickCount64() };
        t.focused = false;
        t.page = None;
        t.scroll = 0;
        t.popup
    }) else {
        return;
    };
    unsafe { ShowWindow(popup, SW_HIDE) };
}

fn toggle_popup() {
    let Some((popup, hidden_at)) = with(|t| (t.popup, t.hidden_at)) else { return };
    let visible = unsafe { IsWindowVisible(popup) != 0 };
    if visible {
        hide_popup();
    } else if unsafe { GetTickCount64() } - hidden_at > 300 {
        // The same click that closed it (by taking focus away) must not reopen it.
        show_popup(true);
    }
}

fn link_at(hwnd: HWND) -> Option<Action> {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        ScreenToClient(hwnd, &mut pt);
    }
    with(|t| {
        t.links
            .iter()
            .find(|(r, _)| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom)
            .map(|(_, a)| *a)
    })
    .flatten()
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                if let Some((view, page, scroll, light, scale)) =
                    with(|t| (t.view.clone(), t.page.clone(), t.scroll, t.light, t.scale))
                {
                    let links = paint_into(hdc, rc.right, rc.bottom, scale, light, view.as_ref(), page.as_ref(), scroll);
                    with(|t| t.links = links);
                }
                EndPaint(hwnd, &ps);
                return 0;
            }
            WM_ACTIVATE => {
                if wparam & 0xFFFF != 0 {
                    with(|t| t.focused = true);
                } else if with(|t| t.focused).unwrap_or(false) {
                    hide_popup();
                }
            }
            WM_KEYDOWN if wparam == 0x1B => {
                // Esc on a page goes back; on the main view it closes.
                if with(|t| t.page.is_some()).unwrap_or(false) {
                    run_action(Action::Back);
                } else {
                    hide_popup();
                }
                return 0;
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
                let moved = with(|t| {
                    let step = (48.0 * t.scale).round() as i32;
                    let next = (t.scroll - delta * step / 120).clamp(0, t.max_scroll);
                    let moved = next != t.scroll;
                    t.scroll = next;
                    moved
                });
                if moved == Some(true) {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return 0;
            }
            WM_SETCURSOR => {
                if link_at(hwnd).is_some() {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    return 1;
                }
            }
            WM_LBUTTONUP => {
                if let Some(action) = link_at(hwnd) {
                    if !keeps_window(action) {
                        hide_popup();
                    }
                    run_action(action);
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn create_popup() -> HWND {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = wide(POPUP_CLASS);
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_DROPSHADOW;
        wc.lpfnWndProc = Some(popup_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);
        let title = wide("Wakewatch");
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        let round: u32 = 2; // DWMWCP_ROUND: Windows 11 corners
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&round as *const u32).cast(), 4);
        hwnd
    }
}

// ---------------------------------------------------------------- tray menu

fn show_menu(owner: HWND, x: i32, y: i32) {
    const OPEN: usize = 1;
    const HISTORY: usize = 2;
    const FOLDER: usize = 3;
    const QUIT: usize = 4;
    const LID_GUARD: usize = 5;
    const CHARGE: usize = 6;
    const HELPER: usize = 7;
    const LANG_AUTO: usize = 8;
    const LANG_EN: usize = 9;
    const LANG_TR: usize = 10;
    use crate::lang::Choice;
    let helper_on = crate::helper::installed();
    let charge = crate::charge::state();
    let cmd = unsafe {
        let m = CreatePopupMenu();
        for (id, text) in [
            (OPEN, tr!("Open Wakewatch", "Wakewatch'ı aç")),
            (HISTORY, tr!("Full sleep history", "Tüm uyku geçmişi")),
            (FOLDER, tr!("Open data folder", "Veri klasörünü aç")),
        ] {
            let t = wide(text);
            AppendMenuW(m, MF_STRING, id, t.as_ptr());
        }
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        let t = wide(tr!("Hibernate if awake with the lid closed", "Kapak kapalıyken uyanıksa hazırda beklet"));
        let check = if crate::lidguard::enabled() { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(m, MF_STRING | check, LID_GUARD, t.as_ptr());
        if charge != crate::charge::State::Unsupported {
            let t = wide(tr!("Stop charging at 80%", "Şarjı %80'de durdur"));
            let check = if matches!(charge, crate::charge::State::Limited(_)) { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(m, MF_STRING | check, CHARGE, t.as_ptr());
        }
        let t = wide(tr!("Don't ask for admin every time", "Her seferinde yönetici izni sorma"));
        AppendMenuW(m, MF_STRING | if helper_on { MF_CHECKED } else { MF_UNCHECKED }, HELPER, t.as_ptr());
        let sub = CreatePopupMenu();
        let now = crate::lang::choice();
        for (id, c, text) in [
            (LANG_AUTO, Choice::Auto, tr!("Same as Windows", "Windows ile aynı")),
            (LANG_EN, Choice::English, "English"),
            (LANG_TR, Choice::Turkish, "Türkçe"),
        ] {
            let t = wide(text);
            AppendMenuW(sub, MF_STRING | if now == c { MF_CHECKED } else { MF_UNCHECKED }, id, t.as_ptr());
        }
        let t = wide(tr!("Language", "Dil"));
        AppendMenuW(m, MF_POPUP, sub as usize, t.as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
        let t = wide(tr!("Quit Wakewatch", "Wakewatch'tan çık"));
        AppendMenuW(m, MF_STRING, QUIT, t.as_ptr());
        SetForegroundWindow(owner);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, x, y, 0, owner, std::ptr::null());
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(m);
        cmd as usize
    };
    match cmd {
        OPEN => show_popup(true),
        HISTORY => open_details(),
        FOLDER => winutil::open(&paths::data_dir().display().to_string()),
        LID_GUARD => crate::lidguard::set_enabled(!crate::lidguard::enabled()),
        CHARGE => run_action(if matches!(charge, crate::charge::State::Limited(_)) {
            Action::ChargeFull
        } else {
            Action::StopAt80
        }),
        HELPER => match crate::helper::set_up(owner, !helper_on) {
            Some(true) if !helper_on => balloon(
                tr!("No more admin prompts", "Artık yönetici izni sorulmayacak"),
                tr!(
                    "The charge limit, What used the battery? and Why won't it sleep? now run without asking.",
                    "Şarj sınırı, \"Pili ne tüketti?\" ve \"Neden uyumuyor?\" artık izin sormadan çalışır."
                ),
                Click::OpenPopup,
            ),
            Some(true) => balloon(
                tr!("Helper removed", "Yardımcı kaldırıldı"),
                tr!("Those actions will ask for admin again.", "Bu işler yine yönetici izni isteyecek."),
                Click::OpenPopup,
            ),
            Some(false) => balloon(
                tr!("Couldn't set up the helper", "Yardımcı kurulamadı"),
                tr!("Nothing changed. Details are in the journal.", "Hiçbir şey değişmedi. Ayrıntılar günlükte."),
                Click::OpenPopup,
            ),
            None => {}
        },
        LANG_AUTO | LANG_EN | LANG_TR => {
            crate::lang::set_choice(match cmd {
                LANG_EN => Choice::English,
                LANG_TR => Choice::Turkish,
                _ => Choice::Auto,
            });
            // The history holds words in the old language: read it again.
            refresh();
        }
        QUIT => unsafe {
            PostMessageW(owner, WM_CLOSE, 0, 0);
        },
        _ => {}
    }
}

// ---------------------------------------------------------------- wiring

/// Create the tray icon and start reading the history. Call once, after the
/// recorder's window exists.
pub fn init(owner: HWND) {
    let popup = create_popup();
    let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    TRAY.with(|t| {
        *t.borrow_mut() = Some(Tray {
            owner,
            popup,
            icon: std::ptr::null_mut(),
            has_icon: false,
            taskbar_created,
            loading: false,
            history: None,
            view: None,
            light: winutil::light_theme(),
            scale: 1.0,
            links: Vec::new(),
            hidden_at: 0,
            focused: false,
            balloon_click: None,
            pending_balloon: None,
            page: None,
            scroll: 0,
            max_scroll: 0,
            waiting: None,
        })
    });
    update_icon(true);
    unsafe { SetTimer(owner, TIMER_REFRESH, REFRESH_MS, None) };
    refresh();
}

/// Remove the tray icon (on exit).
pub fn shutdown() {
    if let Some(owner) = with(|t| t.owner) {
        let d = base_data(owner);
        unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
    }
}

/// After a wake, Windows writes its records a few seconds late: wait, then read.
pub fn after_wake(owner: HWND) {
    unsafe { SetTimer(owner, TIMER_AFTER_WAKE, 20_000, None) };
}

/// Messages for the tray, from the recorder's window procedure. `Some` when
/// handled here.
pub fn handle(owner: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let taskbar_created = with(|t| t.taskbar_created).unwrap_or(0);
    match msg {
        WM_TRAY => {
            let event = (lparam & 0xFFFF) as u32;
            let x = (wparam & 0xFFFF) as i16 as i32;
            let y = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            match event {
                NIN_SELECT | NIN_KEYSELECT => toggle_popup(),
                WM_CONTEXTMENU => show_menu(owner, x, y),
                NIN_BALLOONUSERCLICK => match with(|t| t.balloon_click.take()).flatten() {
                    Some(Click::OpenFile(p)) => winutil::open(&p.display().to_string()),
                    Some(Click::Run(a)) => run_action(a),
                    Some(Click::OpenPopup) | None => show_popup(true),
                },
                _ => {}
            }
            Some(0)
        }
        WM_DATA => {
            on_data();
            Some(0)
        }
        WM_JOB => {
            on_job();
            Some(0)
        }
        WM_NOTIFY_TEST => {
            notify("Wakewatch", tr!("Notifications look like this.", "Bildirimler böyle görünür."));
            Some(0)
        }
        WM_TIMER if wparam == TIMER_REFRESH => {
            refresh();
            Some(0)
        }
        WM_TIMER if wparam == TIMER_AFTER_WAKE => {
            unsafe { KillTimer(owner, TIMER_AFTER_WAKE) };
            refresh();
            Some(0)
        }
        WM_TIMER if wparam == TIMER_RETRY_ICON => {
            unsafe { KillTimer(owner, TIMER_RETRY_ICON) };
            update_icon(true);
            Some(0)
        }
        WM_SETTINGCHANGE => {
            // Light/dark theme switched: redraw the icon and the window.
            update_icon(false);
            None
        }
        m if m != 0 && m == taskbar_created => {
            // Explorer restarted and forgot our icon.
            update_icon(true);
            Some(0)
        }
        _ => None,
    }
}
