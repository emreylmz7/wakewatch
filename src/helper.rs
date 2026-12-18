//! The optional helper: approve once, and the admin-only actions (charge
//! limit, battery use by app, why it won't sleep) stop asking every time.
//!
//! How it stays narrow:
//! - A copy of the recorder goes to `Program Files\Wakewatch`, which only
//!   admins can change, so nothing running as the user can swap it.
//! - Each action is its own scheduled task (`\Wakewatch\<job>`) with a fixed
//!   command line and no input at all; the user may only start them.
//! - Results go to `ProgramData\Wakewatch`, which only admins can write and the
//!   user can read.

use crate::{appenergy, charge, journal, winutil};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXE: &str = "wakewatchd.exe";
const FOLDER: &str = r"\Wakewatch\";

/// Bump when what the jobs do changes. Updates that only touch the window
/// then leave the admin copy alone (no prompt).
pub const VERSION: u32 = 2;

/// The jobs the helper can run, and what each is for.
pub const JOBS: [(&str, &str); 4] = [
    ("charge-80", "Stop charging the battery at 80%"),
    ("charge-full", "Charge the battery to 100%"),
    ("energy", "Read which apps used the battery"),
    ("awake", "Read what keeps the PC awake and what may wake it"),
];

fn env_dir(var: &str, fallback: &str) -> PathBuf {
    PathBuf::from(std::env::var(var).unwrap_or_else(|_| fallback.to_owned()))
}

pub fn program_dir() -> PathBuf {
    env_dir("ProgramFiles", r"C:\Program Files").join("Wakewatch")
}

/// Where the helper leaves results.
pub fn out_dir() -> PathBuf {
    env_dir("ProgramData", r"C:\ProgramData").join("Wakewatch")
}

fn system32(exe: &str) -> String {
    format!(r"{}\System32\{exe}", env_dir("SystemRoot", r"C:\Windows").display())
}

fn quiet(program: &str) -> Command {
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

fn schtasks(args: &[&str]) -> bool {
    quiet(&system32("schtasks.exe")).args(args).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Set up and ready to use without a prompt.
pub fn installed() -> bool {
    program_dir().join(EXE).exists() && schtasks(&["/query", "/tn", &format!("{FOLDER}energy")])
}

// ---------------------------------------------------------------- user side

/// Run a job through its task and wait for it. `None` if the helper is not
/// there or the job did not finish; the caller then falls back to UAC.
pub fn run(job: &str) -> Option<i32> {
    if !installed() {
        return None;
    }
    let done = out_dir().join(format!("{job}.done"));
    let before = modified(&done);
    if !schtasks(&["/run", "/tn", &format!("{FOLDER}{job}")]) {
        return None;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(80));
        let now = modified(&done);
        if now.is_some() && now != before {
            std::thread::sleep(Duration::from_millis(30));
            return std::fs::read_to_string(&done).ok()?.trim().parse().ok();
        }
    }
    None
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

// ---------------------------------------------------------------- admin side

/// `wakewatchd --helper <job>`, started by the task. Returns the exit code.
pub fn job_main(job: &str) -> i32 {
    let dir = out_dir();
    let code = match job {
        "charge-80" => charge::apply_elevated(Some(charge::LIMIT), &dir.join("charge.txt")),
        "charge-full" => charge::apply_elevated(None, &dir.join("charge.txt")),
        "energy" => appenergy::produce(&dir).map_or(1, |_| 0),
        "awake" => {
            let save = |args: &[&str], file: &str| {
                let out = quiet(&system32("powercfg.exe")).args(args).output();
                let bytes = out.map(|o| [o.stdout, o.stderr].concat()).unwrap_or_default();
                std::fs::write(dir.join(file), bytes).is_ok()
            };
            let ok = save(&["/requests"], "requests.txt") & save(&["/waketimers"], "waketimers.txt");
            if ok { 0 } else { 1 }
        }
        _ => return 2,
    };
    let _ = std::fs::write(dir.join(format!("{job}.done")), code.to_string());
    code
}

fn task_xml(sid: &str, exe: &Path, job: &str, about: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>Wakewatch</Author>
    <Description>Wakewatch: {about}. Started only from the Wakewatch tray icon.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{sid})</SecurityDescriptor>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
    <Enabled>true</Enabled>
    <Hidden>true</Hidden>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>"{exe}"</Command>
      <Arguments>--helper {job}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        exe = exe.display()
    )
}

/// The signed-in user's SID, `S-1-5-21-...`.
fn user_sid() -> Option<String> {
    let out = quiet(&system32("whoami.exe")).args(["/user", "/fo", "csv", "/nh"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let sid = text.trim().rsplit(',').next()?.trim().trim_matches('"').to_owned();
    (sid.starts_with("S-1-") && sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(sid)
}

/// Lock a folder to admins and SYSTEM; the user can only read it. The rights
/// are set on the folder alone; what is inside goes back to inheriting them
/// (applying folder rights to files directly would leave them unreadable).
fn lock(dir: &Path) -> bool {
    let d = dir.display().to_string();
    let inside = dir.join("*").display().to_string();
    let icacls = system32("icacls.exe");
    let run = |args: &[&str]| quiet(&icacls).args(args).output().map(|o| o.status.success()).unwrap_or(false);
    let has_files = std::fs::read_dir(dir).map(|mut r| r.next().is_some()).unwrap_or(false);
    run(&[&d, "/setowner", "*S-1-5-32-544", "/T", "/C", "/Q"])
        && run(&[
            &d,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-545:(OI)(CI)RX",
            "/Q",
        ])
        && (!has_files || run(&[&inside, "/reset", "/T", "/C", "/Q"]))
}

/// `wakewatchd --helper-install`, run once with admin rights.
pub fn install_main() -> i32 {
    let step = || -> Result<(), String> {
        let sid = user_sid().ok_or("could not tell who is signed in")?;
        let here = std::env::current_exe().map_err(|e| e.to_string())?;
        let (prog, out) = (program_dir(), out_dir());
        for d in [&prog, &out] {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            if !lock(d) {
                return Err(format!("could not lock {}", d.display()));
            }
        }
        let exe = prog.join(EXE);
        if here != exe {
            std::fs::copy(&here, &exe).map_err(|e| format!("copy: {e}"))?;
        }
        std::fs::write(out.join("version.txt"), VERSION.to_string()).map_err(|e| e.to_string())?;
        for (job, about) in JOBS {
            let xml = out.join(format!("{job}.xml"));
            let mut bytes = vec![0xFF, 0xFE];
            bytes.extend(task_xml(&sid, &exe, job, about).encode_utf16().flat_map(|u| u.to_le_bytes()));
            std::fs::write(&xml, bytes).map_err(|e| e.to_string())?;
            let ok = schtasks(&["/create", "/tn", &format!("{FOLDER}{job}"), "/xml", &xml.display().to_string(), "/f"]);
            let _ = std::fs::remove_file(&xml);
            if !ok {
                return Err(format!("could not create the {job} task"));
            }
        }
        Ok(())
    };
    let result = step();
    journal::write(
        "helper",
        &[("action", journal::q("install")), ("result", journal::q(result.as_ref().err().map_or("ok", String::as_str)))],
    );
    i32::from(result.is_err())
}

/// `wakewatchd --helper-uninstall`: remove the tasks and both folders.
pub fn uninstall_main() -> i32 {
    for (job, _) in JOBS {
        schtasks(&["/delete", "/tn", &format!("{FOLDER}{job}"), "/f"]);
    }
    let _ = quiet(&system32("schtasks.exe")).args(["/delete", "/tn", r"\Wakewatch", "/f"]).output();
    let _ = std::fs::remove_dir_all(out_dir());
    let _ = std::fs::remove_dir_all(program_dir());
    journal::write("helper", &[("action", journal::q("uninstall"))]);
    i32::from(installed())
}

/// Install or remove through one UAC prompt. `None` if declined.
pub fn set_up(owner: windows_sys::Win32::Foundation::HWND, on: bool) -> Option<bool> {
    let daemon = crate::install::daemon_path();
    let arg = if on { "--helper-install" } else { "--helper-uninstall" };
    let code = winutil::run_elevated(owner, &daemon.display().to_string(), arg)?;
    Some(code == 0 && installed() == on)
}

/// The jobs' version the admin copy has. Copies from before the version file
/// are version 2.
fn installed_version() -> u32 {
    std::fs::read_to_string(out_dir().join("version.txt")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(2)
}

/// After an update, refresh the admin copy if its jobs changed (one prompt).
pub fn refresh_copy() {
    if program_dir().join(EXE).exists() && installed_version() != VERSION {
        let ours = crate::install::daemon_path();
        let _ = winutil::run_elevated(std::ptr::null_mut(), &ours.display().to_string(), "--helper-install");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_has_no_input_and_narrow_rights() {
        let x = task_xml("S-1-5-21-1-2-3-1001", Path::new(r"C:\Program Files\Wakewatch\wakewatchd.exe"), "energy", "x");
        assert!(x.contains(r#"<Command>"C:\Program Files\Wakewatch\wakewatchd.exe"</Command>"#));
        assert!(x.contains("<Arguments>--helper energy</Arguments>"));
        assert!(x.contains("(A;;GRGX;;;S-1-5-21-1-2-3-1001)"));
        assert!(!x.contains("<Triggers>"));
    }
}
