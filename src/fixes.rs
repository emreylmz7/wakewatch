//! "Why won't it sleep?" and the one-click fixes. Reading what keeps the PC
//! awake and changing what may wake it both need admin rights, so each of
//! these asks Windows for permission (the UAC prompt) and nothing more.

use crate::tr;
use crate::history::History;
use crate::view::{Level, Page, PageRow, Section};
use crate::{paths, winutil};
use std::fmt::Write;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::HWND;

/// Devices Windows lets wake the PC (works without admin).
pub fn wake_armed() -> Vec<String> {
    winutil::run("powercfg", &["/devicequery", "wake_armed"])
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("NONE"))
        .map(str::to_owned)
        .collect()
}

/// A mouse or keyboard, in English or the local Windows language.
pub fn is_input_device(name: &str) -> bool {
    let n = name.to_lowercase();
    ["mouse", "keyboard", "hid", "fare", "klavye", "maus", "tastatur", "souris", "clavier", "teclado", "ratón"]
        .iter()
        .any(|w| n.contains(w))
}

pub fn input_devices_armed() -> Vec<String> {
    wake_armed().into_iter().filter(|d| is_input_device(d)).collect()
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', ""))
}

/// Stop mice and keyboards from waking the PC. Returns the devices changed,
/// or `None` when the user said no at the UAC prompt.
pub fn turn_off_input_wake(owner: HWND) -> Option<Vec<String>> {
    let devices = input_devices_armed();
    if devices.is_empty() {
        return Some(devices);
    }
    let cmd = devices
        .iter()
        .map(|d| format!("powercfg /devicedisablewake {}", quote(d)))
        .collect::<Vec<_>>()
        .join(" & ");
    winutil::run_elevated(owner, "cmd.exe", &format!("/c {cmd}"))?;
    let still = input_devices_armed();
    Some(devices.into_iter().filter(|d| !still.contains(d)).collect())
}

/// What keeps the PC awake right now, through the helper only: `None` when
/// the helper is not set up (never a prompt; nobody asked just now).
pub fn holders_quietly() -> Option<Vec<(String, String, String)>> {
    if crate::helper::run("awake") != Some(0) {
        return None;
    }
    let raw = std::fs::read(crate::helper::out_dir().join("requests.txt")).map(|b| winutil::decode_console(&b)).ok()?;
    Some(parse_requests(&raw))
}

/// `Chrome (Video Wake Lock), Realtek High Definition Audio` for a notification.
pub fn holders_text(h: &[(String, String, String)]) -> String {
    let mut out: Vec<String> = Vec::new();
    for (_, who, why) in h {
        let name = who.strip_suffix(".exe").or_else(|| who.strip_suffix(".EXE")).unwrap_or(who);
        let name = capital(name);
        let item = if !why.is_empty() && why.chars().count() <= 28 { format!("{name} ({why})") } else { name };
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out.join(", ")
}

/// powercfg prints "[DRIVER] name" / "[PROCESS] path" followed by a reason line.
fn parse_requests(raw: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut lines = raw.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.ends_with(':') && line.chars().all(|c| c.is_ascii_uppercase() || c == ':') {
            section = line.trim_end_matches(':').to_owned();
        } else if line.starts_with('[') {
            let who = match line.split_once(']') {
                Some((_, rest)) => rest.trim(),
                None => line,
            };
            // Show "chrome.exe", not "\Device\HarddiskVolume3\...\chrome.exe", and
            // "Realtek High Definition Audio", not its "(HDAUDIO\...)" device path.
            let who = match who.split_once(" (") {
                Some((name, path)) if path.contains('\\') => name.trim(),
                _ => who,
            };
            let who = who.rsplit('\\').next().unwrap_or(who).to_owned();
            let why = match lines.peek() {
                Some(next) if !next.is_empty() && !next.starts_with('[') && !next.ends_with(':') => {
                    lines.next().unwrap_or_default().to_owned()
                }
                _ => String::new(),
            };
            out.push((section.clone(), who, why));
        }
    }
    out
}

fn section_meaning(s: &str) -> &'static str {
    match s {
        "DISPLAY" => tr!("keeps the screen on", "ekranı açık tutuyor"),
        "SYSTEM" => tr!("keeps the PC from sleeping", "bilgisayarın uyumasını engelliyor"),
        "AWAYMODE" => tr!("keeps the PC in away mode", "bilgisayarı uzakta modunda tutuyor"),
        "EXECUTION" => tr!("keeps a program running", "bir programı çalışır tutuyor"),
        "PERFBOOST" => tr!("keeps performance up", "performansı yüksek tutuyor"),
        "ACTIVELOCKSCREEN" => tr!("keeps the lock screen on", "kilit ekranını açık tutuyor"),
        _ => tr!("keeps the PC awake", "bilgisayarı uyanık tutuyor"),
    }
}

fn device_note(d: &str) -> &'static str {
    if is_input_device(d) {
        tr!("A bump of the mouse in a bag can wake it.", "Çantada fareye bir çarpma onu uyandırabilir.")
    } else if d.to_lowercase().contains("ethernet") || d.contains("GbE") || d.contains("Wi") {
        tr!(
            "Network traffic can wake it, only with a cable plugged in.",
            "Ağ trafiği uyandırabilir, yalnız kablo takılıyken."
        )
    } else {
        ""
    }
}

/// The same findings as a page in the window.
pub fn awake_page(reqs: &[(String, String, String)], armed: &[String], timers: &[&str], file: Option<PathBuf>) -> Page {
    let now = Section {
        head: tr!("Keeping it awake right now", "Şu an uyanık tutanlar").into(),
        rows: reqs
            .iter()
            .map(|(section, who, why)| PageRow {
                label: who.clone(),
                value: String::new(),
                sub: Some(if why.is_empty() {
                    capital(section_meaning(section))
                } else {
                    format!("{}: {why}", capital(section_meaning(section)))
                }),
                flag: Some(Level::Warn),
                action: None,
            })
            .collect(),
        empty: Some(nothing_awake().into()),
        chart: None,
    };
    let devices = Section {
        head: tr!("May wake it from sleep", "Uykudan uyandırabilir").into(),
        rows: armed
            .iter()
            .map(|d| PageRow {
                label: d.clone(),
                value: String::new(),
                sub: Some(device_note(d)).filter(|n| !n.is_empty()).map(str::to_owned),
                flag: None,
                action: None,
            })
            .collect(),
        empty: Some(tr!("No devices.", "Aygıt yok.").into()),
        chart: None,
    };
    let timer_rows = Section {
        head: tr!("Wake timers", "Uyandırma zamanlayıcıları").into(),
        // One line means "no wake timers" in the local language.
        rows: if timers.len() <= 1 {
            Vec::new()
        } else {
            timers.iter().map(|l| PageRow { label: (*l).to_owned(), ..Default::default() }).collect()
        },
        empty: Some(
            tr!("No program asked Windows to wake the PC later.", "Hiçbir program bilgisayarı sonra uyandırmak istememiş.")
                .into(),
        ),
        chart: None,
    };
    Page {
        title: crate::view::Action::WhyAwake.page_title().into(),
        subtitle: tr!("What Windows says right now", "Windows'un şu an söyledikleri").into(),
        sections: vec![now, devices, timer_rows],
        note: (!reqs.is_empty()).then(|| common_causes().replace('\n', " ")),
        file,
    }
}

fn nothing_awake() -> &'static str {
    tr!("Nothing. Windows is free to sleep.", "Hiçbir şey. Windows uyuyabilir.")
}

fn none() -> &'static str {
    tr!("None.", "Yok.")
}

fn common_causes() -> &'static str {
    tr!(
        "Common causes: a video or music tab, a call app, a game,\nor a file being shared. Closing it lets the PC sleep again.",
        "Sık nedenler: video ya da müzik sekmesi, görüşme uygulaması, oyun\nya da paylaşılan bir dosya. Kapatınca bilgisayar yeniden uyuyabilir."
    )
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Ask Windows what keeps the PC awake and what may wake it: a page for the
/// window and the same as a text file. `None` when the user said no at the
/// UAC prompt.
pub fn why_awake(owner: HWND, history: Option<&History>) -> Option<(PathBuf, Page)> {
    let dir = paths::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let requests = dir.join("powercfg-requests.txt");
    let timers = dir.join("powercfg-waketimers.txt");
    let cmd = format!(
        "/c powercfg /requests > {} 2>&1 & powercfg /waketimers > {} 2>&1",
        quote(&requests.display().to_string()),
        quote(&timers.display().to_string())
    );
    let read = |p: &PathBuf| std::fs::read(p).map(|b| winutil::decode_console(&b)).unwrap_or_default();
    let (req_raw, timer_raw) = if crate::helper::run("awake") == Some(0) {
        let from = crate::helper::out_dir();
        (read(&from.join("requests.txt")), read(&from.join("waketimers.txt")))
    } else {
        winutil::run_elevated(owner, "cmd.exe", &cmd)?;
        (read(&requests), read(&timers))
    };
    let _ = std::fs::remove_file(&requests);
    let _ = std::fs::remove_file(&timers);

    let mut o = String::new();
    let _ = writeln!(o, "{}", tr!("WHY WON'T IT SLEEP?\n===================\n", "NEDEN UYUMUYOR?\n===============\n"));
    let _ = writeln!(
        o,
        "{}",
        tr!(
            "1. Right now, these keep the PC awake\n   (the screen or the PC cannot sleep while they are here)\n",
            "1. Şu an bunlar bilgisayarı uyanık tutuyor\n   (bunlar varken ekran ya da bilgisayar uyuyamaz)\n"
        )
    );
    let reqs = parse_requests(&req_raw);
    if reqs.is_empty() {
        let _ = writeln!(o, "   {}\n", nothing_awake());
    } else {
        for (section, who, why) in &reqs {
            let _ = writeln!(o, "   - {who}: {}", section_meaning(section));
            if !why.is_empty() {
                let _ = writeln!(o, "     {why}");
            }
        }
        let _ = writeln!(o, "\n   {}\n", common_causes().replace('\n', "\n   "));
    }

    let _ = writeln!(o, "{}", tr!("2. These devices may wake the PC from sleep\n", "2. Bu aygıtlar bilgisayarı uykudan uyandırabilir\n"));
    let armed = wake_armed();
    if armed.is_empty() {
        let _ = writeln!(o, "   {}\n", none());
    } else {
        for d in &armed {
            let note = device_note(d);
            if note.is_empty() {
                let _ = writeln!(o, "   - {d}");
            } else {
                let _ = writeln!(o, "   - {d}: {note}");
            }
        }
        let _ = writeln!(o);
    }

    let _ = writeln!(
        o,
        "{}",
        tr!(
            "3. Wake timers (programs that asked Windows to wake the PC later)\n",
            "3. Uyandırma zamanlayıcıları (bilgisayarı sonra uyandırmak isteyen programlar)\n"
        )
    );
    let timer_lines: Vec<&str> = timer_raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if timer_lines.len() <= 1 {
        let _ = writeln!(o, "   {}\n", none());
    } else {
        for l in timer_lines {
            let _ = writeln!(o, "   {l}");
        }
        let _ = writeln!(o);
    }

    if let Some(h) = history {
        let _ = writeln!(o, "{}", tr!("4. Recent sleeps\n", "4. Son uykular\n"));
        for line in crate::history::text(h, 14).lines() {
            let _ = writeln!(o, "   {line}");
        }
    }

    let path = dir.join("why-awake.txt");
    std::fs::write(&path, o).ok()?;
    let timer_lines: Vec<&str> = timer_raw.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let page = awake_page(&reqs, &armed, &timer_lines, Some(path.clone()));
    Some((path, page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_requests() {
        let raw = "DISPLAY:\r\n[PROCESS] \\Device\\HarddiskVolume3\\Program Files\\Google\\Chrome\\Application\\chrome.exe\r\nVideo Wake Lock\r\n\r\nSYSTEM:\r\n[DRIVER] Realtek High Definition Audio (HDAUDIO\\FUNC_01)\r\nAn audio stream is currently in use.\r\n\r\nAWAYMODE:\r\nYok.\r\n";
        let r = parse_requests(raw);
        assert_eq!(r.len(), 2);
        assert_eq!(holders_text(&r), "Chrome (Video Wake Lock), Realtek High Definition Audio");
        assert!(crate::ui::should_check_idle(10 * 60 + 120, 600, false));
        assert!(!crate::ui::should_check_idle(10 * 60 + 60, 600, false));
        assert!(!crate::ui::should_check_idle(99_999, 0, false));
        assert!(!crate::ui::should_check_idle(99_999, 600, true));
        assert_eq!(r[0], ("DISPLAY".into(), "chrome.exe".into(), "Video Wake Lock".into()));
        assert_eq!(r[1].0, "SYSTEM");
        assert_eq!(r[1].1, "Realtek High Definition Audio");
        assert_eq!(r[1].2, "An audio stream is currently in use.");
    }

    #[test]
    fn awake_page_reads_plainly() {
        let reqs = parse_requests("DISPLAY:\r\n[PROCESS] C:\\x\\chrome.exe\r\nVideo Wake Lock\r\n");
        let p = awake_page(&reqs, &["HID uyumlu fare (001)".into()], &["Etkin bekleme zamanlayıcısı yok."], None);
        assert_eq!(p.sections[0].rows[0].label, "chrome.exe");
        assert_eq!(p.sections[0].rows[0].sub.as_deref(), Some("Keeps the screen on: Video Wake Lock"));
        assert!(p.sections[1].rows[0].sub.as_deref().unwrap().contains("mouse"));
        assert!(p.sections[2].rows.is_empty());
    }

    #[test]
    fn spots_input_devices() {
        assert!(is_input_device("HID uyumlu fare (001)"));
        assert!(is_input_device("HID Klavye Aygıtı"));
        assert!(!is_input_device("Realtek PCIe GbE Family Controller"));
    }
}
