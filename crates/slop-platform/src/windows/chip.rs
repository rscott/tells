//! "Check my drafts" on Windows: a small chip on a corner of the text box
//! being typed in, showing the draft's verdict, and the card it opens
//! listing the lines that read as AI. The same chip as on the Mac and in
//! the Chrome extension: an aqua dot while the draft reads as the person's
//! own, the mark color with a count once lines read as AI. It fades while
//! keys are going, moves off the caret, and can be dragged; where it goes
//! is [`crate::chip_spot`]'s job.
//!
//! Both are Tells' own topmost windows that never activate: clicking or
//! dragging the chip never takes focus from the app being typed in, and
//! nothing here touches the app's text. Both are left out of screen
//! captures, so a screenshot read never sees them.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use slop_engine::Severity;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC, DeleteObject, DrawTextW,
    GdiFlush, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HBITMAP, HDC,
    HFONT, HGDIOBJ, LOGFONTW, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, LoadCursorW, RegisterClassExW, SetCursor,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SystemParametersInfoW, UpdateLayeredWindow,
    WindowFromPoint, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, NONCLIENTMETRICSW,
    SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_SETCURSOR, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::overlay::{monitor_at, scale_at, CHIP_ON_TOP};
use super::tooltip::Tooltip;
use crate::chip_spot::{self, ChipSpot, CHIP_H};
use crate::{DraftView, Rect};

const CHIP_PAD: f64 = 7.0;
const DOT: f64 = 8.0;
/// Count text size (points at 100%), as on the Mac.
const FONT_PX: f64 = 12.0;
/// Opacity while the person is typing.
const FADED: f64 = 0.3;
/// Pointer travel (DIPs) before a press on the chip becomes a drag.
const DRAG_START: f64 = 4.0;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The chip's aqua green (#0D8C80 on #E0F7F2), on every surface.
const HUMAN_FG: (f64, f64, f64) = (0x0D as f64 / 255.0, 0x8C as f64 / 255.0, 0x80 as f64 / 255.0);
const HUMAN_BG: (f64, f64, f64) = (0xE0 as f64 / 255.0, 0xF7 as f64 / 255.0, 0xF2 as f64 / 255.0);

/// What the pointer did on the chip, in screen pixels.
#[derive(Debug, Clone, Copy)]
pub enum ChipEvent {
    Press(f64, f64),
    Move(f64, f64),
    Release,
    Hover(bool),
}

static HANDLER: OnceLock<fn(ChipEvent)> = OnceLock::new();
/// The card is open (read by the app's mouse hook, on its own thread).
static CARD_OPEN: AtomicBool = AtomicBool::new(false);

/// Where the chip's pointer events go (the app's UI thread, which owns
/// the chip). Set once.
pub fn on_event(f: fn(ChipEvent)) {
    let _ = HANDLER.set(f);
}

/// Is the chip's card open? Cheap; safe from any thread.
pub fn card_open() -> bool {
    CARD_OPEN.load(Ordering::Relaxed)
}

/// Is the window at screen point (x, y) the chip or its card? Cheap; safe
/// from any thread (the app's mouse hook asks on every press).
pub fn owns_point(x: i32, y: i32) -> bool {
    let h = unsafe { WindowFromPoint(POINT { x, y }) };
    if h.is_invalid() {
        return false;
    }
    let h = h.0 as isize;
    CHIP_ON_TOP.iter().any(|c| c.load(Ordering::Relaxed) == h)
}

fn emit(e: ChipEvent) {
    if let Some(f) = HANDLER.get() {
        f(e);
    }
}

fn cursor() -> (f64, f64) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x as f64, p.y as f64)
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(c));
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            SetCapture(h);
            let (x, y) = cursor();
            emit(ChipEvent::Press(x, y));
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if GetCapture() == h {
                let (x, y) = cursor();
                emit(ChipEvent::Move(x, y));
            } else {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut t);
                emit(ChipEvent::Hover(true));
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if GetCapture() == h {
                let _ = ReleaseCapture();
                emit(ChipEvent::Release);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            emit(ChipEvent::Hover(false));
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// A layered, topmost tool window that takes clicks but never focus, and
/// is excluded from screen capture.
fn make_chip_window() -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("TellsDraftChip");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let h = CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None)
            .unwrap_or_default();
        if std::env::var_os("TELLS_DEBUG_CAPTURE").is_none() {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        }
        h
    }
}

/// Lines read as AI (medium or strong): the chip takes the mark color and counts.
fn reads_ai(level: Option<Severity>) -> bool {
    matches!(level, Some(Severity::Medium | Severity::High))
}

fn mix(c: (f64, f64, f64), to: f64, t: f64) -> (f64, f64, f64) {
    (c.0 + (to - c.0) * t, c.1 + (to - c.1) * t, c.2 + (to - c.2) * t)
}

/// (background, text/dot), as on the Mac: aqua green while the draft reads
/// as the person's own (mild lines included); once lines read as AI, the
/// mark color picked in settings, deeper for strong lines.
fn colors(level: Option<Severity>) -> ((f64, f64, f64), (f64, f64, f64)) {
    let c = crate::model_rgb(false);
    match level {
        None | Some(Severity::Low) => (HUMAN_BG, HUMAN_FG),
        Some(Severity::Medium) => (mix(c, 1.0, 0.92), mix(c, 0.0, 0.1)),
        Some(Severity::High) => (mix(c, 1.0, 0.85), mix(c, 0.0, 0.3)),
    }
}

/// The system UI font, semibold, `px` tall at 100%, smoothed in gray (not
/// ClearType) so it can be used as a coverage mask.
fn count_font(scale: f64) -> HFONT {
    unsafe {
        let mut m = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        let mut lf: LOGFONTW = if SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            m.cbSize,
            Some(&mut m as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            m.lfMessageFont
        } else {
            LOGFONTW::default()
        };
        lf.lfHeight = -(FONT_PX * scale).round() as i32;
        lf.lfWeight = FW_SEMIBOLD.0 as i32;
        lf.lfQuality = ANTIALIASED_QUALITY;
        CreateFontIndirectW(&lf)
    }
}

/// A 32-bit top-down DIB selected into its own memory DC.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp.into());
            Some(Self { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    fn px(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Width in pixels of `s` in `font`.
fn text_width(font: HFONT, s: &[u16]) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, font.into());
        let mut r = RECT::default();
        let mut v = s.to_vec();
        DrawTextW(dc, &mut v, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        r.right - r.left
    }
}

/// Coverage (0..1) of a pixel centered at distance `d` outside a shape's
/// edge (negative inside).
fn cover(d: f64) -> f64 {
    (0.5 - d).clamp(0.0, 1.0)
}

/// Draw the chip: a pill of `w` x `h` pixels in `bg` with a thin `fg`
/// ring, a dot of `fg` centered at `dot_cx`, and `count` (coverage mask)
/// in `fg`. Premultiplied BGRA.
fn paint(s: &mut Surface, scale: f64, bg: (f64, f64, f64), fg: (f64, f64, f64), dot_cx: f64, count: Option<&Surface>) {
    let (w, h) = (s.w as f64, s.h as f64);
    let r = h / 2.0;
    let ring = (0.75 * scale).max(1.0);
    let dot_r = DOT * scale / 2.0;
    let sw = s.w as usize;
    let mask: Option<Vec<u8>> = count.map(|m| {
        let p = unsafe { std::slice::from_raw_parts(m.bits, (m.w * m.h * 4) as usize) };
        p.chunks_exact(4).map(|c| c[1]).collect()
    });
    let px = s.px();
    for y in 0..h as usize {
        for x in 0..sw {
            let (fx, fy) = (x as f64 + 0.5, y as f64 + 0.5);
            // Distance to the pill's center line, then to its edge.
            let cx = fx.clamp(r, (w - r).max(r));
            let d = ((fx - cx).powi(2) + (fy - r).powi(2)).sqrt() - r;
            let outer = cover(d);
            let i = (y * sw + x) * 4;
            if outer <= 0.0 {
                px[i..i + 4].fill(0);
                continue;
            }
            let inner = cover(d + ring);
            // Ring where the fill doesn't reach.
            let t = if outer > 0.0 { inner / outer } else { 0.0 };
            let mut c = mix3(fg, bg, t);
            let dd = ((fx - dot_cx).powi(2) + (fy - r).powi(2)).sqrt() - dot_r;
            c = mix3(c, fg, cover(dd));
            if let Some(m) = &mask {
                c = mix3(c, fg, m[y * sw + x] as f64 / 255.0);
            }
            let a = outer;
            px[i] = (c.2 * a * 255.0).round() as u8;
            px[i + 1] = (c.1 * a * 255.0).round() as u8;
            px[i + 2] = (c.0 * a * 255.0).round() as u8;
            px[i + 3] = (a * 255.0).round() as u8;
        }
    }
}

fn mix3(a: (f64, f64, f64), b: (f64, f64, f64), t: f64) -> (f64, f64, f64) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

struct Drag {
    /// Pointer and chip origin at the press (screen pixels).
    start: (f64, f64),
    origin: (f64, f64),
    moved: bool,
}

pub struct DraftChip {
    hwnd: HWND,
    card: Tooltip,
    view: Option<DraftView>,
    /// Where it was dragged to in this app; `None`: the default corner.
    spot: Option<ChipSpot>,
    hover: bool,
    faded: bool,
    drag: Option<Drag>,
    /// The chip's rect now (screen pixels) and what it was drawn from.
    frame: Rect,
    surface: Option<Surface>,
    drawn: Option<(Option<Severity>, usize, i32, i32)>,
    shown: bool,
}

impl Default for DraftChip {
    fn default() -> Self {
        Self::new()
    }
}

impl DraftChip {
    pub fn new() -> Self {
        let hwnd = make_chip_window();
        CHIP_ON_TOP[0].store(hwnd.0 as isize, Ordering::Relaxed);
        Self {
            hwnd,
            card: Tooltip::new_draft(),
            view: None,
            spot: None,
            hover: false,
            faded: false,
            drag: None,
            frame: Rect::default(),
            surface: None,
            drawn: None,
            shown: false,
        }
    }

    pub fn is_shown(&self) -> bool {
        self.view.is_some()
    }

    /// The app the chip is showing for (its id), for the spot it's saved under.
    pub fn app(&self) -> Option<&str> {
        self.view.as_ref().map(|v| v.app.as_str())
    }

    /// The chip's rect (screen pixels) while shown.
    pub fn frame(&self) -> Option<Rect> {
        self.view.as_ref().map(|_| self.frame)
    }

    /// The spot chosen for the app now in front (`None`: default corner).
    pub fn set_spot(&mut self, spot: Option<ChipSpot>) {
        if self.spot != spot {
            self.spot = spot;
            self.layout_chip();
        }
    }

    /// The pointer is over the chip: full opacity even while typing.
    pub fn set_hover(&mut self, hover: bool) {
        if self.hover != hover {
            self.hover = hover;
            self.blend();
        }
    }

    /// Keys are going: fade the chip so it doesn't pull the eye.
    pub fn set_faded(&mut self, faded: bool) {
        if self.faded != faded {
            self.faded = faded;
            self.blend();
        }
    }

    pub fn show(&mut self, view: DraftView) {
        if self.view.as_ref() == Some(&view) {
            return;
        }
        self.view = Some(view);
        self.layout_chip();
        if card_open() {
            self.layout_card();
        }
    }

    /// Size, draw and place the chip for the current view and state.
    fn layout_chip(&mut self) {
        let Some(view) = self.view.as_ref() else { return };
        let a = view.anchor;
        let scale = scale_at(a.x + a.w / 2.0, a.y + a.h / 2.0);
        // Always the dot (and count): the card, on click, says the rest.
        let count = if reads_ai(view.level) && !view.lines.is_empty() {
            view.lines.len()
        } else {
            0
        };
        let h = (CHIP_H * scale).round() as i32;
        let text: Vec<u16> = if count > 0 { count.to_string().encode_utf16().collect() } else { Vec::new() };
        let font = (!text.is_empty()).then(|| count_font(scale));
        let tw = font.map_or(0, |f| text_width(f, &text));
        let w = if text.is_empty() {
            h
        } else {
            ((CHIP_PAD + DOT + 4.0 + CHIP_PAD) * scale).round() as i32 + tw
        };
        let key = (view.level, count, w, h);
        if self.drawn != Some(key) || self.surface.is_none() {
            self.surface = Surface::new(w, h);
            let mask = font.and_then(|f| {
                let m = Surface::new(w, h)?;
                unsafe {
                    let old = SelectObject(m.dc, f.into());
                    SetBkMode(m.dc, TRANSPARENT);
                    SetTextColor(m.dc, COLORREF(0x00FF_FFFF));
                    let x = ((CHIP_PAD + DOT + 4.0) * scale).round() as i32;
                    let mut r = RECT { left: x, top: 0, right: w, bottom: h };
                    let mut v = text.clone();
                    DrawTextW(m.dc, &mut v, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
                    let _ = GdiFlush();
                    SelectObject(m.dc, old);
                }
                Some(m)
            });
            let (bg, fg) = colors(view.level);
            let dot_cx = if text.is_empty() { h as f64 / 2.0 } else { (CHIP_PAD + DOT / 2.0) * scale };
            if let Some(s) = self.surface.as_mut() {
                paint(s, scale, bg, fg, dot_cx, mask.as_ref());
            }
            self.drawn = Some(key);
        }
        if let Some(f) = font {
            unsafe {
                let _ = DeleteObject(f.into());
            }
        }
        let (w, h) = (w as f64, h as f64);
        self.frame = if self.drag.is_some() {
            // Mid-drag the chip stays under the pointer.
            Rect::new(self.frame.x, self.frame.y, w, h)
        } else {
            // Spots are in DIPs, the same numbers as on the Mac.
            let d = |r: Rect| Rect::new(r.x / scale, r.y / scale, r.w / scale, r.h / scale);
            let (x, y) = chip_spot::place(d(a), w / scale, self.spot, view.caret.map(d));
            let (mut x, mut y) = (x * scale, y * scale);
            if let Some((_, work)) = monitor_at(a.x + a.w / 2.0, a.y + a.h / 2.0) {
                let m = 4.0 * scale;
                x = x.clamp(work.x + m, (work.max_x() - w - m).max(work.x + m));
                y = y.clamp(work.y + m, (work.max_y() - h - m).max(work.y + m));
            }
            Rect::new(x.round(), y.round(), w, h)
        };
        self.blend();
        if !self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.shown = true;
        }
        self.raise();
    }

    /// Hand the drawn chip to the window at its frame and opacity.
    fn blend(&self) {
        let Some(s) = &self.surface else { return };
        if self.view.is_none() {
            return;
        }
        let dim = self.faded && !self.hover && self.drag.is_none();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: ((if dim { FADED } else { 1.0 }) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&POINT { x: self.frame.x as i32, y: self.frame.y as i32 }),
                Some(&SIZE { cx: s.w, cy: s.h }),
                Some(s.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Above the marks and other topmost windows; the card above the chip.
    fn raise(&self) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            if self.card.is_shown() {
                let _ = SetWindowPos(self.card.hwnd(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
    }

    /// A press on the chip at (x, y). A click opens the card; moving past
    /// a few pixels drags the chip instead.
    pub fn drag_begin(&mut self, x: f64, y: f64) {
        if self.view.is_none() {
            return;
        }
        self.drag = Some(Drag { start: (x, y), origin: (self.frame.x, self.frame.y), moved: false });
        self.blend();
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn drag_move(&mut self, x: f64, y: f64) {
        let scale = scale_at(x, y);
        let Some(d) = self.drag.as_mut() else { return };
        let (dx, dy) = (x - d.start.0, y - d.start.1);
        if !d.moved && dx.hypot(dy) < DRAG_START * scale {
            return;
        }
        let first = !d.moved;
        d.moved = true;
        self.frame.x = (d.origin.0 + dx).round();
        self.frame.y = (d.origin.1 + dy).round();
        if first {
            self.close_card();
        }
        self.blend();
    }

    /// The press ended. `None`: it was a click. `Some(spot)`: the chip was
    /// dropped, standing for `spot` on this box (`Some(None)`: back home).
    pub fn drag_end(&mut self) -> Option<Option<ChipSpot>> {
        let d = self.drag.take()?;
        if !d.moved {
            self.blend();
            return None;
        }
        let Some(view) = self.view.as_ref() else {
            return Some(self.spot);
        };
        let a = view.anchor;
        let scale = scale_at(a.x + a.w / 2.0, a.y + a.h / 2.0);
        let dip = |r: Rect| Rect::new(r.x / scale, r.y / scale, r.w / scale, r.h / scale);
        let spot = chip_spot::spot_from_drop(dip(a), dip(self.frame));
        self.spot = spot;
        self.layout_chip();
        Some(spot)
    }

    pub fn hide(&mut self) {
        self.view = None;
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
        self.hover = false;
        self.faded = false;
        self.drag = None;
        self.close_card();
    }

    pub fn close_card(&mut self) {
        self.card.hide();
        CARD_OPEN.store(false, Ordering::Relaxed);
    }

    /// Click on the chip: open or close the card.
    pub fn toggle_card(&mut self) {
        if card_open() {
            self.close_card();
        } else if self.view.is_some() {
            CARD_OPEN.store(true, Ordering::Relaxed);
            self.layout_card();
        }
    }

    fn layout_card(&mut self) {
        let Some(view) = self.view.as_ref() else { return };
        self.card.show_draft(view, self.frame);
        self.raise();
    }
}
