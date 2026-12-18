//! Crash detection and the crash report.

use crate::{journal, paths, sys, time};
use std::fs;
use std::path::PathBuf;

/// Kinds that mean "Windows (or the user) stopped us on purpose".
const CLEAN_ENDS: [&str; 2] = ["shutdown", "stop"];

pub enum Previous {
    /// Nothing recorded yet.
    FirstRun,
    /// The last session ended cleanly.
    Clean,
    /// The recorder itself stopped (killed, crashed) but Windows kept running.
    RecorderLost { last_ts: i64 },
    /// Windows restarted without a clean shutdown: a crash report was written.
    Crash { report: PathBuf, summary: String },
}

/// Look at how the previous session ended. Call before writing anything new.
pub fn check_previous(boot_ts: i64) -> Previous {
    let lines = journal::tail(40);
    let Some(last) = lines.last() else {
        return Previous::FirstRun;
    };
    let kind = journal::field(last, "kind").unwrap_or_default();
    if CLEAN_ENDS.contains(&kind.as_str()) {
        return Previous::Clean;
    }
    let last_ts = journal::field_i64(last, "ts").unwrap_or(0);
    // Small slack: the boot clock and the wall clock are read at different moments.
    if last_ts >= boot_ts - 5 {
        return Previous::RecorderLost { last_ts };
    }
    let (report, summary) = write_report(&lines, boot_ts);
    Previous::Crash { report, summary }
}

fn write_report(lines: &[String], boot_ts: i64) -> (PathBuf, String) {
    let now = time::unix_now();
    let last = lines.last().map(String::as_str).unwrap_or("");
    let last_ts = journal::field_i64(last, "ts").unwrap_or(0);
    let last_kind = journal::field(last, "kind").unwrap_or_default();
    let asleep = last_kind == "suspend";
    let last_local = time::local_string(last_ts);
    // Windows logs Kernel-Power 41 on the first start after the crash; use it
    // when it is newer than our last entry, else fall back to this boot.
    let event = sys::kernel_power_41().filter(|xml| {
        sys::xml_time(xml)
            .and_then(|t| time::parse_utc_iso(&t))
            .is_some_and(|t| t >= last_ts)
    });
    let restart_ts = event
        .as_deref()
        .and_then(sys::xml_time)
        .and_then(|t| time::parse_utc_iso(&t))
        .unwrap_or(boot_ts);
    let boot_local = time::local_string(restart_ts);

    let summary = if asleep {
        crate::trf!(
            "Your PC went to sleep at {last_local} and did not wake up properly. Windows started again at {boot_local}.",
            "Bilgisayar {last_local} saatinde uykuya geçti ve düzgün uyanamadı. Windows {boot_local} saatinde yeniden başladı."
        )
    } else {
        crate::trf!(
            "Your PC stopped suddenly at about {last_local} while it was running (no clean shutdown). Windows started again at {boot_local}.",
            "Bilgisayar çalışırken yaklaşık {last_local} saatinde aniden kapandı (düzgün kapanmadı). Windows {boot_local} saatinde yeniden başladı."
        )
    };

    let mut md = String::new();
    md.push_str("# Wakewatch crash report\n\n");
    md.push_str(&format!("{summary}\n\n"));
    md.push_str("## At a glance\n\n");
    md.push_str(&format!("| | |\n|---|---|\n| Report written | {} |\n", time::local_string(now)));
    md.push_str(&format!("| Last sign of life | {last_local} ({}) |\n", if asleep { "going to sleep" } else { "running" }));
    md.push_str(&format!("| Windows started again | {boot_local} |\n"));
    md.push_str(&format!("| Dark for | {} |\n", time::human_duration(restart_ts - last_ts)));

    let last_battery = journal::field_i64(last, "battery");
    let last_ac = journal::field(last, "ac");
    let now_power = sys::power();
    if let Some(b) = last_battery {
        let plug = match last_ac.as_deref() {
            Some("true") => ", plugged in",
            Some("false") => ", on battery",
            _ => "",
        };
        md.push_str(&format!("| Battery before | {b}%{plug} |\n"));
    }
    if let Some(b) = now_power.battery {
        md.push_str(&format!("| Battery now | {b}% |\n"));
    }
    if let (Some(before), Some(after)) = (last_battery, now_power.battery) {
        let drop = before - after as i64;
        if drop >= 10 {
            md.push_str(&format!(
                "| Hint | The battery lost {drop} points while the PC was dark. A PC that is really asleep loses only a few. It may have kept running (\"hot sleep\") until the battery ran out. |\n"
            ));
        }
    }

    md.push_str("\n## What Windows logged\n\n");
    match event {
        Some(xml) => {
            md.push_str("Windows recorded **Kernel-Power 41**: the system restarted without a clean shutdown.\n\n");
            md.push_str("| Field | Value | Meaning |\n|---|---|---|\n");
            if let Some(t) = sys::xml_time(&xml) {
                md.push_str(&format!("| TimeCreated | {t} | When Windows noticed (UTC) |\n"));
            }
            let fields = [
                ("BugcheckCode", "0 = no blue screen; the power just went away"),
                ("SleepInProgress", "0 = not sleeping; any other value = it died entering or during sleep/hibernate"),
                ("PowerButtonTimestamp", "not 0 = the power button was held down"),
                ("LongPowerButtonPressDetected", "true = forced off with the power button"),
            ];
            for (name, meaning) in fields {
                if let Some(v) = sys::xml_data(&xml, name) {
                    md.push_str(&format!("| {name} | {v} | {meaning} |\n"));
                }
            }
        }
        _ => md.push_str("No matching Kernel-Power 41 event was found after the last journal entry.\n"),
    }

    md.push_str("\n## Last wake source\n\n");
    let wake = sys::last_wake().unwrap_or_else(|| "(not available)".into());
    md.push_str(&format!("```\n{wake}\n```\n"));

    md.push_str(&format!("\n## Last {} journal entries\n\n```\n", lines.len()));
    for line in lines {
        md.push_str(&journal::pretty(line));
        md.push('\n');
    }
    md.push_str("```\n\n");
    md.push_str(&format!("Raw journal: `{}`\n", paths::journal().display()));
    md.push_str(&format!("\n---\nWakewatch {}\n", crate::VERSION));

    let dir = paths::reports_dir();
    let _ = fs::create_dir_all(&dir);
    let path = dir.join(format!("crash-{}.md", time::file_stamp(now)));
    let _ = fs::write(&path, md);
    (path, summary)
}

/// The newest crash report, if any.
pub fn latest() -> Option<PathBuf> {
    let mut reports: Vec<PathBuf> = fs::read_dir(paths::reports_dir())
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    reports.sort();
    reports.pop()
}
