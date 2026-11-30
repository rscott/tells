//! Windows implementation: UI Automation capture, screenshot + Windows.Media.Ocr
//! reading, and a layered click-through overlay.
//!
//! Coordinates are physical screen pixels (the app is per-monitor DPI
//! aware), top-left origin, the same orientation as the Mac's AX space.

pub mod capture;
pub mod chip;
pub mod ocr;
pub mod overlay;
pub mod tooltip;
pub mod win;

pub use capture::{DraftBox, WinTextSource};
pub use chip::DraftChip;
pub use overlay::WinOverlay;
pub use tooltip::Tooltip;
pub use win::{app_info, front_window_id, AppInfo};

/// Stand-in for the Mac's per-app accessibility observer. On Windows the
/// UI thread installs one set of global WinEvent hooks for every app, so
/// there is nothing to attach per app.
pub struct AppObserver {
    pub pid: i32,
    pub web_ax_errors: Vec<i32>,
}

impl AppObserver {
    pub fn attach(pid: i32, _app_id: &str) -> Option<Self> {
        Some(Self {
            pid,
            web_ax_errors: Vec::new(),
        })
    }

    /// The Mac turns on a browser's accessibility tree with a private
    /// attribute; Chromium on Windows builds its UIA tree on demand.
    pub fn web_ax(&self) -> Option<&'static str> {
        None
    }

    /// Nothing was switched on, so there is nothing to give back.
    pub fn switch_off(self) {}
}
