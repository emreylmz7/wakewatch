//! Stop charging at 80% on MSI laptops, through the firmware call MSI Center
//! itself uses (`MSI_ACPI.Get_Data` / `Set_Data` in `root/WMI`). Reading and
//! writing need admin, so every change goes through a UAC prompt, and the
//! value is read back afterwards to make sure it took.

use crate::{journal, paths, winutil};
use std::os::windows::process::CommandExt;
use windows_sys::Win32::Foundation::HWND;

/// The limit Wakewatch offers.
pub const LIMIT: u8 = 80;

/// MSI board codes (`MS-17L2` -> `17L2`) whose embedded controller keeps the
/// charge limit at 0xD7 or 0xEF. Taken from the Linux msi-ec driver
/// (github.com/BeardOverflow/msi-ec), which lists each board it has verified.
/// Any other board is left alone: writing to the wrong address is not safe.
const AT_D7: &[&str] = &[
    "13P3", "13P5", "13Q2", "13Q3", "14C4", "14C6", "14D2", "14D3", "14F1", "14J1", "14K1",
    "14K2", "14L1", "14N1", "14N2", "14P1", "14Q2", "14QK", "14T2", "1543", "1544", "1545",
    "1552", "1562", "1563", "1571", "1572", "1581", "1582", "1583", "1584", "1585", "1587",
    "158N", "158P", "1591", "1592", "1594", "1596", "159K", "15A1", "15A3", "15B1", "15F2",
    "15F3", "15F4", "15F5", "15FK", "15FL", "15H1", "15H2", "15H4", "15H5", "15K1", "15K2",
    "15M1", "15M2", "15M3", "15P2", "15P3", "15P4", "15Q3", "15QK", "16R6", "16R7", "16R8",
    "16RK", "16S6", "16S8", "16V4", "16V5", "16V6", "17K3", "17K4", "17K5", "17KK", "17L1",
    "17L2", "17L3", "17L4", "17L5", "17L7", "17LN", "17M1", "17N1", "17P1", "17P2", "17Q1",
    "17Q2", "17S1", "17S2", "17S3", "17T2", "1822", "1824", "182K", "182L",
];
const AT_EF: &[&str] = &[
    "14C1", "14D1", "14DK", "14DL", "14JK", "1541", "1542", "1551", "155L", "158K", "158L",
    "158M", "15CK", "15HK", "16JF", "16Q2", "16Q3", "16Q4", "16R1", "16R3", "16R4", "16R5",
    "16S1", "16S3", "16U7", "16V1", "16V2", "16V3", "16W1", "16W2", "16WK", "17E7", "17E8",
    "17E9", "17F2", "17F3", "17F4", "17F5", "17F6", "17FK", "17G1", "17G3", "17H1", "17K2",
    "17LL",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Not a laptop we know how to set.
    Unsupported,
    /// Charges to 100%, as far as Wakewatch knows.
    Full,
    /// Stops at this percentage.
    Limited(u8),
    /// Charging to 100% for a trip, until this time; then back to the limit.
    FullUntil(i64),
    /// The trip is over but the limit is not back yet.
    TripOver,
}

/// How long "Charge to 100% once" lasts.
pub const TRIP_SECS: i64 = 24 * 3600;
const TRIP_KEY: &str = "charge_trip_until";

pub fn address_for(board: &str) -> Option<u8> {
    let code = board.trim().strip_prefix("MS-")?;
    if AT_D7.contains(&code) {
        Some(0xD7)
    } else if AT_EF.contains(&code) {
        Some(0xEF)
    } else {
        None
    }
}

fn address() -> Option<u8> {
    static ADDR: std::sync::OnceLock<Option<u8>> = std::sync::OnceLock::new();
    *ADDR.get_or_init(|| {
        let key = r"HARDWARE\DESCRIPTION\System\BIOS";
        let maker = winutil::reg_string_lm(key, "SystemManufacturer")?;
        if !maker.to_lowercase().contains("micro-star") {
            return None;
        }
        address_for(&winutil::reg_string_lm(key, "BaseBoardProduct")?)
    })
}

/// What Wakewatch last set. Firmware can only be read with admin, so this is
/// remembered rather than asked.
pub fn state() -> State {
    if address().is_none() {
        return State::Unsupported;
    }
    let trip = paths::setting(TRIP_KEY).and_then(|v| v.parse::<i64>().ok());
    match (paths::setting("charge_limit").and_then(|v| v.parse::<u8>().ok()), trip) {
        (Some(p), _) if (50..100).contains(&p) => State::Limited(p),
        (_, Some(until)) if crate::time::unix_now() < until => State::FullUntil(until),
        (_, Some(_)) => State::TripOver,
        _ => State::Full,
    }
}

/// Charge to 100% for [`TRIP_SECS`], then stop at the limit again.
pub fn charge_once(owner: HWND) -> Result<i64, Option<String>> {
    set(owner, None)?;
    let until = crate::time::unix_now() + TRIP_SECS;
    paths::set_setting(TRIP_KEY, &until.to_string());
    journal::write("charge_limit", &[("trip_until", until.to_string())]);
    Ok(until)
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// The script the elevated PowerShell runs. It refuses to write unless the
/// current value looks like a charge limit (a sign the address is right).
fn script(addr: u8, value: u8, out: &str) -> String {
    format!(
        r#"$ErrorActionPreference = 'Stop'
$out = '{out}'
function Call($method, $v) {{
  $acpi = Get-CimInstance -Namespace root/WMI -ClassName MSI_ACPI | Select-Object -First 1
  $b = [byte[]]::new(32); $b[0] = {addr}; $b[1] = $v
  $p = New-CimInstance -Namespace root/WMI -ClassName Package_32 -ClientOnly -Property @{{ Bytes = $b }}
  $r = Invoke-CimMethod -InputObject $acpi -MethodName $method -Arguments @{{ Data = $p }}
  return ,$r.Data.Bytes
}}
try {{
  $g = Call 'Get_Data' 0
  if ($g[0] -ne 1) {{ 'error=The firmware did not answer.' | Out-File $out -Encoding ascii; exit 2 }}
  $before = [int]$g[1]; $pct = $before -band 0x7F
  if (-not ($before -band 0x80) -or ($pct -ne 0 -and ($pct -lt 10 -or $pct -gt 100))) {{
    "error=Unexpected value $before, nothing was changed." | Out-File $out -Encoding ascii; exit 3
  }}
  $null = Call 'Set_Data' {value}
  $a = Call 'Get_Data' 0
  "before=$before`r`nafter=$([int]$a[1])" | Out-File $out -Encoding ascii
  if ([int]$a[1] -ne {value}) {{ exit 4 }}
  exit 0
}} catch {{ 'error=' + $_.Exception.Message | Out-File $out -Encoding ascii; exit 1 }}
"#
    )
}

fn encoded_args(addr: u8, value: u8, out: &std::path::Path) -> String {
    let code = script(addr, value, &out.display().to_string().replace('\'', "''"));
    let utf16: Vec<u8> = code.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    format!("-NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {}", base64(&utf16))
}

/// Run the script here, already elevated (the helper's job). Returns its exit code.
pub fn apply_elevated(limit: Option<u8>, out: &std::path::Path) -> i32 {
    let Some(addr) = address() else { return 5 };
    let _ = std::fs::remove_file(out);
    let args = encoded_args(addr, 0x80 | limit.unwrap_or(100), out);
    let ps = format!(r"{}\System32\WindowsPowerShell\v1.0\powershell.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
    std::process::Command::new(ps)
        .raw_arg(&args)
        .creation_flags(0x0800_0000)
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(1)
}

/// Stop at `limit`%, or charge fully with `None`: through the helper when it
/// is set up, else behind a UAC prompt. `Ok` carries the limit now set (100
/// for none); `Err(None)` means the UAC prompt was declined.
pub fn set(owner: HWND, limit: Option<u8>) -> Result<u8, Option<String>> {
    set_with(owner, limit, true)
}

/// Like [`set`], but never asks for admin: `Err(None)` when only a prompt
/// would do (no helper). For changes nobody clicked on just now.
pub fn set_quietly(limit: Option<u8>) -> Result<u8, Option<String>> {
    set_with(std::ptr::null_mut(), limit, false)
}

fn set_with(owner: HWND, limit: Option<u8>, may_prompt: bool) -> Result<u8, Option<String>> {
    let addr = address().ok_or_else(|| Some(crate::tr!("This laptop is not supported.", "Bu laptop desteklenmiyor.").to_owned()))?;
    let pct = limit.unwrap_or(100);
    let job = if limit.is_some() { "charge-80" } else { "charge-full" };
    let (exit, out) = match crate::helper::run(job) {
        Some(code) => (code as u32, crate::helper::out_dir().join("charge.txt")),
        None if !may_prompt => return Err(None),
        None => {
            let out = paths::data_dir().join("charge-limit.txt");
            let _ = std::fs::create_dir_all(paths::data_dir());
            let _ = std::fs::remove_file(&out);
            let exit = winutil::run_elevated(owner, "powershell.exe", &encoded_args(addr, 0x80 | pct, &out)).ok_or(None)?;
            (exit, out)
        }
    };
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let field = |k: &str| text.lines().find_map(|l| l.trim().strip_prefix(k)).map(str::to_owned);
    journal::write(
        "charge_limit",
        &[
            ("want", pct.to_string()),
            ("before", field("before=").unwrap_or_default()),
            ("after", field("after=").unwrap_or_default()),
            ("exit", exit.to_string()),
        ],
    );
    if exit != 0 {
        return Err(Some(field("error=").unwrap_or_else(|| crate::tr!("The firmware did not take the new value.", "Donanım yeni değeri almadı.").to_owned())));
    }
    paths::set_setting("charge_limit", &limit.map_or("off".to_owned(), |p| p.to_string()));
    // Any change by hand ends a trip; `charge_once` starts a new one after this.
    paths::set_setting(TRIP_KEY, "");
    Ok(pct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_boards() {
        assert_eq!(address_for("MS-17L2"), Some(0xD7));
        assert_eq!(address_for("MS-16W1"), Some(0xEF));
        assert_eq!(address_for("MS-9999"), None);
        assert_eq!(address_for("17L2"), None);
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn script_checks_before_writing() {
        let s = script(0xD7, 0x80 | 80, "C:\\x.txt");
        assert!(s.contains("$b[0] = 215"));
        assert!(s.contains("Call 'Set_Data' 208"));
        assert!(s.find("Unexpected value").unwrap() < s.find("Set_Data").unwrap());
    }
}
