//! English or Turkish. Follows the Windows display language unless the user
//! picked one from the tray menu. The command line stays English.

use std::sync::atomic::{AtomicBool, Ordering};

static TURKISH: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static HERE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests switch only their own thread, so the rest keep English.
#[cfg(test)]
pub fn here(turkish: bool) {
    HERE.with(|h| h.set(Some(turkish)));
}

/// `tr!("English", "Türkçe")`: the text in the current language.
#[macro_export]
macro_rules! tr {
    ($en:literal, $tr:literal) => {
        if $crate::lang::turkish() { $tr } else { $en }
    };
}

/// `trf!("Lost {x}%", "%{x} gitti", ...)`: `format!` in the current language.
#[macro_export]
macro_rules! trf {
    ($en:literal, $tr:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::turkish() { format!($tr $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

pub fn turkish() -> bool {
    #[cfg(test)]
    if let Some(t) = HERE.with(|h| h.get()) {
        return t;
    }
    TURKISH.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    /// Same as Windows.
    Auto,
    English,
    Turkish,
}

pub fn choice() -> Choice {
    match crate::paths::setting("language").as_deref() {
        Some("en") => Choice::English,
        Some("tr") => Choice::Turkish,
        _ => Choice::Auto,
    }
}

/// Pick the language at start.
pub fn init() {
    apply(choice());
}

pub fn set_choice(c: Choice) {
    crate::paths::set_setting(
        "language",
        match c {
            Choice::Auto => "auto",
            Choice::English => "en",
            Choice::Turkish => "tr",
        },
    );
    apply(c);
}

/// Switch for this process only (previews and tests).
pub fn force(turkish: bool) {
    TURKISH.store(turkish, Ordering::Relaxed);
}

fn apply(c: Choice) {
    force(match c {
        Choice::Auto => windows_is_turkish(),
        Choice::English => false,
        Choice::Turkish => true,
    });
}

fn windows_is_turkish() -> bool {
    // LANG_TURKISH in the low 10 bits of the UI language id.
    unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() & 0x3FF == 0x1F }
}

/// `55%` or `%55`.
pub fn pct(v: f64) -> String {
    if turkish() { format!("%{v:.0}") } else { format!("{v:.0}%") }
}

/// One decimal: `2.5` or `2,5`.
pub fn dec1(v: f64) -> String {
    let s = format!("{v:.1}");
    if turkish() { s.replace('.', ",") } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(pct(55.4), "55%");
        assert_eq!(dec1(2.46), "2.5");
    }
}
