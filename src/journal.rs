//! The journal: one JSON object per line, flushed to disk on every write.
//!
//! Lines look like
//! `{"ts":1797586205,"utc":"...","local":"...","kind":"sample","battery":87,"ac":true}`.
//! We write and read the format by hand to stay dependency-free.

use crate::{paths, time};
use std::fs::{self, OpenOptions};
use std::io::Write;

const MAX_BYTES: u64 = 5 * 1024 * 1024;

/// A JSON string literal.
pub fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Append one record. `fields` hold ready-made JSON values (use [`q`] for text).
pub fn write(kind: &str, fields: &[(&str, String)]) {
    let ts = time::unix_now();
    let mut line = format!(
        "{{\"ts\":{ts},\"utc\":{},\"local\":{},\"kind\":{}",
        q(&time::utc_iso(ts)),
        q(&time::local_string(ts)),
        q(kind)
    );
    for (key, value) in fields {
        line.push_str(&format!(",{}:{}", q(key), value));
    }
    line.push_str("}\n");

    let path = paths::journal();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(&path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = fs::rename(&path, paths::old_journal());
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
        // The whole point: the line must be on disk before the machine can die.
        let _ = file.sync_data();
    }
}

/// The last `n` lines of the journal, oldest first.
pub fn tail(n: usize) -> Vec<String> {
    let read = |p| fs::read_to_string(p).unwrap_or_default();
    let mut lines: Vec<String> = read(paths::journal())
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect();
    if lines.len() < n {
        let mut older: Vec<String> = read(paths::old_journal())
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect();
        older.append(&mut lines);
        lines = older;
    }
    let skip = lines.len().saturating_sub(n);
    lines.split_off(skip)
}

/// The raw value of `key` in a journal line; strings come back unquoted.
pub fn field(line: &str, key: &str) -> Option<String> {
    let needle = format!("{}:", q(key));
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    if let Some(body) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                },
                c => out.push(c),
            }
        }
        None
    } else {
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        Some(rest[..end].trim().to_owned())
    }
}

pub fn field_i64(line: &str, key: &str) -> Option<i64> {
    field(line, key)?.parse().ok()
}

/// One readable line for the terminal and the report.
pub fn pretty(line: &str) -> String {
    let mut out = format!(
        "{}  {:<12}",
        field(line, "local").unwrap_or_default(),
        field(line, "kind").unwrap_or_default()
    );
    if let Some(b) = field_i64(line, "battery") {
        out.push_str(&format!(" battery {b:>3}%"));
    }
    match field(line, "ac").as_deref() {
        Some("true") => out.push_str(" plugged in"),
        Some("false") => out.push_str(" on battery"),
        _ => {}
    }
    for key in ["slept", "drain_per_hour", "note", "source", "report"] {
        if let Some(v) = field(line, key) {
            let v = v.lines().next().unwrap_or("").trim().to_owned();
            out.push_str(&format!("  {key}: {v}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_fields() {
        let line = r#"{"ts":12,"kind":"resume","note":"a \"quoted\" word","ac":true,"battery":55}"#;
        assert_eq!(field_i64(line, "ts"), Some(12));
        assert_eq!(field(line, "kind").as_deref(), Some("resume"));
        assert_eq!(field(line, "note").as_deref(), Some("a \"quoted\" word"));
        assert_eq!(field(line, "ac").as_deref(), Some("true"));
        assert_eq!(field_i64(line, "battery"), Some(55));
        assert_eq!(field(line, "missing"), None);
    }

    #[test]
    fn escapes() {
        assert_eq!(q("a\"b\\c\n"), r#""a\"b\\c\n""#);
    }
}
