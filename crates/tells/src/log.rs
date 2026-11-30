//! Minimal file logger. Only metadata goes here: rule ids, counts, bundle
//! ids, timings. Never captured text; nothing here accepts a `Redacted`.

use std::fs::{self, File};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static FILE: OnceLock<Mutex<File>> = OnceLock::new();

/// `~/Library/Logs/Tells/tells.log` (Mac) or `%LOCALAPPDATA%\Tells\Logs\tells.log`
/// (Windows), truncated at each launch.
pub fn init() {
    #[cfg(not(windows))]
    let dir = {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        std::path::Path::new(&home).join("Library/Logs/Tells")
    };
    #[cfg(windows)]
    let dir = {
        let Some(root) = slop_model::registry::root() else {
            return;
        };
        root.join("Logs")
    };
    let _ = fs::create_dir_all(&dir);
    if let Ok(f) = File::create(dir.join("tells.log")) {
        let _ = FILE.set(Mutex::new(f));
    }
}

/// Where the log is (Mac).
#[cfg(not(windows))]
pub fn path() -> Option<std::path::PathBuf> {
    Some(std::path::Path::new(&std::env::var_os("HOME")?).join("Library/Logs/Tells/tells.log"))
}

/// Where the log is (Windows).
#[cfg(windows)]
pub fn path() -> Option<std::path::PathBuf> {
    Some(slop_model::registry::root()?.join("Logs").join("tells.log"))
}

/// Empty the log.
pub fn clear() {
    use std::io::Seek;
    if let Some(f) = FILE.get() {
        if let Ok(mut f) = f.lock() {
            let _ = f.set_len(0);
            let _ = f.seek(std::io::SeekFrom::Start(0));
        }
    }
}

pub fn write(args: std::fmt::Arguments<'_>) {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let line = format!("{}.{:03} {}\n", t.as_secs(), t.subsec_millis(), args);
    if let Some(f) = FILE.get() {
        if let Ok(mut f) = f.lock() {
            let _ = f.write_all(line.as_bytes());
        }
    } else {
        eprint!("{line}");
    }
}

#[macro_export]
macro_rules! tlog {
    ($($t:tt)*) => { $crate::log::write(format_args!($($t)*)) };
}
