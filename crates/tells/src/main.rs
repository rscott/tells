//! Tells: underlines AI-slop phrases in the focused text field.
//!
//! Threads: the main thread runs the UI (macOS: NSApplication with the
//! menu bar, overlay, event monitors and AX observer callbacks; Windows: a
//! Win32 message loop with the tray icon, overlay and WinEvent / input
//! hooks). One worker thread reads text (AX or UI Automation), scans it and
//! computes rects. No async runtime.

// A tray app: no console window on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!("tells: only macOS and Windows are supported so far");
}

#[cfg(any(target_os = "macos", windows))]
mod draft;
#[cfg(any(target_os = "macos", windows))]
#[allow(dead_code)] // what Chrome's host and the Safari socket ask is unused on Windows
mod ext_settings;
// The Mac Safari extension's requests are answered in the app.
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod host_core;
#[cfg(target_os = "macos")]
mod host_files;
#[cfg(any(target_os = "macos", windows))]
mod icon;
#[cfg(any(target_os = "macos", windows))]
mod keynote;
#[cfg(any(target_os = "macos", windows))]
mod log;
#[cfg(windows)]
mod motion_win;
#[cfg(any(target_os = "macos", windows))]
mod platform;
#[cfg(any(target_os = "macos", windows))]
mod prefs;
#[cfg(any(target_os = "macos", windows))]
mod rules_file;
#[cfg(any(target_os = "macos", windows))]
mod setup;
#[cfg(target_os = "macos")]
mod motion_mac;
#[cfg(target_os = "macos")]
mod safari_host;
#[cfg(target_os = "macos")]
mod settings_mac;
#[cfg(windows)]
mod settings_win;
#[cfg(any(target_os = "macos", windows))]
mod shortcuts;
#[cfg(target_os = "macos")]
mod ui;
#[cfg(windows)]
#[path = "ui_win.rs"]
mod ui;
#[cfg(any(target_os = "macos", windows))]
mod why;
#[cfg(any(target_os = "macos", windows))]
mod worker;

#[cfg(any(target_os = "macos", windows))]
fn main() {
    // Hidden: install the bundled models, Chrome extension and host
    // manifest (as a launch does), print what was done, and exit.
    if std::env::args().any(|a| a == "--setup-only") {
        #[cfg(windows)]
        platform::attach_console();
        std::process::exit(setup::cli());
    }
    // Dev aid: draw each settings section to BMP files in a folder.
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--settings-snapshot") {
            let dir = std::path::PathBuf::from(args.get(i + 1).map_or(".", String::as_str));
            let _ = std::fs::create_dir_all(&dir);
            settings_win::snapshot(&dir);
            return;
        }
        if args.iter().any(|a| a == "--settings-preview") {
            settings_win::preview();
            return;
        }
    }
    ui::run();
}
