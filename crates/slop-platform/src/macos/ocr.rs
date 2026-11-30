//! OCR fallback for windows whose text isn't exposed to accessibility
//! (Google Docs draws on a canvas). One frame of just that window is
//! captured with ScreenCaptureKit and read with Vision, on device. The
//! pixels and recognised text stay in memory for one scan only.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, AnyThread};
use objc2_core_foundation::{CFRetained, CGRect};
use objc2_core_graphics::{CGDataProvider, CGImage};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSRange};
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizedText, VNRectangleObservation,
    VNRequest, VNRequestTextRecognitionLevel,
};

use crate::geometry::Rect;

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
/// Capture scale: 2 px per point keeps 11 pt text readable for Vision.
const SCALE: f64 = 2.0;

/// Whether Tells may capture the screen. Never prompts.
pub fn screen_capture_allowed() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

/// Show macOS's Screen Recording prompt (once per app; afterwards the
/// user has to flip the switch in System Settings).
pub fn request_screen_capture() -> bool {
    objc2_core_graphics::CGRequestScreenCaptureAccess()
}

/// One recognised line.
pub struct Line {
    /// Owns the text and answers per-range bounding boxes.
    text: Retained<VNRecognizedText>,
    /// Normalised box in the image (origin bottom-left).
    bbox: Rect,
}

impl Line {
    pub fn string(&self) -> String {
        self.text.string().to_string()
    }

    /// Normalised box of a UTF-16 range of this line, if Vision knows it.
    pub fn range_box(&self, start: usize, len: usize) -> Option<Rect> {
        // The observation comes back autoreleased: drain it here.
        objc2::rc::autoreleasepool(|_| {
            let mut err: *mut NSError = std::ptr::null_mut();
            let range = NSRange::new(start, len);
            let obs: *mut VNRectangleObservation =
                unsafe { msg_send![&*self.text, boundingBoxForRange: range, error: &mut err] };
            let obs = unsafe { obs.as_ref() }?;
            Some(from_cg(unsafe { obs.boundingBox() }))
        })
    }

    pub fn bbox(&self) -> Rect {
        self.bbox
    }
}

/// Recognised lines of one window frame plus what's needed to map them
/// back to screen coordinates.
pub struct Page {
    pub lines: Vec<Line>,
    /// Window frame in AX (top-left origin) coordinates.
    pub window: Rect,
    pub capture_ms: f64,
    pub ocr_ms: f64,
}

impl Page {
    /// Normalised image box to AX global coordinates.
    pub fn to_screen(&self, b: Rect) -> Rect {
        to_screen(b, self.window)
    }
}

/// Normalised (bottom-left origin) box within a window to AX global.
pub fn to_screen(b: Rect, window: Rect) -> Rect {
    Rect::new(
        window.x + b.x * window.w,
        window.y + (1.0 - b.y - b.h) * window.h,
        b.w * window.w,
        b.h * window.h,
    )
}

struct SendPtr<T>(T);
unsafe impl<T> Send for SendPtr<T> {}

/// Capture the on-screen window of `pid` whose frame matches `window` (AX
/// coordinates) and run text recognition on it.
/// A zero-sized `window` means "the app's largest on-screen window", for
/// apps too busy to tell us their window over accessibility (Keynote).
pub fn read_window(pid: i32, window: Rect) -> Result<Page, &'static str> {
    // Vision and ScreenCaptureKit hand back autoreleased objects (image
    // buffers among them). Called from a plain thread there is no pool to
    // drain them, so each read's ~20 MB stayed until the process exited.
    objc2::rc::autoreleasepool(|_| read_window_in_pool(pid, window))
}

fn read_window_in_pool(pid: i32, window: Rect) -> Result<Page, &'static str> {
    let t0 = Instant::now();
    let sc_window = find_window(pid, window)?;
    let window = from_cg(unsafe { sc_window.frame() });
    let image = capture(&sc_window, window, SCALE)?;
    let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let lines = recognise(&image)?;
    drop(image);
    Ok(Page {
        lines,
        window,
        capture_ms,
        ocr_ms: t1.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Thumbnail width for change detection, in pixels.
const THUMB_W: f64 = 96.0;

/// A tiny grayscale picture of the app's front window, to notice that its
/// content moved or redrew without the app saying so. Nothing is kept but
/// these ~100x60 brightness values, compared and dropped.
pub struct Thumb {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Thumb {
    /// Share of cells whose brightness changed noticeably (0..1). A
    /// different size counts as all changed.
    pub fn changed(&self, o: &Thumb) -> f64 {
        if self.w != o.w || self.h != o.h || self.px.is_empty() {
            return 1.0;
        }
        let n = self
            .px
            .iter()
            .zip(&o.px)
            .filter(|(a, b)| a.abs_diff(**b) > 24)
            .count();
        n as f64 / self.px.len() as f64
    }
}

/// Capture the app's front window at thumbnail size.
pub fn window_thumb(pid: i32) -> Option<Thumb> {
    // See `read_window`: drain what the capture autoreleases.
    objc2::rc::autoreleasepool(|_| window_thumb_in_pool(pid))
}

fn window_thumb_in_pool(pid: i32) -> Option<Thumb> {
    let sc_window = find_window(pid, Rect::new(0.0, 0.0, 0.0, 0.0)).ok()?;
    let frame = from_cg(unsafe { sc_window.frame() });
    if frame.w < 1.0 || frame.h < 1.0 {
        return None;
    }
    let scale = THUMB_W / frame.w;
    let image = capture(&sc_window, frame, scale).ok()?;
    let w = CGImage::width(Some(&image));
    let h = CGImage::height(Some(&image));
    let row = CGImage::bytes_per_row(Some(&image));
    let bpp = CGImage::bits_per_pixel(Some(&image)) / 8;
    let data = CGDataProvider::data(CGImage::data_provider(Some(&image)).as_deref())?;
    let bytes = data.to_vec();
    if bpp < 3 || w == 0 || h == 0 {
        return None;
    }
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let i = y * row + x * bpp;
            let c = bytes.get(i..i + 3)?;
            px.push(((c[0] as u16 + c[1] as u16 + c[2] as u16) / 3) as u8);
        }
    }
    Some(Thumb { w, h, px })
}

fn find_window(pid: i32, frame: Rect) -> Result<Retained<SCWindow>, &'static str> {
    let (tx, rx) = mpsc::sync_channel::<SendPtr<Option<Retained<SCShareableContent>>>>(1);
    let block = block2::RcBlock::new(
        move |content: *mut SCShareableContent, _err: *mut NSError| {
            let c = unsafe { Retained::retain(content) };
            let _ = tx.try_send(SendPtr(c));
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &block,
        )
    };
    let content = rx
        .recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| "shareable content timeout")?
        .0;
    let content = content.ok_or("no shareable content (Screen Recording off?)")?;
    let windows = unsafe { content.windows() };
    if frame.w <= 0.0 {
        // The app's front window: CGWindowList is ordered front to back,
        // unlike ScreenCaptureKit's list (picking by size grabbed a deck
        // behind the visible one).
        let id = front_window_id(pid).ok_or("no front window")?;
        return windows
            .iter()
            .find(|w| unsafe { w.windowID() } == id)
            .ok_or("window not found");
    }
    windows
        .iter()
        .find(|w| {
            let app_pid = unsafe { w.owningApplication() }.map(|a| unsafe { a.processID() });
            let f = from_cg(unsafe { w.frame() });
            app_pid == Some(pid)
                && unsafe { w.windowLayer() } == 0
                && (f.x - frame.x).abs() < 4.0
                && (f.y - frame.y).abs() < 4.0
                && (f.w - frame.w).abs() < 4.0
                && (f.h - frame.h).abs() < 4.0
        })
        .ok_or("window not found")
}

/// Window number of `pid`'s frontmost normal (layer 0) on-screen window.
pub fn front_window_id(pid: i32) -> Option<u32> {
    use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType};
    use objc2_core_graphics::{
        kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID, CGWindowListCopyWindowInfo,
        CGWindowListOption,
    };
    let list = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    )?;
    let num = |d: &CFDictionary, k: &CFString| -> Option<i64> {
        let v =
            unsafe { d.value(k as *const CFString as *const std::ffi::c_void) } as *const CFType;
        unsafe { v.as_ref() }?.downcast_ref::<CFNumber>()?.as_i64()
    };
    let rows: Vec<(i64, i64, i64)> = (0..list.count())
        .filter_map(|i| {
            let d = unsafe { (list.value_at_index(i) as *const CFDictionary).as_ref() }?;
            Some((
                num(d, unsafe { kCGWindowOwnerPID })?,
                num(d, unsafe { kCGWindowLayer })?,
                num(d, unsafe { kCGWindowNumber })?,
            ))
        })
        .collect();
    pick_front(&rows, pid as i64).map(|id| id as u32)
}

/// Frames (AX coordinates) of on-screen windows in front of the target
/// window (`pid`'s window whose frame matches `target`, else its first
/// normal window): menus, popovers (including the app's own), other apps'
/// windows. `skip_pid` (Tells itself) counts only for its ordinary windows
/// (settings), not its floating panels. Empty if the target
/// isn't on screen.
pub fn windows_above(pid: i32, target: Option<Rect>, skip_pid: i32) -> Vec<Rect> {
    use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType};
    use objc2_core_graphics::{
        kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
        CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    };
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return Vec::new();
    };
    let get = |d: &CFDictionary, k: &CFString| -> Option<*const CFType> {
        let v =
            unsafe { d.value(k as *const CFString as *const std::ffi::c_void) } as *const CFType;
        (!v.is_null()).then_some(v)
    };
    let num = |d: &CFDictionary, k: &CFString| -> Option<f64> {
        unsafe { get(d, k)?.as_ref() }?
            .downcast_ref::<CFNumber>()?
            .as_f64()
    };
    let mut out = Vec::new();
    for i in 0..list.count() {
        let Some(d) = (unsafe { (list.value_at_index(i) as *const CFDictionary).as_ref() }) else {
            continue;
        };
        let (Some(owner), Some(layer)) = (
            num(d, unsafe { kCGWindowOwnerPID }),
            num(d, unsafe { kCGWindowLayer }),
        ) else {
            continue;
        };
        let Some(b) = get(d, unsafe { kCGWindowBounds }) else {
            continue;
        };
        let mut cg = CGRect::default();
        let dict = unsafe { &*(b as *const CFDictionary) };
        if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(dict), &mut cg) } {
            continue;
        }
        let r = from_cg(cg);
        if owner as i32 == pid && layer == 0.0 && target.is_none_or_close(&r) {
            // Reached the target window: everything after it is behind.
            return out;
        }
        // Skip our own panels, invisible windows, and the Dock (layer 20:
        // its window spans the whole screen but only draws at the edge),
        // the menu bar and status items (24, 25). Floating panels and
        // system dialogs (a permission prompt is a modal panel, layer 8)
        // do cover what's behind them.
        // Tells' own overlay, chip and cards float (layer above 0); its
        // settings window is an ordinary window and covers like any other.
        if (owner as i32 == skip_pid && layer != 0.0)
            || num(d, unsafe { kCGWindowAlpha }).is_some_and(|a| a < 0.05)
            || layer == 20.0
            || layer == 24.0
            || layer == 25.0
            || layer < 0.0
        {
            continue;
        }
        // Another app's window covering (nearly) all of the target can't be
        // opaque, or the user couldn't see what they're reading: it's a
        // transparent overlay (assistant bars, screen tools). Ignore it, or
        // it would hide every underline.
        if owner as i32 != pid && target.is_some_and(|t| covers(&r, &t)) {
            continue;
        }
        out.push(r);
    }
    Vec::new()
}

/// Does `a` cover at least 90% of `b`?
fn covers(a: &Rect, b: &Rect) -> bool {
    let w = a.max_x().min(b.max_x()) - a.x.max(b.x);
    let h = a.max_y().min(b.max_y()) - a.y.max(b.y);
    w > 0.0 && h > 0.0 && w * h >= 0.9 * b.w * b.h
}

trait CloseTo {
    fn is_none_or_close(&self, r: &Rect) -> bool;
}

impl CloseTo for Option<Rect> {
    fn is_none_or_close(&self, r: &Rect) -> bool {
        match self {
            None => true,
            Some(t) => {
                (t.x - r.x).abs() < 4.0
                    && (t.y - r.y).abs() < 4.0
                    && (t.w - r.w).abs() < 4.0
                    && (t.h - r.h).abs() < 4.0
            }
        }
    }
}

/// First (frontmost) row for `pid` on layer 0; rows are (pid, layer, id)
/// in front-to-back order.
fn pick_front(rows: &[(i64, i64, i64)], pid: i64) -> Option<i64> {
    rows.iter()
        .find(|(p, layer, _)| *p == pid && *layer == 0)
        .map(|r| r.2)
}

fn capture(w: &SCWindow, frame: Rect, scale: f64) -> Result<CFRetained<CGImage>, &'static str> {
    let filter =
        unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), w) };
    let config = unsafe { SCStreamConfiguration::new() };
    unsafe {
        config.setWidth(((frame.w * scale) as usize).max(1));
        config.setHeight(((frame.h * scale) as usize).max(1));
        config.setShowsCursor(false);
    }
    let (tx, rx) = mpsc::sync_channel::<SendPtr<Option<CFRetained<CGImage>>>>(1);
    let block = block2::RcBlock::new(move |img: *mut CGImage, _err: *mut NSError| {
        let img = std::ptr::NonNull::new(img).map(|p| unsafe { CFRetained::retain(p) });
        let _ = tx.try_send(SendPtr(img));
    });
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&block),
        )
    };
    let img = rx
        .recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| "capture timeout")?
        .0;
    img.ok_or("capture failed")
}

fn recognise(image: &CGImage) -> Result<Vec<Line>, &'static str> {
    let req = VNRecognizeTextRequest::new();
    req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    req.setUsesLanguageCorrection(false);
    let opts: Retained<NSDictionary<objc2_vision::VNImageOption, AnyObject>> = NSDictionary::new();
    let handler = unsafe {
        VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), image, &opts)
    };
    let reqs: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[&**req]);
    handler
        .performRequests_error(&reqs)
        .map_err(|_| "vision failed")?;
    let mut lines = Vec::new();
    for obs in req.results().ok_or("no results")?.iter() {
        let Some(text) = obs.topCandidates(1).firstObject() else {
            continue;
        };
        let bbox = from_cg(unsafe { obs.boundingBox() });
        lines.push(Line { text, bbox });
    }
    Ok(lines)
}

fn from_cg(r: CGRect) -> Rect {
    Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
}

/// Group lines into paragraphs: indices into `lines`, top to bottom. A new
/// paragraph starts at a vertical gap wider than ~0.8 line heights or when
/// the line starts far to the left/right of the previous one's start.
pub fn paragraphs(lines: &[Rect]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    // Normalised boxes have origin bottom-left: higher y is nearer the top.
    order.sort_by(|&a, &b| {
        let (ra, rb) = (lines[a], lines[b]);
        rb.max_y()
            .total_cmp(&ra.max_y())
            .then(ra.x.total_cmp(&rb.x))
    });
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let r = lines[i];
        // Columns (a sidebar next to the page) interleave in this order, so
        // look for the paragraph whose last line sits right above this one.
        let joins = |p: &Vec<usize>| {
            let prev = lines[*p.last().expect("paragraphs are never empty")];
            let gap = prev.y - r.max_y();
            let h = prev.h.min(r.h);
            gap >= -h * 0.5 && gap < h * 0.8 && (r.x - prev.x).abs() < h * 3.0
        };
        match out.iter_mut().rev().take(8).find(|p| joins(p)) {
            Some(p) => p.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalised_boxes_map_to_screen() {
        let win = Rect::new(100.0, 50.0, 1000.0, 800.0);
        // Bottom-left quarter of the window.
        let r = to_screen(Rect::new(0.0, 0.0, 0.5, 0.5), win);
        assert_eq!(r, Rect::new(100.0, 450.0, 500.0, 400.0));
        let r = to_screen(Rect::new(0.1, 0.9, 0.2, 0.05), win);
        assert!((r.y - 90.0).abs() < 1e-9 && (r.x - 200.0).abs() < 1e-9);
    }

    #[test]
    fn picks_the_frontmost_normal_window_of_the_app() {
        // (pid, layer, window id), front to back: a menu bar item, another
        // app, then two windows of pid 7.
        let rows = [(7, 25, 1), (3, 0, 2), (7, 0, 10), (7, 0, 11)];
        assert_eq!(pick_front(&rows, 7), Some(10));
        assert_eq!(pick_front(&rows, 9), None);
    }

    #[test]
    fn lines_group_into_paragraphs() {
        let h = 0.02;
        let lines = [
            Rect::new(0.1, 0.90, 0.6, h),  // para 1 line 1
            Rect::new(0.1, 0.875, 0.5, h), // para 1 line 2 (small gap)
            Rect::new(0.1, 0.80, 0.6, h),  // para 2 (big gap)
            Rect::new(0.7, 0.95, 0.1, h),  // toolbar text, far right, top
        ];
        let p = paragraphs(&lines);
        assert_eq!(p, vec![vec![3], vec![0, 1], vec![2]]);
    }

    #[test]
    fn sidebar_lines_do_not_split_paragraphs() {
        let h = 0.02;
        let lines = [
            Rect::new(0.3, 0.80, 0.6, h),  // page line 1
            Rect::new(0.02, 0.79, 0.2, h), // sidebar, between in y order
            Rect::new(0.3, 0.775, 0.3, h), // page line 2
        ];
        assert_eq!(paragraphs(&lines), vec![vec![0, 2], vec![1]]);
    }
}
