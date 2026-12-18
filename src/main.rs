//! `wakewatch`: the command you type. The recording happens in `wakewatchd`.

use std::process::ExitCode;
use wakewatch::{install, journal, paths, report};

const HELP: &str = "\
Wakewatch - a flight recorder for Windows laptops

Usage: wakewatch [command]

  status        Is the recorder running? Latest entries and crash report (default)
  install       Copy Wakewatch to your user folder and start it at every sign-in
  uninstall     Stop it and remove the sign-in entry (your journal is kept)
  start         Start the recorder now
  stop          Stop the recorder (writes a clean \"stop\" entry)
  nights [N]    The last N sleeps: how long, why, what woke it, battery (default 14)
  log [N]       Show the last N journal entries (default 20)
  report        Print the latest crash report
  help          This text

Files: %LOCALAPPDATA%\\Wakewatch (journal.log, reports\\)";

fn status() {
    let running = install::is_running();
    println!("Wakewatch {}", wakewatch::VERSION);
    println!("Recorder:  {}", if running { "running" } else { "not running (try: wakewatch start)" });
    println!("Journal:   {}", paths::journal().display());
    let lid = match wakewatch::lidguard::lid_action() {
        wakewatch::lidguard::LidAction::DoNothing => "do nothing",
        wakewatch::lidguard::LidAction::Sleep => "sleep",
        wakewatch::lidguard::LidAction::Hibernate => "hibernate",
        wakewatch::lidguard::LidAction::ShutDown => "shut down",
        wakewatch::lidguard::LidAction::Unknown => "unknown",
    };
    println!(
        "Lid guard: {} (closing the lid on battery is set to: {lid})",
        if wakewatch::lidguard::enabled() { "on - hibernates the PC if it stays awake with the lid closed on battery" } else { "off" }
    );
    match report::latest() {
        Some(p) => println!("Last crash report: {}", p.display()),
        None => println!("Last crash report: none - no crash seen yet"),
    }
    let lines = journal::tail(5);
    if !lines.is_empty() {
        println!("\nLatest entries:");
        for line in lines {
            println!("  {}", journal::pretty(&line));
        }
    }
}

fn nights(n: usize) {
    let h = wakewatch::history::load(400);
    print!("{}", wakewatch::history::text(&h, n));
}

/// Not in the help: draws the tray window into a .bmp, to check its look.
fn preview(path: &str, theme: Option<&str>, scale: Option<f32>, page: Option<&str>) {
    use wakewatch::{fixes, history, time, ui, view, winutil};
    let h = history::load(400);
    let armed = !fixes::input_devices_armed().is_empty();
    let mut v = view::build(&h, time::unix_now(), armed);
    if let Some(b) = v.battery.as_mut() {
        b.charge = view::charge_note(wakewatch::charge::state(), h.plugged_full);
        b.apps = wakewatch::appenergy::summary_line(time::unix_now());
    }
    println!("plugged in at 100%: {:?}, charge limit: {:?}", h.plugged_full, wakewatch::charge::state());
    let light = match theme {
        Some("light") => true,
        Some("dark") => false,
        _ => winutil::light_theme(),
    };
    // A page instead of the main view: history, apps (last check) or awake (asks Windows).
    let page = match page {
        Some("history") => Some(view::history_page(&h)),
        Some("battery") => v.battery.as_ref().map(view::battery_page),
        Some("apps") => wakewatch::appenergy::last_summary().map(|s| wakewatch::appenergy::page(&s, Some("x".into()))),
        Some("awake") => fixes::why_awake(std::ptr::null_mut(), Some(&h)).map(|(_, p)| p),
        _ => None,
    };
    match ui::render_to_file(Some(&v), page.as_ref(), light, scale.unwrap_or(1.0), std::path::Path::new(path)) {
        Ok(()) => println!("{path}\ntooltip: {}", v.tooltip()),
        Err(e) => eprintln!("could not write {path}: {e}"),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    match cmd {
        "status" => status(),
        "install" => match install::install() {
            Ok(dir) => {
                println!("Installed to {}", dir.display());
                println!("The recorder is running and will start again at every sign-in.");
            }
            Err(e) => {
                eprintln!("Install failed: {e}");
                return ExitCode::FAILURE;
            }
        },
        "uninstall" => match install::uninstall() {
            Ok(()) => println!(
                "Stopped and removed from sign-in. Your journal stays in {}",
                paths::data_dir().display()
            ),
            Err(e) => {
                eprintln!("Uninstall failed: {e}");
                return ExitCode::FAILURE;
            }
        },
        "start" => {
            if install::is_running() {
                println!("Already running.");
            } else if let Err(e) = install::start(&install::daemon_path()) {
                eprintln!("Could not start {}: {e}", install::daemon_path().display());
                return ExitCode::FAILURE;
            } else {
                println!("Started.");
            }
        }
        "stop" => println!("{}", if install::stop() { "Stopped." } else { "It was not running." }),
        "log" => {
            let n = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
            for line in journal::tail(n) {
                println!("{}", journal::pretty(&line));
            }
        }
        "app-report" => {
            print!("{}", wakewatch::appenergy::report_from_file(args.get(1).map(String::as_str).unwrap_or("")));
        }
        "preview" => preview({
            // A trailing `tr` or `en` picks the language of the picture.
            if let Some(l) = args.iter().skip(2).find(|a| *a == "tr" || *a == "en") {
                wakewatch::lang::force(l == "tr");
            }
            args.get(1).map(String::as_str).unwrap_or("wakewatch-preview.bmp")
        },
            args.get(2).map(String::as_str),
            args.get(3).and_then(|s| s.parse().ok()),
            args.get(4).map(String::as_str),
        ),
        // Hidden: what holds the PC awake now, through the helper.
        "holders" => match wakewatch::fixes::holders_quietly() {
            Some(h) => println!("{}", wakewatch::fixes::holders_text(&h)),
            None => println!("The helper is not set up."),
        },
        "nights" => nights(args.get(1).and_then(|s| s.parse().ok()).unwrap_or(14)),
        "report" => match report::latest().and_then(|p| std::fs::read_to_string(p).ok()) {
            Some(text) => println!("{text}"),
            None => println!("No crash report yet. Wakewatch writes one after a crash."),
        },
        "help" | "-h" | "--help" => println!("{HELP}"),
        "version" | "-V" | "--version" => println!("wakewatch {}", wakewatch::VERSION),
        other => {
            eprintln!("Unknown command: {other}\n\n{HELP}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
