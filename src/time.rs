//! Small date helpers, so we need no date crate.
//! Day arithmetic follows Howard Hinnant's `civil_from_days` algorithm.

use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn split(ts: i64) -> (i64, u32, u32, i64, i64, i64) {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (y, mo, d) = civil_from_days(days);
    (y, mo, d, secs / 3600, secs / 60 % 60, secs % 60)
}

/// `2026-12-18T09:30:05Z`
pub fn utc_iso(ts: i64) -> String {
    let (y, mo, d, h, mi, s) = split(ts);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Parse the start of `2026-11-28T16:52:24.62Z` back to a Unix timestamp.
pub fn parse_utc_iso(s: &str) -> Option<i64> {
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    Some(days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + sec)
}

/// Seconds between local time and UTC right now (e.g. 10800 for UTC+3).
pub fn local_offset() -> i64 {
    let now = unix_now();
    let st = unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    };
    let local = days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32) * 86_400
        + st.wHour as i64 * 3600
        + st.wMinute as i64 * 60
        + st.wSecond as i64;
    // Round to the nearest quarter hour; the two clocks are read a moment apart.
    ((local - now) as f64 / 900.0).round() as i64 * 900
}

/// `2026-12-18 12:30:05` in local time.
pub fn local_string(ts: i64) -> String {
    let (y, mo, d, h, mi, s) = split(ts + local_offset());
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
}

/// `Wed 17 Dec 23:03` in local time.
pub fn local_short(ts: i64) -> String {
    let days: [&str; 7] = if crate::lang::turkish() {
        ["Per", "Cum", "Cmt", "Paz", "Pzt", "Sal", "Çar"]
    } else {
        ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]
    };
    let local = ts + local_offset();
    let (_, mo, d, h, mi, _) = split(local);
    let weekday = days[local.div_euclid(86_400).rem_euclid(7) as usize];
    format!("{weekday} {d} {} {h:02}:{mi:02}", month_abbr(mo as usize))
}

/// `Dec` / `Ara` for month 1–12.
pub fn month_abbr(m: usize) -> &'static str {
    const EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const TR: [&str; 12] = ["Oca", "Şub", "Mar", "Nis", "May", "Haz", "Tem", "Ağu", "Eyl", "Eki", "Kas", "Ara"];
    let names = if crate::lang::turkish() { TR } else { EN };
    names.get(m.wrapping_sub(1)).copied().unwrap_or("")
}

/// `since Jul` / `Temmuz'dan beri`, for the month of `ts`.
pub fn since_month(ts: i64) -> String {
    const TR: [&str; 12] = [
        "Ocak'tan", "Şubat'tan", "Mart'tan", "Nisan'dan", "Mayıs'tan", "Haziran'dan", "Temmuz'dan",
        "Ağustos'tan", "Eylül'den", "Ekim'den", "Kasım'dan", "Aralık'tan",
    ];
    let (_, mo, ..) = split(ts + local_offset());
    if crate::lang::turkish() {
        format!("{} beri", TR[(mo - 1) as usize])
    } else {
        format!("since {}", month_abbr(mo as usize))
    }
}

/// `07:16` in local time.
pub fn local_hm(ts: i64) -> String {
    let (_, _, _, h, mi, _) = split(ts + local_offset());
    format!("{h:02}:{mi:02}")
}

/// `20261218-123005`, for file names.
pub fn file_stamp(ts: i64) -> String {
    let (y, mo, d, h, mi, s) = split(ts + local_offset());
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// `2 h 05 min`
pub fn human_duration(secs: i64) -> String {
    let secs = secs.max(0);
    let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 {
        crate::trf!("{d} d {h} h", "{d} g {h} sa")
    } else if h > 0 {
        crate::trf!("{h} h {m:02} min", "{h} sa {m:02} dk")
    } else {
        crate::trf!("{m} min", "{m} dk")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_798_018_205), "2026-12-23T09:30:05Z");
        assert_eq!(parse_utc_iso("2026-12-23T09:30:05.123Z"), Some(1_798_018_205));
        for days in [-1000_i64, 0, 59, 60, 11_016, 20_805] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn durations() {
        assert_eq!(human_duration(59), "0 min");
        assert_eq!(human_duration(3_900), "1 h 05 min");
        assert_eq!(human_duration(200_000), "2 d 7 h");
    }
}
