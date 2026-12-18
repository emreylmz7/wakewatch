//! Wakewatch: a tiny flight recorder for Windows laptops.
//!
//! The background recorder (`wakewatchd`) writes a short line to a journal
//! every 30 seconds and on every power event (sleep, wake, plug, unplug,
//! shutdown). Each line is flushed to disk straight away, so the journal
//! survives a hard crash. When Windows starts again and the journal does not
//! end with a clean shutdown, Wakewatch writes a crash report.

pub mod appenergy;
pub mod charge;
pub mod daemon;
pub mod fixes;
pub mod helper;
pub mod history;
pub mod install;
pub mod journal;
pub mod lang;
pub mod lidguard;
pub mod paths;
pub mod report;
pub mod sys;
pub mod time;
pub mod ui;
pub mod view;
pub mod winutil;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
