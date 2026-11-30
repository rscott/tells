//! Click-through underline overlay: one layered, transparent, topmost
//! popup sized to the marks, drawn in software into a 32-bit bitmap and
//! handed to `UpdateLayeredWindow`. It never takes focus or the mouse, and
//! is left out of screen captures (so screenshot reads never see it).
//!
//! Fades are stepped by the caller: [`WinOverlay::tick`] on a ~16 ms timer
//! while [`WinOverlay::animating`] says so.

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};

use slop_engine::Severity;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassExW, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, UpdateLayeredWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::geometry::{dots, wave, Rect};
use crate::{look, model_bar, model_rgb, LineStyle, Mark, MarkKind, MarkStyle, Overlay, PhraseLine, MODEL_DOT, MODEL_SOLID};

/// Underline thickness at 100% scaling, pixels.
const THICKNESS: f64 = 2.0;
/// Fade durations (ms) when what's under the marks moves, and back in.
const FADE_OUT_MS: f64 = 120.0;
const FADE_IN_MS: f64 = 180.0;
/// Low, medium, high, the paragraph style bar (gray), then the model's
/// purple (same as the Mac; the model's follows light or dark mode).
/// Phrase lines are the model's purple too (and follow dark mode with it):
/// their shape (wavy, dotted) shows strength.
const SEV_COLORS: [(f64, f64, f64); 5] = [
    crate::MODEL_RGB,
    crate::MODEL_RGB,
    crate::MODEL_RGB,
    crate::STYLE_RGB,
    crate::MODEL_RGB,
];
const BAR_INDEX: usize = 3;
/// Height and length of a strong phrase's wavy underline at 100%, pixels.
const WAVE_AMP: f64 = 2.0;
const WAVE_PERIOD: f64 = 6.0;
const MODEL_INDEX: usize = 4;

/// Apps are in dark mode: model lines use the lighter purple.
fn dark_mode() -> bool {
    super::win::apps_dark()
}
const BAR_HIT_PAD: f64 = 5.0;

/// How far past a text line the pointer still counts as on its mark
/// (above, below), in points, so pointing at the line drawn just under
/// the text opens the card. The same as the extensions' hover areas.
const UNDER_PAD: (f64, f64) = (2.0, 4.0);
const MODEL_PAD_BELOW: f64 = 7.0;

/// A line rect (top-left origin) grown by `above` and `below`.
fn hover_area(r: Rect, above: f64, below: f64) -> Rect {
    Rect::new(r.x, r.y - above, r.w, r.h + above + below)
}
const OPACITY: f64 = 0.9;

/// A drawn mark with its hit rect (screen pixels).
pub struct Placed {
    pub hit: Rect,
    /// Where a click opens the card (the bar itself in the bar style).
    pub click: Rect,
    pub mark: Mark,
    clip: Rect,
}

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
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

/// The Tells card (hover tooltip) while it's shown, 0 otherwise. The overlay
/// moves itself to the top of the topmost band on every redraw, which would
/// otherwise put the underlines over a card that's already open.
pub(crate) static CARD_ON_TOP: AtomicIsize = AtomicIsize::new(0);
/// The draft chip and its card (0: none), kept above the marks too.
pub(crate) static CHIP_ON_TOP: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];

pub struct WinOverlay {
    hwnd: HWND,
    placed: Vec<Placed>,
    surface: Option<Surface>,
    origin: (i32, i32),
    /// Current and target opacity, 0..=1.
    alpha: f64,
    target: f64,
    /// When the current fade began, and the opacity it began from. Steps
    /// go by the clock, so a timer that fires late (the UI thread busy, a
    /// flood of input) doesn't stretch the fade.
    fade_from: (std::time::Instant, f64),
    shown: bool,
    /// Phrase underline thickness at 100% scaling, pixels.
    thickness: f64,
    /// Colors picked in settings (low, medium, high, style bar). A phrase
    /// color left at the model's purple follows dark mode with it.
    picked: [(f64, f64, f64); 4],
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

/// A layered, click-through, topmost tool window that never activates and
/// is excluded from screen capture.
pub(crate) fn make_window(
    class: PCWSTR,
    layered: bool,
    proc_: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
) -> HWND {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_.unwrap_or(wndproc)),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mut ex = WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if layered {
            ex |= WS_EX_LAYERED;
        }
        let h = CreateWindowExW(
            ex,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap_or_default();
        // TELLS_DEBUG_CAPTURE=1 keeps the marks in screenshots (testing).
        if std::env::var_os("TELLS_DEBUG_CAPTURE").is_none() {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        }
        h
    }
}

/// Effective scale (1.0 at 96 dpi) of the display holding a point.
pub fn scale_at(x: f64, y: f64) -> f64 {
    unsafe {
        let m = MonitorFromPoint(
            POINT {
                x: x as i32,
                y: y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            dx as f64 / 96.0
        } else {
            1.0
        }
    }
}

/// Screen rect and work area (without the taskbar) of the display holding
/// a point.
pub fn monitor_at(x: f64, y: f64) -> Option<(Rect, Rect)> {
    unsafe {
        let m = MonitorFromPoint(
            POINT {
                x: x as i32,
                y: y as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(m, &mut mi).as_bool().then(|| {
            (
                super::win::to_rect(mi.rcMonitor),
                super::win::to_rect(mi.rcWork),
            )
        })
    }
}

fn sev_index(s: Severity) -> usize {
    match s {
        Severity::Low => 0,
        Severity::Medium => 1,
        Severity::High => 2,
    }
}

fn same_rgb(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.005 && (a.1 - b.1).abs() < 0.005 && (a.2 - b.2).abs() < 0.005
}

fn clip_rect(a: &Rect, b: &Rect) -> Option<Rect> {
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

impl Default for WinOverlay {
    fn default() -> Self {
        Self::new()
    }
}

impl WinOverlay {
    pub fn new() -> Self {
        Self {
            hwnd: make_window(w!("TellsOverlay"), true, None),
            placed: Vec::new(),
            surface: None,
            origin: (0, 0),
            alpha: 0.0,
            target: 0.0,
            fade_from: (std::time::Instant::now(), 0.0),
            shown: false,
            thickness: THICKNESS,
            picked: [SEV_COLORS[0], SEV_COLORS[1], SEV_COLORS[2], SEV_COLORS[3]],
        }
    }

    /// Underline thickness (pixels at 100%) and mark colors (sRGB 0..1):
    /// low, medium, high strength, then the paragraph style bar. Applies
    /// from the next `show`.
    pub fn set_style(&mut self, thickness: f64, colors: [[f64; 3]; 4]) {
        self.thickness = thickness.clamp(1.0, 4.0);
        for (c, n) in self.picked.iter_mut().zip(colors) {
            *c = (n[0], n[1], n[2]);
        }
    }

    fn fade_to(&mut self, target: f64) {
        if self.target != target {
            self.target = target;
            self.fade_from = (std::time::Instant::now(), self.alpha);
        }
    }

    /// Take the marks off screen at once, without a fade (the text under
    /// them is moving). The next `show` brings them back.
    pub fn clear_now(&mut self) {
        if self.placed.is_empty() || (self.alpha == 0.0 && self.target == 0.0) {
            return;
        }
        self.target = 0.0;
        self.alpha = 0.0;
        self.blend();
    }

    pub fn placed(&self) -> &[Placed] {
        &self.placed
    }

    /// Mark under a screen point, with its hit rect: the hover area.
    pub fn mark_at(&self, x: f64, y: f64) -> Option<(Rect, &Placed)> {
        self.find(x, y, false)
    }

    /// Mark a click at a screen point lands on. Stricter than the hover
    /// area: in the bar style only the bar (and a few points around it)
    /// counts, not the paragraph's text beside it.
    pub fn mark_clicked_at(&self, x: f64, y: f64) -> Option<(Rect, &Placed)> {
        self.find(x, y, true)
    }

    fn find(&self, x: f64, y: f64, click: bool) -> Option<(Rect, &Placed)> {
        if self.target == 0.0 {
            return None;
        }
        let at = |p: &Placed| {
            let area = if click { p.click } else { p.hit };
            (area.contains(x, y) && p.clip.contains(x, y)).then_some(p.hit)
        };
        // A phrase underline wins over the bar's wider strip.
        let pick = |kind: MarkKind| {
            self.placed
                .iter()
                .filter(|p| p.mark.kind == kind)
                .find_map(|p| at(p).map(|hit| (hit, p)))
        };
        pick(MarkKind::Underline)
            .or_else(|| pick(MarkKind::Model))
            .or_else(|| pick(MarkKind::ModelBar))
            .or_else(|| pick(MarkKind::Bar))
    }

    /// Start fading out. The marks stay where they are; the next `show`
    /// brings them back at fresh positions.
    pub fn fade_out(&mut self) {
        if !self.placed.is_empty() {
            self.fade_to(0.0);
        }
    }

    pub fn fade_in(&mut self) {
        if !self.placed.is_empty() {
            self.fade_to(1.0);
        }
    }

    /// A fade is under way: call [`Self::tick`] again in ~16 ms.
    pub fn animating(&self) -> bool {
        self.shown && (self.alpha - self.target).abs() > 1e-3
    }

    /// One fade step. Returns whether more steps are needed.
    pub fn tick(&mut self) -> bool {
        if !self.animating() {
            return false;
        }
        let (start, from) = self.fade_from;
        let dur = if self.target > from {
            FADE_IN_MS
        } else {
            FADE_OUT_MS
        };
        let full = (self.target - from).abs().max(1e-3);
        let t = (start.elapsed().as_secs_f64() * 1000.0 / (dur * full)).min(1.0);
        self.alpha = from + (self.target - from) * t;
        self.blend();
        self.animating()
    }

    /// Screen frame of the display holding a point.
    pub fn screen_at(&self, x: f64, y: f64) -> Option<Rect> {
        monitor_at(x, y).map(|m| m.0)
    }

    pub fn is_visible(&self) -> bool {
        !self.placed.is_empty()
    }

    fn blend(&self) {
        let Some(s) = &self.surface else { return };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (self.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&POINT {
                    x: self.origin.0,
                    y: self.origin.1,
                }),
                Some(&SIZE { cx: s.w, cy: s.h }),
                Some(s.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn surface(&mut self, w: i32, h: i32) -> Option<*mut u8> {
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
            let Ok(bmp) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            self.surface = Some(Surface { dc, bmp, old, w, h });
            (!bits.is_null()).then_some(bits as *mut u8)
        }
    }
}

impl Overlay for WinOverlay {
    fn show(&mut self, marks: &[Mark]) {
        let was_empty = self.placed.is_empty();
        self.placed.clear();
        // (drawn rect, color slot) per mark, clipped to its scroll area.
        let mut draw: Vec<(Rect, usize)> = Vec::new();
        let model_color = model_rgb(dark_mode());
        let bars;
        let marks = if look().style == MarkStyle::LeftBar {
            bars = crate::to_left_bars(marks);
            &bars[..]
        } else {
            marks
        };
        for m in marks {
            let scale = scale_at(m.rect.x + m.rect.w / 2.0, m.rect.y + m.rect.h / 2.0);
            let mut click = None;
            let (shapes, slot, hit) = match m.kind {
                MarkKind::Underline => {
                    let t = (self.thickness * scale).round().max(1.0);
                    let line = Rect::new(m.rect.x, m.rect.max_y() - 1.0 - t, m.rect.w, t);
                    let shapes = match PhraseLine::of(m.severity) {
                        // Top-left origin: the wave dips from the line down
                        // to just above the model's line.
                        PhraseLine::Wavy => wave(
                            line,
                            (WAVE_AMP * scale).round(),
                            (WAVE_PERIOD * scale).round(),
                        ),
                        PhraseLine::Dotted => dots(line),
                        // Mild phrases: on the card only.
                        PhraseLine::None => continue,
                    };
                    // The line sits under the text: the pointer on it counts.
                    (shapes, sev_index(m.severity), hover_area(m.rect, UNDER_PAD.0 * scale, UNDER_PAD.1 * scale))
                }
                MarkKind::Bar => {
                    // Style bars: gray dots, never mistaken for a model flag.
                    let w = (m.rect.w * scale).round().max(m.rect.w);
                    let bar = Rect::new(m.rect.max_x() - w, m.rect.y, w, m.rect.h);
                    let pad = BAR_HIT_PAD * scale;
                    (
                        dots(bar),
                        BAR_INDEX,
                        Rect::new(bar.x - pad, bar.y, bar.w + 2.0 * pad, bar.h),
                    )
                }
                MarkKind::Model => {
                    // Just below where a phrase underline sits, so both show.
                    let y = m.rect.max_y() + 1.0;
                    let shapes = match LineStyle::of(m.severity) {
                        LineStyle::Solid => {
                            vec![Rect::new(m.rect.x, y, m.rect.w, (MODEL_SOLID * scale).round().max(2.0))]
                        }
                        LineStyle::Dotted => {
                            dots(Rect::new(m.rect.x, y, m.rect.w, (MODEL_DOT * scale).round().max(2.0)))
                        }
                    };
                    (shapes, MODEL_INDEX, hover_area(m.rect, 0.0, MODEL_PAD_BELOW * scale))
                }
                MarkKind::ModelBar => {
                    // The "Left bar" style: one bar beside the paragraph,
                    // which is the hover area.
                    let bar = model_bar(m.rect, m.clip, scale);
                    let shapes = match LineStyle::of(m.severity) {
                        LineStyle::Solid => vec![bar],
                        LineStyle::Dotted => dots(bar),
                    };
                    let pad = BAR_HIT_PAD * scale;
                    click = Some(Rect::new(bar.x - pad, m.rect.y, bar.w + 2.0 * pad, m.rect.h));
                    let hit = m.rect.union(&Rect::new(bar.x - pad, m.rect.y, m.rect.x - bar.x + pad, m.rect.h));
                    (shapes, MODEL_INDEX, hit)
                }
            };
            for shape in &shapes {
                if let Some(r) = clip_rect(shape, &m.clip) {
                    draw.push((r, slot));
                }
            }
            self.placed.push(Placed {
                hit,
                click: click.unwrap_or(hit),
                mark: m.clone(),
                clip: m.clip,
            });
        }
        let Some(ext) = draw.iter().map(|d| d.0).reduce(|a, b| a.union(&b)) else {
            self.hide();
            return;
        };
        let (x0, y0) = (ext.x.floor() as i32, ext.y.floor() as i32);
        let w = (ext.max_x().ceil() as i32 - x0).max(1);
        let h = (ext.max_y().ceil() as i32 - y0).max(1);
        self.surface = None;
        let Some(bits) = self.surface(w, h) else {
            return;
        };
        let px = unsafe { std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize) };
        for (r, slot) in &draw {
            let (cr, cg, cb) = match *slot {
                // One color for every mark; the style bar keeps its gray.
                BAR_INDEX if !same_rgb(self.picked[BAR_INDEX], crate::MODEL_RGB) => self.picked[BAR_INDEX],
                _ => model_color,
            };
            let a = OPACITY;
            let pixel = [
                (cb * a * 255.0) as u8,
                (cg * a * 255.0) as u8,
                (cr * a * 255.0) as u8,
                (a * 255.0) as u8,
            ];
            let xa = (r.x.round() as i32 - x0).clamp(0, w);
            let xb = (r.max_x().round() as i32 - x0).clamp(0, w);
            let ya = (r.y.round() as i32 - y0).clamp(0, h);
            let yb = (r.max_y().round() as i32 - y0).clamp(0, h);
            for y in ya..yb {
                let row = (y * w) as usize * 4;
                for x in xa..xb {
                    let i = row + x as usize * 4;
                    px[i..i + 4].copy_from_slice(&pixel);
                }
            }
        }
        self.origin = (x0, y0);
        // Nothing was on screen: come in with a fade rather than a pop.
        if was_empty || !self.shown {
            self.alpha = 0.0;
        }
        self.fade_to(1.0);
        self.blend();
        unsafe {
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
            // Stay above other topmost windows that came up meanwhile.
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
            // Tells' own card and draft chip stay above its marks.
            for card in [
                CARD_ON_TOP.load(Ordering::Relaxed),
                CHIP_ON_TOP[0].load(Ordering::Relaxed),
                CHIP_ON_TOP[1].load(Ordering::Relaxed),
            ] {
                if card == 0 {
                    continue;
                }
                let _ = SetWindowPos(
                    HWND(card as *mut _),
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }

    fn hide(&mut self) {
        self.placed.clear();
        self.alpha = 0.0;
        self.target = 0.0;
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
        self.surface = None;
    }

    fn screens_changed(&mut self) {
        self.hide();
    }
}
