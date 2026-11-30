//! Reads the visible text of the foreground window over UI Automation, or
//! by screenshot + OCR.
//!
//! The window's control view is walked breadth first (node and time
//! budgets), pruned to what is on screen. Elements with a text pattern
//! (documents such as a browser page or a Word document, and edit fields)
//! are read through their visible ranges; a document's text is split into
//! one paragraph per line break, an edit field is read whole. Plain text
//! labels are read from their names. Password fields are never read.
//!
//! Only numbers are kept between scans (element handles, rects, UTF-16
//! offsets); text lives in the returned snapshots alone.

use std::ops::Range;
use std::time::{Duration, Instant};

use slop_engine::Redacted;
use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::UI::Accessibility::*;

use super::ocr::{self, Ocr, Page};
use super::win;
use crate::geometry::{hard_break, Rect};
use crate::{TextSnapshot, TextSource};

/// Walk budget per scan.
const MAX_NODES: usize = 1500;
const MAX_WALK: Duration = Duration::from_millis(150);
const MAX_DEPTH: usize = 40;
/// Longest text read from one range (UTF-16 units), and in total.
const MAX_CHARS: i32 = 200_000;
const MAX_TOTAL_BYTES: usize = 400_000;
/// How long one UI Automation call may take before it is given up, so a
/// hung app can't stall the reader.
const CALL_TIMEOUT_MS: u32 = 1000;
/// Asking for the visible text taking longer than this, in this many full
/// reads in a row, switches an app to screenshot reading. Chromium needs
/// ~0.6 s on a long Electron chat; a Chrome page ~0.1 s.
const SLOW_CALL: Duration = Duration::from_millis(300);
const SLOW_STRIKES: u32 = 2;

/// Window titles of web apps that draw text on a canvas, where only OCR
/// finds positions.
const CANVAS_TITLES: &[&str] = &[" - Google Docs", " - Google Slides"];
/// Window titles of web decks, scored as a whole like a slide deck.
const DECK_TITLES: &[&str] = &[" - Google Slides"];
/// Apps that show another computer's screen (Remote Desktop, Windows App,
/// Hyper-V, Citrix, VNC, ...): their windows have no UI Automation text, only
/// pixels, so they are read by screenshot unless the user picks otherwise.
const REMOTE_DISPLAY_APPS: &[&str] = &[
    "msrdc.exe",
    "mstsc.exe",
    "windowsapp.exe",
    "vmconnect.exe",
    "cdviewer.exe",
    "wfica32.exe",
    "vncviewer.exe",
    "rustdesk.exe",
    "anydesk.exe",
    "teamviewer.exe",
    "parsecd.exe",
];

/// `app_id` (an exe name) shows a remote screen.
fn remote_display(app_id: &str) -> bool {
    let exe = app_id.rsplit(['\\', '/']).next().unwrap_or(app_id);
    REMOTE_DISPLAY_APPS.iter().any(|a| exe.eq_ignore_ascii_case(a))
}

/// Subtrees that never hold prose worth scanning.
fn skipped(ct: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_MenuBarControlTypeId,
        UIA_MenuControlTypeId,
        UIA_MenuItemControlTypeId,
        UIA_ToolBarControlTypeId,
        UIA_ScrollBarControlTypeId,
        UIA_ImageControlTypeId,
        UIA_ButtonControlTypeId,
        UIA_CheckBoxControlTypeId,
        UIA_RadioButtonControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_SliderControlTypeId,
        UIA_ProgressBarControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_SplitButtonControlTypeId,
        UIA_TitleBarControlTypeId,
        UIA_ThumbControlTypeId,
        UIA_StatusBarControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_SeparatorControlTypeId,
    ]
    .contains(&ct)
}

fn deck_title(title: &str) -> Option<&str> {
    DECK_TITLES
        .iter()
        .find_map(|m| title.find(m).map(|i| &title[..i + m.len()]))
}

/// Counters from the last read, safe to log.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub nodes: usize,
    pub fields: usize,
    pub blocks: usize,
    pub pieces: usize,
    pub cut_short: bool,
    pub walk_ms: f64,
    pub bytes: usize,
    /// Re-read the text elements found by the last walk instead of walking.
    pub cached: bool,
    /// Read by screenshot + OCR.
    pub by_screenshot: bool,
    /// This read found the app too slow and switched it to screenshots.
    pub switched_to_ocr: bool,
    /// The foreground window couldn't be read at all.
    pub window_failed: bool,
    /// Never set on Windows (every walk finishes in one pass).
    pub continued: bool,
    /// OCR pass: capture ms, recognition ms, lines.
    pub ocr: Option<(f64, f64, usize)>,
    pub ocr_fail: Option<&'static str>,
    /// Never set on Windows: screen capture needs no permission.
    pub needs_screen_capture: bool,
    /// The browser extension draws this window's underlines itself.
    pub covered: bool,
    /// Every text field was read through the visible ranges kept from an
    /// earlier read (an edit-only rescan), not asked for them again.
    pub ranges_reused: bool,
}

/// How a provider counts characters when moving a text range: UTF-16
/// units or Unicode scalar values, with CR LF as one or two.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Count {
    U16,
    U16Crlf,
    Scalar,
    ScalarCrlf,
}

const COUNTS: [Count; 4] = [Count::U16, Count::U16Crlf, Count::Scalar, Count::ScalarCrlf];

/// One visible text range of a text-pattern element.
struct Visible {
    range: IUIAutomationTextRange,
    /// UTF-16 offsets (in the range's text) of each CR that starts a CR LF,
    /// and of each surrogate pair: numbers only, never the text.
    crlf: Vec<usize>,
    astral: Vec<usize>,
    /// How this provider counts characters, once a span has confirmed it.
    count: Option<Count>,
    /// Spans tried without finding a counting that matches.
    misses: u32,
}

impl Visible {
    fn moves(&self, c: Count, at16: usize) -> i32 {
        let before = |v: &Vec<usize>| v.partition_point(|&o| o < at16);
        let n = match c {
            Count::U16 => at16,
            Count::U16Crlf => at16 - before(&self.crlf),
            Count::Scalar => at16 - before(&self.astral),
            Count::ScalarCrlf => at16 - before(&self.crlf) - before(&self.astral),
        };
        n as i32
    }
}

/// One run of a paragraph's text that lies in one visible range.
struct Piece {
    /// Index into `vis`, and the run's UTF-16 offset in that range's text.
    vis: usize,
    base16: usize,
    /// UTF-16 offsets of this run in the paragraph's text.
    u: Range<usize>,
}

enum Target {
    /// A paragraph of a document (browsers report one visible range per
    /// screen line, so a paragraph can span several), or a whole field.
    Range {
        pieces: Vec<Piece>,
        clip: Rect,
        field: bool,
    },
    /// A text label read from its name: only its frame is known.
    Label {
        rect: Rect,
        clip: Rect,
        len16: usize,
    },
    /// A paragraph of OCR lines: (index into the page's lines, UTF-16
    /// range of that line in the paragraph text).
    Ocr { lines: Vec<(usize, Range<usize>)> },
}

/// A text-pattern element found by the last walk.
struct Field {
    el: IUIAutomationElement,
    pattern: IUIAutomationTextPattern,
    clip: Rect,
    /// A document: split into paragraphs. Otherwise an edit field.
    document: bool,
    /// Its visible ranges from the last full read, each with whether it
    /// starts a paragraph (asked only when needed). Kept until the next walk:
    /// see [`WinTextSource::read_found`].
    ranges: Option<Vec<(IUIAutomationTextRange, Option<bool>)>>,
}

/// The visible ranges of a text pattern, in order.
fn visible_ranges(
    p: &IUIAutomationTextPattern,
) -> Option<Vec<(IUIAutomationTextRange, Option<bool>)>> {
    unsafe {
        let ranges = p.GetVisibleRanges().ok()?;
        let n = ranges.Length().unwrap_or(0);
        Some(
            (0..n)
                .filter_map(|i| ranges.GetElement(i).ok())
                .map(|r| (r, None))
                .collect(),
        )
    }
}

struct Label {
    el: IUIAutomationElement,
    rect: Rect,
    clip: Rect,
}

struct Uia {
    ua: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    view: IUIAutomationCondition,
}

impl Uia {
    fn new() -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ua: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
                .ok()?;
            if let Ok(ua2) = ua.cast::<IUIAutomation2>() {
                let _ = ua2.SetConnectionTimeout(CALL_TIMEOUT_MS);
                let _ = ua2.SetTransactionTimeout(CALL_TIMEOUT_MS);
            }
            let cache = ua.CreateCacheRequest().ok()?;
            for p in [
                UIA_ControlTypePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_NamePropertyId,
                UIA_IsTextPatternAvailablePropertyId,
            ] {
                cache.AddProperty(p).ok()?;
            }
            let view = ua.ControlViewCondition().ok()?;
            Some(Self { ua, cache, view })
        }
    }
}

/// Longest text box (UTF-16 units) checked as a draft.
const MAX_DRAFT_CHARS: i32 = 40_000;

/// The text box being typed in; see [`WinTextSource::draft_box`].
pub struct DraftBox {
    /// Screen pixels, cut to the window.
    pub frame: Rect,
    pub text: Option<Redacted>,
    /// The focused element's UI Automation runtime id, to tell one box
    /// from another.
    pub element: Vec<i32>,
    /// The caret, when the app reports where it is (same coordinates).
    pub caret: Option<Rect>,
}

/// The ints of a runtime id.
fn runtime_id(el: &IUIAutomationElement) -> Vec<i32> {
    let mut out = Vec::new();
    unsafe {
        let Ok(sa) = el.GetRuntimeId() else { return out };
        if sa.is_null() {
            return out;
        }
        let sa: *const SAFEARRAY = sa;
        if let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(sa, 1), SafeArrayGetUBound(sa, 1)) {
            let n = (hi - lo + 1).max(0) as usize;
            let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
            if n > 0 && SafeArrayAccessData(sa, &mut data).is_ok() && !data.is_null() {
                out.extend_from_slice(std::slice::from_raw_parts(data as *const i32, n));
                let _ = SafeArrayUnaccessData(sa);
            }
        }
        let _ = SafeArrayDestroy(sa);
    }
    out
}

/// Where the caret is in a text pattern: its range (TextPattern2), else
/// the selection's end; widened by one character when it's empty so the
/// provider gives it a rect.
fn caret_of(p: &IUIAutomationTextPattern) -> Option<Rect> {
    unsafe {
        let range = match p.cast::<IUIAutomationTextPattern2>() {
            Ok(p2) => {
                let mut active = windows::core::BOOL(0);
                p2.GetCaretRange(&mut active).ok()
            }
            Err(_) => None,
        }
        .or_else(|| {
            let sel = p.GetSelection().ok()?;
            if sel.Length().ok()? < 1 {
                return None;
            }
            sel.GetElement(0).ok()
        })?;
        let rects = range_rects(&range);
        if let Some(r) = rects.last() {
            return Some(Rect::new(r.max_x() - 1.0, r.y, 1.0, r.h));
        }
        let wide = range.Clone().ok()?;
        let _ = wide.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1);
        if let Some(r) = range_rects(&wide).last() {
            return Some(Rect::new(r.max_x(), r.y, 1.0, r.h));
        }
        let _ = range.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, 1);
        range_rects(&range).first().map(|r| Rect::new(r.x, r.y, 1.0, r.h))
    }
}

/// The Win32 caret of the front window's thread (classic edit controls),
/// in screen pixels.
fn win32_caret(hwnd: HWND) -> Option<Rect> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO};
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, None);
        let mut gi = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(tid, &mut gi).ok()?;
        if gi.hwndCaret.is_invalid() {
            return None;
        }
        let r = gi.rcCaret;
        let mut p = POINT { x: r.left, y: r.top };
        let _ = ClientToScreen(gi.hwndCaret, &mut p);
        let h = (r.bottom - r.top) as f64;
        (h > 0.0).then(|| Rect::new(p.x as f64, p.y as f64, 1.0, h))
    }
}

pub struct WinTextSource {
    uia: Option<Uia>,
    uia_failed: bool,
    own_pid: u32,
    pid: Option<i32>,
    hwnd: Option<u32>,
    window: Option<Rect>,
    fields: Vec<Field>,
    labels: Vec<Label>,
    vis: Vec<Visible>,
    targets: Vec<Target>,
    page: Option<Page>,
    ocr: Ocr,
    /// The element list must be rebuilt before the next read.
    stale: bool,
    /// ...and only the structure changed: a field found again (same
    /// element, same place) keeps its visible ranges.
    keep_ranges: bool,
    /// Reading method chosen for the front app: `Some(true)` screenshot,
    /// `Some(false)` UI Automation, `None` automatic.
    forced: Option<bool>,
    /// The front app shows a remote screen: read it by screenshot when
    /// `forced` is `None`.
    remote: bool,
    /// Apps (pids) whose visible text takes too long to ask for: read by
    /// screenshot when `forced` is `None` (see `SLOW_CALL`).
    slow_apps: std::collections::HashSet<i32>,
    /// Full reads in a row with a slow call.
    slow_strikes: u32,
    /// The Tells browser extension is active in this browser: leave web
    /// pages to it (except canvas pages like Google Docs, which need OCR).
    extension_covers: bool,
    web_deck: Option<String>,
    /// Dev tools: read this window instead of the foreground one.
    pinned: Option<u32>,
    pub stats: Stats,
}

impl Default for WinTextSource {
    fn default() -> Self {
        Self::new()
    }
}

fn bool_prop(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    unsafe { el.GetCachedPropertyValue(id) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

fn intersect(a: &Rect, b: &Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let r = Rect::new(
        x,
        y,
        a.max_x().min(b.max_x()) - x,
        a.max_y().min(b.max_y()) - y,
    );
    (!r.is_empty()).then_some(r)
}

/// A text line counts as visible when its whole height is inside the clip
/// (half-hidden lines at a scroll edge get no underline) and it overlaps
/// horizontally.
fn shows_in(r: &Rect, clip: &Rect) -> bool {
    !r.is_empty()
        && r.y >= clip.y - 1.0
        && r.max_y() <= clip.max_y() + 1.0
        && r.x < clip.max_x()
        && r.max_x() > clip.x
}

/// Line rects of a text range (screen pixels).
fn range_rects(r: &IUIAutomationTextRange) -> Vec<Rect> {
    let mut out = Vec::new();
    unsafe {
        let Ok(sa) = r.GetBoundingRectangles() else {
            return out;
        };
        if sa.is_null() {
            return out;
        }
        let sa: *const SAFEARRAY = sa;
        if let (Ok(lo), Ok(hi)) = (SafeArrayGetLBound(sa, 1), SafeArrayGetUBound(sa, 1)) {
            let n = (hi - lo + 1).max(0) as usize;
            let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
            if n >= 4 && SafeArrayAccessData(sa, &mut data).is_ok() && !data.is_null() {
                let v = std::slice::from_raw_parts(data as *const f64, n);
                for q in v.chunks_exact(4) {
                    let rect = Rect::new(q[0], q[1], q[2], q[3]);
                    if !rect.is_empty() {
                        out.push(rect);
                    }
                }
                let _ = SafeArrayUnaccessData(sa);
            }
        }
        let _ = SafeArrayDestroy(sa);
    }
    out
}

/// Same-length cleanup of provider text for the rule engine: CR LF becomes
/// space LF and a lone CR, vertical tab or paragraph separator becomes LF,
/// so UTF-16 offsets stay those of the provider's text.
fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' if it.peek() == Some(&'\n') => out.push(' '),
            '\r' | '\u{b}' | '\u{2028}' | '\u{2029}' => out.push('\n'),
            // U+FFFC stands in for embedded objects (images, links' icons).
            '\u{fffc}' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Byte offset of a UTF-16 offset in `s`.
#[cfg(test)]
fn utf16_to_byte(s: &str, u: usize) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= u {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}

impl WinTextSource {
    pub fn new() -> Self {
        Self {
            uia: None,
            uia_failed: false,
            own_pid: std::process::id(),
            pid: None,
            hwnd: None,
            window: None,
            fields: Vec::new(),
            labels: Vec::new(),
            vis: Vec::new(),
            targets: Vec::new(),
            page: None,
            ocr: Ocr::default(),
            stale: true,
            keep_ranges: false,
            forced: None,
            remote: false,
            slow_apps: Default::default(),
            slow_strikes: 0,
            extension_covers: false,
            web_deck: None,
            pinned: None,
            stats: Stats::default(),
        }
    }

    fn uia(&mut self) -> Option<&Uia> {
        if self.uia.is_none() && !self.uia_failed {
            self.uia = Uia::new();
            self.uia_failed = self.uia.is_none();
        }
        self.uia.as_ref()
    }

    /// Dev tools: read window id (and its app) whether or not it is in front.
    pub fn pin_window(&mut self, id: u32) {
        self.pinned = Some(id);
        self.pid = Some(win::window_pid(win::hwnd_from_id(id)) as i32);
        self.stale = true;
    }

    /// The foreground app changed.
    pub fn set_app(&mut self, pid: i32, app_id: &str) {
        if self.pid != Some(pid) {
            self.forced = None;
        }
        self.remote = remote_display(app_id);
        self.slow_strikes = 0;
        self.pid = Some(pid);
        self.stale = true;
    }

    /// Force a reading method for the front app: `Some(true)` screenshot,
    /// `Some(false)` UI Automation, `None` automatic.
    pub fn set_forced(&mut self, forced: Option<bool>) {
        if self.forced != forced {
            self.forced = forced;
            self.stale = true;
        }
    }

    /// Is `target` what's on top at this screen point? Answers by window:
    /// another top-level window there means something covers the text.
    pub fn text_on_top(&self, target: usize, x: f64, y: f64) -> Option<bool> {
        if matches!(self.targets.get(target)?, Target::Ocr { .. }) {
            return None;
        }
        let front = self.hwnd?;
        let at = win::root_at(x, y)?;
        Some(win::hwnd_id(at) == front)
    }

    /// The Mac overlay keeps marks out from under windows in front by
    /// itself; Windows clips them at scan time only.
    pub fn front_window(&self) -> Option<(i32, Option<Rect>)> {
        None
    }

    /// Windows in front of the read window (menus, popups, other apps).
    pub fn windows_above(&self) -> Vec<Rect> {
        match self.hwnd {
            Some(h) => win::windows_above(win::hwnd_from_id(h), self.own_pid),
            None => Vec::new(),
        }
    }

    /// Content movement is reported by WinEvents on Windows; nothing to poll.
    pub fn positions_moved(&self, _marked: &std::collections::HashSet<usize>) -> (bool, bool) {
        (false, false)
    }

    pub fn walk_pending(&self) -> bool {
        false
    }

    /// The front window's title when it shows a web deck such as Google
    /// Slides, else `None`.
    pub fn web_deck(&self) -> Option<&str> {
        self.web_deck.as_deref()
    }

    /// Visible area holding a text element (`None` for screenshot reads).
    pub fn target_clip(&self, target: usize) -> Option<Rect> {
        match self.targets.get(target)? {
            Target::Range { clip, .. } | Target::Label { clip, .. } => Some(*clip),
            Target::Ocr { .. } => None,
        }
    }

    /// Where a paragraph sits on screen and the height of its shortest
    /// line, to group paragraphs into messages. `None` for edit fields.
    pub fn text_place(&self, target: usize) -> Option<(Rect, f64)> {
        let lines: Vec<Rect> = match self.targets.get(target)? {
            Target::Ocr { lines } => {
                let page = self.page.as_ref()?;
                lines
                    .iter()
                    .filter_map(|(li, _)| page.lines.get(*li).map(|l| page.to_screen(l.bbox)))
                    .collect()
            }
            Target::Label { rect, .. } => vec![*rect],
            Target::Range {
                pieces,
                field: false,
                ..
            } => pieces
                .iter()
                .filter_map(|p| {
                    let v = self.vis.get(p.vis)?;
                    let c = v.count.unwrap_or(Count::U16);
                    let n = p.u.end - p.u.start;
                    self.sub_range(v, c, p.base16, p.base16 + n)
                })
                .flat_map(|r| range_rects(&r))
                .collect(),
            Target::Range { .. } => return None,
        };
        let h = lines.iter().map(|r| r.h).fold(f64::MAX, f64::min);
        let u = lines.into_iter().reduce(|a, b| a.union(&b))?;
        Some((u, h))
    }

    /// Screen rect of an OCR'd paragraph (screenshot reads only).
    pub fn ocr_place(&self, target: usize) -> Option<Rect> {
        match self.targets.get(target)? {
            Target::Ocr { .. } => self.text_place(target).map(|p| p.0),
            _ => None,
        }
    }

    /// Whether a paragraph of a web deck is off the slide (speaker notes).
    /// Web decks are read whole on Windows, so never.
    pub fn off_slide(&self, _target: usize) -> bool {
        false
    }

    /// Whether any of a paragraph's text is drawn on screen. UI Automation
    /// reads only visible ranges and on-screen elements, so always.
    pub fn on_screen(&mut self, _target: usize) -> bool {
        true
    }

    pub fn set_extension_covers(&mut self, on: bool) {
        if on != self.extension_covers {
            self.extension_covers = on;
            self.stale = true;
        }
    }

    /// Focus, layout or structure changed: walk the window again next time.
    pub fn invalidate(&mut self) {
        self.stale = true;
        self.keep_ranges = false;
    }

    /// Elements came or went (a message added, a panel shown) but nothing
    /// scrolled or moved: walk again, keeping the visible ranges of a text
    /// field found again in the same place (see [`Self::read_found`]).
    pub fn invalidate_structure(&mut self) {
        if !self.stale {
            self.keep_ranges = true;
        }
        self.stale = true;
    }

    /// The text box the user is typing in, for "Check my drafts": the
    /// focused element of the front app when it's an edit field or an
    /// editable document (a Word page, a rich compose box; not a web
    /// page, which is read-only). Its frame is cut to the window. `text`
    /// is the whole box when UI Automation gives it; `None` when it
    /// doesn't (the worker then reads the screenshot inside the box).
    /// Password fields are never read.
    pub fn draft_box(&self) -> Option<DraftBox> {
        let pid = self.pid?;
        if pid as u32 == self.own_pid {
            return None;
        }
        let u = self.uia.as_ref()?;
        unsafe {
            let el = u.ua.GetFocusedElement().ok()?;
            if el.CurrentProcessId().ok()? != pid {
                return None;
            }
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return None;
            }
            let ct = el.CurrentControlType().ok()?;
            let pattern = el
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok();
            if ct == UIA_DocumentControlTypeId {
                // A document only when it can be typed in.
                let p = pattern.as_ref()?;
                let range = p.DocumentRange().ok()?;
                let ro = range.GetAttributeValue(UIA_IsReadOnlyAttributeId).ok()?;
                if bool::try_from(&ro).unwrap_or(true) {
                    return None;
                }
            } else if ct != UIA_EditControlTypeId {
                return None;
            }
            let rect = win::to_rect(el.CurrentBoundingRectangle().ok()?);
            let frame = match self.window {
                Some(w) => intersect(&rect, &w)?,
                None => rect,
            };
            if frame.w < 40.0 || frame.h < 14.0 {
                return None;
            }
            let (text, caret) = match &pattern {
                Some(p) => {
                    let range = p.DocumentRange().ok()?;
                    let t = range.GetText(MAX_DRAFT_CHARS + 1).ok()?.to_string();
                    if t.encode_utf16().count() > MAX_DRAFT_CHARS as usize {
                        return None;
                    }
                    (Some(t), caret_of(p))
                }
                None => {
                    let t = el
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .ok()
                        .and_then(|v| v.CurrentValue().ok())
                        .map(|b| b.to_string());
                    if t.as_ref().is_some_and(|t| t.encode_utf16().count() > MAX_DRAFT_CHARS as usize) {
                        return None;
                    }
                    (t, None)
                }
            };
            let caret = caret
                .or_else(|| self.hwnd.and_then(|h| win32_caret(HWND(h as usize as *mut _))))
                .filter(|c| c.intersects(&frame));
            Some(DraftBox {
                frame,
                text: text.map(|t| Redacted::new(clean(&t))),
                element: runtime_id(&el),
                caret,
            })
        }
    }

    /// Metadata about the focused element for debugging: control type,
    /// class name length and whether it has a text pattern. Never text.
    pub fn describe_focus(&mut self) -> String {
        let Some(u) = self.uia() else {
            return "no UI Automation".into();
        };
        unsafe {
            let Ok(el) = u.ua.GetFocusedElement() else {
                return "no focused element".into();
            };
            let ct = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let tp = el
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .is_ok();
            let pw = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            format!("control_type={ct} text_pattern={tp} password={pw}")
        }
    }

    /// A range of `v` from UTF-16 offset `a` to `b`, counted the `c` way.
    fn sub_range(
        &self,
        v: &Visible,
        c: Count,
        a: usize,
        b: usize,
    ) -> Option<IUIAutomationTextRange> {
        unsafe {
            let r = v.range.Clone().ok()?;
            r.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                &r,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?;
            r.MoveEndpointByUnit(
                TextPatternRangeEndpoint_End,
                TextUnit_Character,
                v.moves(c, b),
            )
            .ok()?;
            r.MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Character,
                v.moves(c, a),
            )
            .ok()?;
            Some(r)
        }
    }

    /// Line rects of a span of visible range `vi`, confirming (once per
    /// range) how the provider counts characters by reading the span back.
    fn span_rects(&mut self, vi: usize, a: usize, b: usize, text: &str) -> Vec<Rect> {
        let Some(v) = self.vis.get(vi) else {
            return Vec::new();
        };
        if let Some(c) = v.count {
            return self
                .sub_range(v, c, a, b)
                .map(|r| range_rects(&r))
                .unwrap_or_default();
        }
        let want: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        let mut first = None;
        for c in COUNTS {
            let Some(r) = self.sub_range(v, c, a, b) else {
                continue;
            };
            let got = unsafe { r.GetText((b - a + 16) as i32) }
                .map(|s| s.to_string())
                .unwrap_or_default();
            let got: String = got
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '\u{fffc}')
                .collect();
            if got == want {
                self.vis[vi].count = Some(c);
                return range_rects(&r);
            }
            if first.is_none() {
                first = Some(r);
            }
        }
        // No counting reads the span back (the provider rewrites some
        // characters): after a few tries, settle on UTF-16 units.
        let v = &mut self.vis[vi];
        v.misses += 1;
        if v.misses >= 3 {
            v.count = Some(Count::U16);
        }
        first.map(|r| range_rects(&r)).unwrap_or_default()
    }

    /// Walk the foreground window for text-pattern elements and labels.
    fn walk(&mut self, hwnd: HWND, window: Rect) {
        let mut old_fields = std::mem::take(&mut self.fields);
        if !std::mem::take(&mut self.keep_ranges) {
            old_fields.clear();
        }
        self.labels.clear();
        let covers = self.extension_covers;
        let Some(u) = self.uia() else { return };
        let (ua, cache, view) = (u.ua.clone(), u.cache.clone(), u.view.clone());
        let t0 = Instant::now();
        let mut st = Stats::default();
        let mut fields = Vec::new();
        let mut labels = Vec::new();
        let mut covered = false;
        unsafe {
            let Ok(root) = ua.ElementFromHandleBuildCache(hwnd, &cache) else {
                self.stats.window_failed = true;
                return;
            };
            // The focused element first: a field being typed in is read even
            // when the walk runs out of budget before reaching it.
            let focus = ua.GetFocusedElementBuildCache(&cache).ok();
            let mut queue = std::collections::VecDeque::new();
            if let Some(f) = focus {
                let pid = f.CurrentProcessId().unwrap_or(0);
                if Some(pid) == self.pid {
                    queue.push_back((f, 0usize, window, true));
                }
            }
            queue.push_back((root, 0usize, window, false));
            let mut seen_rects: Vec<Rect> = Vec::new();
            while let Some((el, depth, clip, from_focus)) = queue.pop_front() {
                st.nodes += 1;
                if st.nodes > MAX_NODES || t0.elapsed() > MAX_WALK {
                    st.cut_short = true;
                    break;
                }
                let ct = el.CachedControlType().unwrap_or_default();
                if depth > 0 || from_focus {
                    if skipped(ct) && !from_focus {
                        continue;
                    }
                    if el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) {
                        continue;
                    }
                    if el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                        continue;
                    }
                }
                let rect = el
                    .CachedBoundingRectangle()
                    .map(win::to_rect)
                    .unwrap_or_default();
                let Some(here) = intersect(&rect, &clip) else {
                    if depth == 0 && !from_focus {
                        // The window element itself may report no frame.
                        self.expand(&el, &view, &cache, depth, clip, &mut queue);
                    }
                    continue;
                };
                let text_pattern = bool_prop(&el, UIA_IsTextPatternAvailablePropertyId);
                let document = ct == UIA_DocumentControlTypeId;
                if text_pattern && (document || ct == UIA_EditControlTypeId) {
                    // Already read as the focused element.
                    if seen_rects.iter().any(|r| r == &rect) {
                        continue;
                    }
                    if document && covers {
                        covered = true;
                        continue;
                    }
                    if let Ok(p) =
                        el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                    {
                        // Some Electron apps (the Claude app) wrap the page
                        // in an empty document of the same size: look inside
                        // it for the one that holds the text.
                        if document && !from_focus && empty_document(&p) {
                            if depth < MAX_DEPTH {
                                self.expand(&el, &view, &cache, depth, here, &mut queue);
                            }
                            continue;
                        }
                        seen_rects.push(rect);
                        fields.push(Field {
                            el: el.clone(),
                            pattern: p,
                            clip: here,
                            document,
                            ranges: None,
                        });
                    }
                    continue;
                }
                if from_focus {
                    continue;
                }
                if ct == UIA_TextControlTypeId {
                    let name = el.CachedName().map(|s| s.len()).unwrap_or(0);
                    if name > 0 {
                        labels.push(Label {
                            el: el.clone(),
                            rect,
                            clip: here,
                        });
                    }
                    continue;
                }
                if depth < MAX_DEPTH {
                    self.expand(&el, &view, &cache, depth, here, &mut queue);
                }
            }
        }
        // A document's text includes the fields inside it: drop fields that
        // sit within a document that is read.
        let docs: Vec<Rect> = fields
            .iter()
            .filter(|f| f.document)
            .map(|f| f.clip)
            .collect();
        fields.retain(|f| f.document || !docs.iter().any(|d| inside(&f.clip, d)));
        labels.retain(|l| !docs.iter().any(|d| inside(&l.rect, d)));
        st.fields = fields.len();
        st.covered = covered && fields.is_empty() && labels.is_empty();
        if !old_fields.is_empty() {
            for f in fields.iter_mut() {
                let old = old_fields.iter_mut().find(|o| {
                    o.ranges.is_some()
                        && o.document == f.document
                        && o.clip == f.clip
                        && unsafe { ua.CompareElements(&o.el, &f.el) }
                            .is_ok_and(|b| b.as_bool())
                });
                if let Some(o) = old {
                    f.ranges = o.ranges.take();
                }
            }
        }
        st.walk_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.fields = fields;
        self.labels = labels;
        self.stats = st;
    }

    unsafe fn expand(
        &self,
        el: &IUIAutomationElement,
        view: &IUIAutomationCondition,
        cache: &IUIAutomationCacheRequest,
        depth: usize,
        clip: Rect,
        queue: &mut std::collections::VecDeque<(IUIAutomationElement, usize, Rect, bool)>,
    ) {
        let Ok(kids) = el.FindAllBuildCache(TreeScope_Children, view, cache) else {
            return;
        };
        let n = kids.Length().unwrap_or(0);
        for i in 0..n {
            if let Ok(k) = kids.GetElement(i) {
                queue.push_back((k, depth + 1, clip, false));
            }
        }
    }

    /// Read the text of the elements found by the last walk.
    ///
    /// Asking a browser for its visible ranges is the costly call: Chromium
    /// answers it on its UI thread, ~0.8 s for a long chat in an Electron
    /// app, and every key press waits behind it. So the ranges (and which
    /// of them start a paragraph) are kept with the field until the next
    /// walk, which every scroll, resize, focus or structure change asks for;
    /// a rescan for edits alone just reads their text again (a fraction of a
    /// millisecond each). The worker walks again once edits go quiet, to
    /// pick up lines that came into view as text was typed.
    fn read_found(&mut self) -> Vec<TextSnapshot> {
        let mut out = Vec::new();
        self.vis.clear();
        self.targets.clear();
        let mut bytes = 0usize;
        let mut blocks = 0usize;
        let mut reused = !self.fields.is_empty();
        let mut slowest = Duration::ZERO;
        for f in &mut self.fields {
            if f.ranges.is_none() {
                reused = false;
                let t = Instant::now();
                f.ranges = visible_ranges(&f.pattern);
                slowest = slowest.max(t.elapsed());
            }
            let Some(ranges) = f.ranges.as_mut() else {
                continue;
            };
            let mut gone = Vec::new();
            let mut para = ParaBuild::default();
            let mut doc_break = false;
            for i in 0..ranges.len() {
                let r = ranges[i].0.clone();
                let Ok(raw) = (unsafe { r.GetText(MAX_CHARS) }) else {
                    gone.push(i);
                    continue;
                };
                let raw = raw.to_string();
                if raw.trim().is_empty() || bytes + raw.len() > MAX_TOTAL_BYTES {
                    continue;
                }
                bytes += raw.len();
                let mut crlf = Vec::new();
                let mut astral = Vec::new();
                let mut u = 0usize;
                let mut prev_cr = None;
                for c in raw.chars() {
                    if c == '\n' {
                        if let Some(p) = prev_cr {
                            crlf.push(p);
                        }
                    }
                    prev_cr = (c == '\r').then_some(u);
                    if c.len_utf16() == 2 {
                        astral.push(u);
                    }
                    u += c.len_utf16();
                }
                let text = clean(&raw);
                drop(raw);
                let vi = self.vis.len();
                self.vis.push(Visible {
                    range: r,
                    crlf,
                    astral,
                    count: None,
                    misses: 0,
                });
                if !f.document {
                    let len16 = text.encode_utf16().count();
                    let len = text.len();
                    self.targets.push(Target::Range {
                        pieces: vec![Piece {
                            vis: vi,
                            base16: 0,
                            u: 0..len16,
                        }],
                        clip: f.clip,
                        field: true,
                    });
                    out.push(TextSnapshot {
                        text: Redacted::new(text),
                        visible: 0..len,
                        target: self.targets.len() - 1,
                    });
                    blocks += 1;
                    continue;
                }
                // A document: a line break ends a paragraph. A new visible
                // range (browsers give one per screen line) continues the
                // one before unless it starts a paragraph of its own.
                let continues = i > 0
                    && !doc_break
                    && !*ranges[i]
                        .1
                        .get_or_insert_with(|| unsafe { starts_paragraph(&self.vis[vi].range) });
                if !continues {
                    flush(&mut para, &mut self.targets, &mut out, f.clip, &mut blocks);
                }
                let mut base16 = 0usize;
                let mut first = true;
                for line in text.split('\n') {
                    if !first {
                        flush(&mut para, &mut self.targets, &mut out, f.clip, &mut blocks);
                    }
                    first = false;
                    let len16 = line.encode_utf16().count();
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        // Keep the run's own offsets: trim only its ends.
                        let lead = line.len() - line.trim_start().len();
                        let lead16 = line[..lead].encode_utf16().count();
                        para.add(vi, base16 + lead16, trimmed);
                    }
                    base16 += len16 + 1;
                }
                doc_break = text.ends_with('\n');
            }
            flush(&mut para, &mut self.targets, &mut out, f.clip, &mut blocks);
            // Ranges whose text can't be read (gone, or never had any) are
            // dropped rather than asked about on every rescan. Asking for
            // all of them again would make every rescan a full one.
            for &i in gone.iter().rev() {
                ranges.remove(i);
            }
        }
        self.stats.ranges_reused = reused;
        if !reused {
            // An app that takes this long to say what's visible holds its
            // UI thread, and the user's key presses and scrolling, for that
            // long each time: read it by screenshot from now on, like the
            // Mac does with apps that answer slowly. The user can switch it
            // back from the menu ("Read … by Screenshot").
            self.slow_strikes = if slowest > SLOW_CALL {
                self.slow_strikes + 1
            } else {
                0
            };
            if self.slow_strikes >= SLOW_STRIKES {
                if let Some(pid) = self.pid {
                    self.slow_apps.insert(pid);
                    self.stats.switched_to_ocr = true;
                    self.stale = true;
                }
                self.slow_strikes = 0;
            }
        }
        for l in &self.labels {
            let Ok(name) = (unsafe { l.el.CurrentName() }) else {
                continue;
            };
            let text = clean(&name.to_string());
            if text.trim().is_empty() || bytes + text.len() > MAX_TOTAL_BYTES {
                continue;
            }
            bytes += text.len();
            self.targets.push(Target::Label {
                rect: l.rect,
                clip: l.clip,
                len16: text.encode_utf16().count(),
            });
            let len = text.len();
            out.push(TextSnapshot {
                text: Redacted::new(text),
                visible: 0..len,
                target: self.targets.len() - 1,
            });
            blocks += 1;
        }
        self.stats.blocks = blocks;
        self.stats.pieces = self.vis.len() + self.labels.len();
        self.stats.bytes = bytes;
        out
    }

    /// The page area of a browser window (its first document element), to
    /// keep tabs and toolbars out of screenshot reads.
    fn content_area(&mut self, hwnd: HWND, window: Rect) -> Rect {
        let Some(u) = self.uia() else { return window };
        let (ua, cache, view) = (u.ua.clone(), u.cache.clone(), u.view.clone());
        unsafe {
            let Ok(root) = ua.ElementFromHandleBuildCache(hwnd, &cache) else {
                return window;
            };
            let mut queue = std::collections::VecDeque::from([(root, 0usize)]);
            let mut seen = 0;
            while let Some((el, d)) = queue.pop_front() {
                seen += 1;
                if seen > 400 {
                    break;
                }
                if el.CachedControlType().unwrap_or_default() == UIA_DocumentControlTypeId {
                    let r = el
                        .CachedBoundingRectangle()
                        .map(win::to_rect)
                        .unwrap_or_default();
                    if let Some(r) = intersect(&r, &window) {
                        return r;
                    }
                }
                if d < 12 {
                    if let Ok(kids) = el.FindAllBuildCache(TreeScope_Children, &view, &cache) {
                        for i in 0..kids.Length().unwrap_or(0) {
                            if let Ok(k) = kids.GetElement(i) {
                                queue.push_back((k, d + 1));
                            }
                        }
                    }
                }
            }
        }
        window
    }

    /// Read an area by screenshot and turn its lines into paragraphs.
    fn read_ocr(&mut self, area: Rect) -> Vec<TextSnapshot> {
        let mut out = Vec::new();
        self.targets.clear();
        self.vis.clear();
        let page = match self.ocr.read_area(area) {
            Ok(p) => p,
            Err(e) => {
                self.stats.ocr_fail = Some(e);
                return out;
            }
        };
        let boxes: Vec<Rect> = page.lines.iter().map(|l| l.bbox).collect();
        for para in ocr::paragraphs(&boxes) {
            let mut text = String::new();
            let mut u = 0usize;
            let mut lines = Vec::new();
            let right = para
                .iter()
                .map(|&li| boxes[li].max_x())
                .fold(f64::MIN, f64::max);
            let mut prev: Option<usize> = None;
            for &li in &para {
                let s = page.lines[li].text.expose();
                if let Some(p) = prev {
                    // Keep hand-made line breaks: rules anchor on line starts.
                    let hard = hard_break(boxes[p], page.lines[p].text.expose(), s, right);
                    text.push(if hard { '\n' } else { ' ' });
                    u += 1;
                }
                prev = Some(li);
                let n = s.encode_utf16().count();
                lines.push((li, u..u + n));
                text.push_str(s);
                u += n;
            }
            let len = text.len();
            self.targets.push(Target::Ocr { lines });
            out.push(TextSnapshot {
                text: Redacted::new(text),
                visible: 0..len,
                target: self.targets.len() - 1,
            });
        }
        self.stats.ocr = Some((page.capture_ms, page.ocr_ms, page.lines.len()));
        self.stats.blocks = out.len();
        self.page = Some(page);
        out
    }
}

/// Paragraph under construction from runs of visible ranges.
#[derive(Default)]
struct ParaBuild {
    text: String,
    u16_len: usize,
    pieces: Vec<Piece>,
}

impl ParaBuild {
    fn add(&mut self, vis: usize, base16: usize, run: &str) {
        if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
            // A soft wrap between screen lines reads as a space.
            self.text.push(' ');
            self.u16_len += 1;
        }
        let n = run.encode_utf16().count();
        self.pieces.push(Piece {
            vis,
            base16,
            u: self.u16_len..self.u16_len + n,
        });
        self.text.push_str(run);
        self.u16_len += n;
    }
}

/// Hand a finished paragraph out as a snapshot (paragraphs without a
/// letter or digit, like bullets and rules, are dropped).
fn flush(
    p: &mut ParaBuild,
    targets: &mut Vec<Target>,
    out: &mut Vec<TextSnapshot>,
    clip: Rect,
    blocks: &mut usize,
) {
    let p = std::mem::take(p);
    if p.pieces.is_empty() || !p.text.chars().any(char::is_alphanumeric) {
        return;
    }
    targets.push(Target::Range {
        pieces: p.pieces,
        clip,
        field: false,
    });
    let len = p.text.len();
    out.push(TextSnapshot {
        text: Redacted::new(p.text),
        visible: 0..len,
        target: targets.len() - 1,
    });
    *blocks += 1;
}

/// Does this range begin a paragraph (rather than continue one wrapped
/// from the line above)?
unsafe fn starts_paragraph(r: &IUIAutomationTextRange) -> bool {
    let Ok(p) = r.Clone() else { return true };
    if p.MoveEndpointByRange(
        TextPatternRangeEndpoint_End,
        &p,
        TextPatternRangeEndpoint_Start,
    )
    .is_err()
        || p.ExpandToEnclosingUnit(TextUnit_Paragraph).is_err()
    {
        return true;
    }
    p.CompareEndpoints(
        TextPatternRangeEndpoint_Start,
        r,
        TextPatternRangeEndpoint_Start,
    )
    .map_or(true, |c| c >= 0)
}

/// The part of `s` between two UTF-16 offsets.
fn utf16_slice(s: &str, r: Range<usize>) -> &str {
    let (mut a, mut b) = (s.len(), s.len());
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n == r.start {
            a = i;
        }
        if n == r.end {
            b = i;
            break;
        }
        n += c.len_utf16();
    }
    &s[a.min(b)..b]
}

/// A document whose whole text is blank (a frame around another document).
unsafe fn empty_document(p: &IUIAutomationTextPattern) -> bool {
    let Ok(range) = p.DocumentRange() else {
        return false;
    };
    range
        .GetText(64)
        // An embedded document shows up as one U+FFFC object character.
        .map(|s| {
            s.to_string()
                .chars()
                .all(|c| c.is_whitespace() || c == '\u{fffc}')
        })
        .unwrap_or(false)
}

/// `a` lies (almost) entirely inside `b`.
fn inside(a: &Rect, b: &Rect) -> bool {
    a.x >= b.x - 1.0
        && a.y >= b.y - 1.0
        && a.max_x() <= b.max_x() + 1.0
        && a.max_y() <= b.max_y() + 1.0
}

impl TextSource for WinTextSource {
    fn snapshots(&mut self) -> Vec<TextSnapshot> {
        let t0 = Instant::now();
        // An invisible window in front (WSL's hidden Remote Desktop client)
        // leaves the window the user sees as the one to read.
        let front = win::foreground().and_then(|h| {
            if win::is_shown(h) {
                Some(h)
            } else {
                self.hwnd.map(win::hwnd_from_id).filter(|&h| win::is_shown(h))
            }
        });
        let Some(hwnd) = self.pinned.map(win::hwnd_from_id).or(front) else {
            self.targets.clear();
            self.stats = Stats::default();
            return Vec::new();
        };
        let pid = win::window_pid(hwnd);
        if pid == self.own_pid || Some(pid as i32) != self.pid {
            // Our own menu, or an app we haven't been told about yet.
            self.targets.clear();
            self.stats = Stats::default();
            return Vec::new();
        }
        let id = win::hwnd_id(hwnd);
        if self.hwnd != Some(id) {
            self.hwnd = Some(id);
            self.stale = true;
            self.keep_ranges = false;
        }
        let Some(window) = win::window_rect(hwnd) else {
            self.targets.clear();
            self.stats = Stats {
                window_failed: true,
                ..Stats::default()
            };
            return Vec::new();
        };
        if self.window != Some(window) {
            self.window = Some(window);
            self.stale = true;
            self.keep_ranges = false;
        }
        let title = win::window_title(hwnd);
        let canvas = CANVAS_TITLES.iter().any(|t| title.contains(t));
        self.web_deck = deck_title(&title).map(str::to_owned);
        drop(title);
        self.page = None;
        let slow = self.pid.is_some_and(|p| self.slow_apps.contains(&p));
        let by_screenshot = self.forced.unwrap_or(self.remote || slow);
        if by_screenshot || canvas {
            let area = if canvas {
                self.content_area(hwnd, window)
            } else {
                window
            };
            self.stats = Stats {
                by_screenshot,
                ..Stats::default()
            };
            let out = self.read_ocr(area);
            self.stats.walk_ms = t0.elapsed().as_secs_f64() * 1000.0;
            self.stale = true;
            return out;
        }
        let cached = !self.stale;
        if self.stale {
            self.walk(hwnd, window);
            self.stale = false;
        } else {
            self.stats = Stats {
                fields: self.fields.len(),
                covered: self.stats.covered,
                ..Stats::default()
            };
        }
        let out = self.read_found();
        self.stats.cached = cached;
        self.stats.walk_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if out.is_empty() && cached {
            // The elements may be gone: walk again next time.
            self.stale = true;
        }
        out
    }

    fn rects_for(&mut self, target: usize, utf16: Range<usize>, text: &str) -> Vec<(Rect, Rect)> {
        let Some(t) = self.targets.get(target) else {
            return Vec::new();
        };
        match *t {
            Target::Range {
                ref pieces, clip, ..
            } => {
                // Ask each run the span overlaps for its part.
                let parts: Vec<(usize, usize, usize, Range<usize>)> = pieces
                    .iter()
                    .filter_map(|p| {
                        let a = utf16.start.max(p.u.start);
                        let b = utf16.end.min(p.u.end);
                        (a < b).then(|| {
                            let off = p.base16 + (a - p.u.start);
                            (p.vis, off, off + (b - a), a - utf16.start..b - utf16.start)
                        })
                    })
                    .collect();
                let mut out = Vec::new();
                for (vis, a, b, sub) in parts {
                    let sub = utf16_slice(text, sub);
                    out.extend(
                        self.span_rects(vis, a, b, sub)
                            .into_iter()
                            .filter(|r| shows_in(r, &clip))
                            .map(|r| (r, clip)),
                    );
                }
                out
            }
            Target::Label { rect, clip, len16 } => {
                let mut out = Vec::new();
                let whole = utf16.end - utf16.start.min(utf16.end) >= len16 * 9 / 10;
                // A one-line label: place the span by its share of the
                // characters. A wrapped one: only a bar for the whole.
                let r = if whole {
                    Some(rect)
                } else if rect.h < 40.0 && len16 > 0 {
                    let x0 = rect.x + rect.w * utf16.start as f64 / len16 as f64;
                    let x1 = rect.x + rect.w * utf16.end.min(len16) as f64 / len16 as f64;
                    Some(Rect::new(x0, rect.y, x1 - x0, rect.h))
                } else {
                    None
                };
                if let Some(r) = r.filter(|r| shows_in(r, &clip)) {
                    out.push((r, clip));
                }
                let _ = text;
                out
            }
            Target::Ocr { ref lines } => {
                let Some(page) = &self.page else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for (li, u) in lines {
                    let a = utf16.start.max(u.start);
                    let b = utf16.end.min(u.end);
                    if a >= b {
                        continue;
                    }
                    if let Some(bx) = page.lines[*li].range_box(a - u.start, b - a) {
                        let r = page.to_screen(bx);
                        if shows_in(&r, &page.area) {
                            out.push((r, page.area));
                        }
                    }
                }
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_screens_are_read_by_screenshot() {
        assert!(remote_display("msrdc.exe"));
        assert!(remote_display("MSTSC.EXE"));
        assert!(remote_display(r"C:\Windows\System32\mstsc.exe"));
        assert!(!remote_display("notepad.exe"));
        assert!(!remote_display("chrome.exe"));
    }

    #[test]
    fn cleanup_keeps_utf16_offsets() {
        let s = "a\r\nb\rc\u{2029}d\u{fffc}e";
        let c = clean(s);
        assert_eq!(c, "a \nb\nc\nd e");
        assert_eq!(s.encode_utf16().count(), c.encode_utf16().count());
        assert_eq!(utf16_to_byte("é😀x", 3), "é😀".len());
    }

    #[test]
    fn deck_titles() {
        assert_eq!(
            deck_title("Q3 plan - Google Slides - Google Chrome"),
            Some("Q3 plan - Google Slides")
        );
        assert_eq!(deck_title("Inbox - Gmail"), None);
    }
}
