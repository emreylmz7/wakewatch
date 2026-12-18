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
    use wakewatch::history::{self, Depth, Verdict};
    use wakewatch::time;
    let h = history::load(400);
    if h.sessions.is_empty() {
        println!("Windows has no sleep or hibernate records yet.");
        return;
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
        println!(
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
            notes.push(t);
        }
        println!("     {}", notes.join(" · "));
    }
    let first = h.sessions[skip].start;
    let crashes: Vec<_> = h.crashes.iter().filter(|c| c.at >= first).collect();
    for c in &crashes {
        println!("!! {}  the PC died while asleep (Kernel-Power 41)", time::local_short(c.at));
    }
    let shown = &h.sessions[skip..];
    let woken = shown.iter().filter(|s| s.wake.is_unattended()).count();
    let bad = shown.iter().filter(|s| !matches!(s.verdict(), Verdict::Good)).count();
    println!(
        "\n{} sleeps · {} woken by a device or timer · {} with a warning · {} crashes",
        shown.len(),
        woken,
        bad,
        crashes.len()
    );
    if let Some(health) = h.battery_health {
        println!("Battery health: {health:.0}% of its original capacity");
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
