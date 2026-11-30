//! macOS implementation: Accessibility capture and an NSPanel overlay.

pub mod ax;
pub mod capture;
pub mod chip;
pub mod observer;
pub mod overlay;
pub mod tooltip;
pub mod whycard;

pub use capture::MacTextSource;
pub use chip::DraftChip;
pub use observer::{AppObserver, AxEvent};
pub use overlay::MacOverlay;
pub use tooltip::Tooltip;
pub use whycard::WhyPanel;

use objc2_foundation::NSRect;

pub(crate) fn to_ns(r: crate::Rect) -> NSRect {
    NSRect::new(
        objc2_foundation::NSPoint::new(r.x, r.y),
        objc2_foundation::NSSize::new(r.w, r.h),
    )
}

pub(crate) fn from_ns(r: NSRect) -> crate::Rect {
    crate::Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}
pub mod ocr;
pub mod ocr_client;
