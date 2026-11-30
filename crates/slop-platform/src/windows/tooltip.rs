//! Hover tooltip: a small topmost popup placed by the cursor. With a "why"
//! card it lays the card out as the Mac and the Chrome extension do: the
//! verdict with a sample of the model's line, how often human writing
//! scores as high, what tipped it, "A hint, not proof." and the pills. Without one, the mark's name in bold and its explanation.
//! Click-through, never takes focus, left out of screen captures.

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, GetDC, GetStockObject, InvalidateRect, Rectangle, ReleaseDC, RoundRect,
    SelectObject, SetBkMode, SetTextColor, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER,
    DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FW_BOLD,
    FW_SEMIBOLD, HFONT, HGDIOBJ, LOGFONTW, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, GWL_EXSTYLE, HWND_TOPMOST, MA_NOACTIVATE, WM_MOUSEACTIVATE,
    WS_EX_TRANSPARENT,
    NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_PAINT,
};

use super::overlay::{make_window, monitor_at, scale_at, CARD_ON_TOP};
use std::sync::atomic::Ordering;
use crate::{model_rgb, DraftView, ItemColor, Rect, WhyCard, HINT, STYLE_RGB};

const WIDTH: f64 = 340.0;
const PAD: f64 = 8.0;
const GAP: f64 = 4.0;
/// The card's width and padding, as on the Mac.
const CARD_W: f64 = 330.0;
const CARD_PAD: f64 = 14.0;
/// The draft chip's card, as on the Mac.
const DRAFT_W: f64 = 340.0;
const DRAFT_PAD: f64 = 12.0;

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

/// One drawing step, in client pixels.
enum Op {
    Text { r: RECT, s: Vec<u16>, font: usize, color: u32, flags: DRAW_TEXT_FORMAT },
    /// A filled rounded rectangle; `border` draws a 2 px ring.
    Fill { r: RECT, color: u32, radius: i32, border: Option<u32> },
}

struct Content {
    ops: Vec<Op>,
    fonts: Vec<HFONT>,
    bg: u32,
    border: u32,
}

thread_local! {
    /// What each card window (by handle) shows.
    static CONTENT: RefCell<Vec<(isize, Content)>> = const { RefCell::new(Vec::new()) };
}

/// COLORREF from sRGB 0..1.
fn rgb(c: (f64, f64, f64)) -> u32 {
    let b = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u32;
    b(c.0) | (b(c.1) << 8) | (b(c.2) << 16)
}


/// Card colors (COLORREF), following the apps' light or dark mode.
struct Palette {
    bg: u32,
    border: u32,
    text: u32,
    body: u32,
    quiet: u32,
    pill: u32,
    model: (f64, f64, f64),
    dark: bool,
}

fn palette() -> Palette {
    let dark = super::win::apps_dark();
    if dark {
        Palette {
            bg: 0x002B_2B2B,
            border: 0x0050_5050,
            text: 0x00F0_F0F0,
            body: 0x00D6_D6D6,
            quiet: 0x00A8_A8A8,
            pill: 0x003D_3D3D,
            model: model_rgb(true),
            dark: true,
        }
    } else {
        Palette {
            bg: 0x00FA_FAFA,
            border: 0x00B4_B4B4,
            text: 0x001E_1E1E,
            body: 0x0044_4444,
            quiet: 0x0066_6666,
            pill: 0x00E6_E6E6,
            model: model_rgb(false),
            dark: false,
        }
    }
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The draft card takes clicks (so they don't reach the app under it)
    // but never focus.
    if m == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if m == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        CONTENT.with(|c| {
            if let Some((_, c)) = c.borrow().iter().find(|e| e.0 == h.0 as isize) {
                let mut rc = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(h, &mut rc);
                let bg = CreateSolidBrush(COLORREF(c.bg));
                FillRect(dc, &rc, bg);
                let _ = DeleteObject(bg.into());
                let pen = CreatePen(PS_SOLID, 1, COLORREF(c.border));
                let old_pen = SelectObject(dc, pen.into());
                let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                let _ = Rectangle(dc, rc.left, rc.top, rc.right, rc.bottom);
                SelectObject(dc, old_brush);
                SelectObject(dc, old_pen);
                let _ = DeleteObject(pen.into());
                SetBkMode(dc, TRANSPARENT);
                let old_font = SelectObject(dc, c.fonts[0].into());
                for op in &c.ops {
                    match op {
                        Op::Text { r, s, font, color, flags } => {
                            SelectObject(dc, c.fonts[*font].into());
                            SetTextColor(dc, COLORREF(*color));
                            let mut r = *r;
                            let mut s = s.clone();
                            DrawTextW(dc, &mut s, &mut r, *flags | DT_NOPREFIX);
                        }
                        Op::Fill { r, color, radius, border } => {
                            let brush = CreateSolidBrush(COLORREF(*color));
                            let pen = match border {
                                Some(b) => CreatePen(PS_SOLID, 2, COLORREF(*b)),
                                None => CreatePen(PS_SOLID, 1, COLORREF(*color)),
                            };
                            let ob = SelectObject(dc, brush.into());
                            let op_ = SelectObject(dc, pen.into());
                            let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
                            SelectObject(dc, ob);
                            SelectObject(dc, op_);
                            let _ = DeleteObject(brush.into());
                            let _ = DeleteObject(pen.into());
                        }
                    }
                }
                SelectObject(dc, old_font);
            }
        });
        let _ = EndPaint(h, &ps);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, wp, lp)
}

fn message_font(scale: f64, bold: bool) -> HFONT {
    font(scale, if bold { FW_BOLD.0 as i32 } else { 0 }, 1.0)
}

/// The system message font at `size` times its height, of `weight` (0:
/// regular).
fn font(scale: f64, weight: i32, size: f64) -> HFONT {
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
            LOGFONTW {
                lfHeight: -12,
                ..Default::default()
            }
        };
        // The metrics are for 96 dpi (this process is per-monitor aware).
        lf.lfHeight = (lf.lfHeight as f64 * scale * size).round() as i32;
        if weight > 0 {
            lf.lfWeight = weight;
        }
        CreateFontIndirectW(&lf)
    }
}

pub struct Tooltip {
    hwnd: HWND,
    shown: bool,
    /// The draft chip's card: clickable, and kept above the marks with the
    /// chip rather than as the hover card.
    draft: bool,
}

impl Default for Tooltip {
    fn default() -> Self {
        Self::new()
    }
}

impl Tooltip {
    pub fn new() -> Self {
        Self {
            hwnd: make_window(w!("TellsTooltip"), false, Some(proc_)),
            shown: false,
            draft: false,
        }
    }

    /// The "Check my drafts" card: takes clicks (never focus).
    pub fn new_draft() -> Self {
        let hwnd = make_window(w!("TellsDraftCard"), false, Some(proc_));
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !(WS_EX_TRANSPARENT.0 as isize));
        }
        super::overlay::CHIP_ON_TOP[1].store(hwnd.0 as isize, Ordering::Relaxed);
        Self { hwnd, shown: false, draft: true }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// The draft chip's card, above the chip at `chip` (screen pixels), or
    /// below it when there's no room: what reads as AI in the draft, line
    /// by line, as on the Mac.
    pub fn show_draft(&mut self, view: &DraftView, chip: Rect) {
        let (cx, cy) = (chip.x + chip.w / 2.0, chip.y + chip.h / 2.0);
        let scale = scale_at(cx, cy);
        let p = palette();
        let px = |v: f64| (v * scale).round() as i32;
        // 0 title, 1 body, 2 small.
        let fonts = vec![
            font(scale, FW_SEMIBOLD.0 as i32, 1.1),
            font(scale, 0, 1.0),
            font(scale, 0, 0.9),
        ];
        let width = px(DRAFT_W);
        let pad = px(DRAFT_PAD);
        let inner = width - 2 * pad;
        let mut ops = Vec::new();
        let mut y0 = pad;
        let text = |ops: &mut Vec<Op>, y0: i32, s: &str, font: usize, color: u32, x: i32, w: i32| {
            let s: Vec<u16> = s.encode_utf16().collect();
            let h = self.measure(fonts[font], &s, w, true);
            ops.push(Op::Text { r: rect(x, y0, w, h), s, font, color, flags: DT_WORDBREAK });
            h
        };
        let title = if view.lines.is_empty() && view.whole.is_none() {
            "Nothing here reads as AI"
        } else {
            "Before you send"
        };
        y0 += text(&mut ops, y0, title, 0, p.text, pad, inner);
        if let Some(w) = &view.whole {
            y0 += px(4.0);
            let msg = format!("The draft as a whole reads like AI writing. {w}");
            y0 += text(&mut ops, y0, &msg, 1, p.quiet, pad, inner);
        }
        let dot = px(8.0);
        let indent = dot + px(8.0);
        for (quote, hint, sev) in &view.lines {
            y0 += px(8.0);
            let q = format!("\u{201c}{quote}\u{201d}");
            let top = y0;
            let qh = text(&mut ops, y0, &q, 1, p.text, pad + indent, inner - indent);
            // Level with the quote's first line.
            let line_h = self.measure(fonts[1], &[b'X' as u16], inner, false);
            ops.push(Op::Fill {
                r: rect(pad, top + (line_h - dot) / 2, dot, dot),
                color: rgb(crate::level_rgb(*sev, p.dark)),
                radius: dot / 2,
                border: None,
            });
            y0 += qh + px(1.0);
            y0 += text(&mut ops, y0, hint, 1, p.quiet, pad + indent, inner - indent);
        }
        y0 += px(10.0);
        y0 += text(&mut ops, y0, "Tells only reads your draft. It never changes it.", 2, p.quiet, pad, inner);
        let h = y0 + pad;
        let work = monitor_at(cx, cy).map_or(Rect::new(chip.x, chip.y, 4000.0, 4000.0), |m| m.1);
        let gap = 6.0 * scale;
        let mut x = chip.max_x() - width as f64;
        let mut y = chip.y - gap - h as f64;
        if y < work.y {
            y = chip.max_y() + gap;
        }
        x = x.clamp(work.x + 4.0, (work.max_x() - width as f64 - 4.0).max(work.x + 4.0));
        self.present_at(Content { ops, fonts, bg: p.bg, border: p.border }, width, h, x, y);
    }

    /// Show `name` and `why` by the cursor at screen point (x, y).
    pub fn show(&mut self, name: &str, why: &str, x: f64, y: f64) {
        let scale = scale_at(x, y);
        let p = palette();
        let fonts = vec![message_font(scale, true), message_font(scale, false)];
        let width = (WIDTH * scale) as i32;
        let pad = (PAD * scale) as i32;
        let inner = width - 2 * pad;
        let name_s: Vec<u16> = name.encode_utf16().collect();
        let why_s: Vec<u16> = why.encode_utf16().collect();
        let name_h = self.measure(fonts[0], &name_s, inner, true);
        let why_h = self.measure(fonts[1], &why_s, inner, true);
        let top2 = pad + name_h + pad / 2;
        let ops = vec![
            Op::Text { r: rect(pad, pad, inner, name_h), s: name_s, font: 0, color: p.text, flags: DT_WORDBREAK },
            Op::Text { r: rect(pad, top2, inner, why_h), s: why_s, font: 1, color: p.body, flags: DT_WORDBREAK },
        ];
        let h = top2 + why_h + pad;
        self.present(Content { ops, fonts, bg: p.bg, border: p.border }, width, h, x, y, scale);
    }

    /// Show the "why" card by the cursor at screen point (x, y).
    pub fn show_card(&mut self, card: &WhyCard, x: f64, y: f64) {
        let scale = scale_at(x, y);
        let p = palette();
        let px = |v: f64| (v * scale).round() as i32;
        // 0 title, 1 body, 2 small.
        let fonts = vec![
            font(scale, FW_SEMIBOLD.0 as i32, 1.1),
            font(scale, 0, 1.0),
            font(scale, 0, 0.9),
        ];
        let width = px(CARD_W);
        let pad = px(CARD_PAD);
        let inner = width - 2 * pad;
        let mut ops = Vec::new();
        let mut y0 = pad;
        let text = |ops: &mut Vec<Op>, y0: &mut i32, s: &str, font: usize, color: u32, x: i32, w: i32, wrap: bool| {
            let s: Vec<u16> = s.encode_utf16().collect();
            let h = self.measure(fonts[font], &s, w, wrap);
            let flags = if wrap { DT_WORDBREAK } else { DT_SINGLELINE | DT_END_ELLIPSIS };
            ops.push(Op::Text { r: rect(x, *y0, w, h), s, font, color, flags });
            h
        };
        let sample = px(28.0);
        let title_w = if card.line.is_some() { inner - sample - px(10.0) } else { inner };
        let h = text(&mut ops, &mut y0, &card.title, 0, p.text, pad, title_w, true);
        if let Some(style) = card.line {
            // A sample of the line under the text, beside the title.
            let tw = self.text_width(fonts[0], &card.title.encode_utf16().collect::<Vec<_>>());
            let x = pad + (tw + px(10.0)).min(title_w);
            let mid = y0 + h / 2;
            for r in crate::mark_sample(style, x as f64, mid as f64, sample as f64, scale) {
                ops.push(Op::Fill {
                    r: rect(r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32),
                    color: rgb(p.model),
                    radius: 0,
                    border: None,
                });
            }
        }
        y0 += h + px(6.0);
        if let Some(odds) = &card.odds {
            let h = text(&mut ops, &mut y0, odds, 2, p.quiet, pad, inner, true);
            y0 += h + px(8.0);
        }
        if let Some(fam) = &card.family {
            // Experimental family naming: its own line under the odds.
            let h = text(&mut ops, &mut y0, fam, 1, p.text, pad, inner, true);
            y0 += h + px(8.0);
        }
        if !card.items.is_empty() {
            let h = text(&mut ops, &mut y0, "What tipped it", 0, p.text, pad, inner, false);
            y0 += h + px(4.0);
            // One reason is the whole score: no share to show.
            let shares = card.items.len() > 1;
            let (dot, gap, pct_w) = (px(8.0), px(8.0), px(40.0));
            for (label, pct, color) in &card.items {
                let c = match color {
                    ItemColor::Level(s) => crate::level_rgb(*s, p.dark),
                    ItemColor::Model => p.model,
                    ItemColor::Style => STYLE_RGB,
                };
                let lw = inner - dot - gap - if shares { pct_w + px(4.0) } else { 0 };
                let row_h = text(&mut ops, &mut y0, label, 1, p.text, pad + dot + gap, lw, false);
                ops.push(Op::Fill {
                    r: rect(pad, y0 + (row_h - dot) / 2, dot, dot),
                    color: rgb(c),
                    radius: dot / 2,
                    border: None,
                });
                if shares {
                    ops.push(Op::Text {
                        r: rect(width - pad - pct_w, y0, pct_w, row_h),
                        s: format!("{pct}%").encode_utf16().collect(),
                        font: 1,
                        color: p.quiet,
                        flags: DT_SINGLELINE | DT_RIGHT,
                    });
                }
                y0 += row_h + px(3.0);
            }
            y0 += px(4.0);
        }
        if let Some(n) = &card.note {
            let h = text(&mut ops, &mut y0, n, 2, p.quiet, pad, inner, true);
            y0 += h + px(6.0);
        }
        if card.line.is_some() {
            let h = text(&mut ops, &mut y0, HINT, 2, p.quiet, pad, inner, true);
            y0 += h + px(6.0);
        }
        let mut x0 = pad;
        let mut pill_h = 0;
        for pill in &card.pills {
            let s: Vec<u16> = pill.encode_utf16().collect();
            let tw = self.text_width(fonts[2], &s);
            let lh = self.measure(fonts[2], &s, inner, false);
            let w = tw + px(16.0);
            if x0 + w > width - pad {
                break;
            }
            let ph = lh + px(4.0);
            ops.push(Op::Fill { r: rect(x0, y0, w, ph), color: p.pill, radius: ph / 2, border: None });
            ops.push(Op::Text { r: rect(x0, y0, w, ph), s, font: 2, color: p.quiet, flags: DT_SINGLELINE | DT_CENTER | DT_VCENTER });
            x0 += w + px(6.0);
            pill_h = pill_h.max(ph);
        }
        y0 += pill_h + pad;
        self.present(Content { ops, fonts, bg: p.bg, border: p.border }, width, y0, x, y, scale);
    }

    /// Height of `s` in `font` at `width` pixels.
    fn measure(&self, font: HFONT, s: &[u16], width: i32, wrap: bool) -> i32 {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let old = SelectObject(dc, font.into());
            let mut r = RECT { left: 0, top: 0, right: width, bottom: 0 };
            let mut v = s.to_vec();
            let flags = if wrap { DT_WORDBREAK } else { DT_SINGLELINE };
            DrawTextW(dc, &mut v, &mut r, DT_CALCRECT | flags | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(Some(self.hwnd), dc);
            r.bottom - r.top
        }
    }

    fn text_width(&self, font: HFONT, s: &[u16]) -> i32 {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let old = SelectObject(dc, font.into());
            let mut r = RECT::default();
            let mut v = s.to_vec();
            DrawTextW(dc, &mut v, &mut r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(Some(self.hwnd), dc);
            r.right - r.left
        }
    }

    /// Swap in `content` and show it `w` x `h` below-right of the cursor,
    /// inside the display's work area.
    fn present(&mut self, content: Content, width: i32, h: i32, x: f64, y: f64, scale: f64) {
        let work = monitor_at(x, y).map_or(Rect::new(x, y, 4000.0, 4000.0), |m| m.1);
        let gap = GAP * scale;
        let mut px = x + gap * 3.0;
        let mut py = y + gap * 5.0;
        if px + width as f64 > work.max_x() {
            px = (work.max_x() - width as f64).max(work.x);
        }
        if py + h as f64 > work.max_y() {
            py = (y - gap - h as f64).max(work.y);
        }
        self.present_at(content, width, h, px, py);
    }

    /// Swap in `content` and show it `w` x `h` with its top-left at (px, py).
    fn present_at(&mut self, content: Content, width: i32, h: i32, px: f64, py: f64) {
        let key = self.hwnd.0 as isize;
        CONTENT.with(|c| {
            let mut c = c.borrow_mut();
            let old = match c.iter_mut().find(|e| e.0 == key) {
                Some(e) => Some(std::mem::replace(&mut e.1, content)),
                None => {
                    c.push((key, content));
                    None
                }
            };
            if let Some(old) = old {
                for f in old.fonts {
                    unsafe {
                        let _ = DeleteObject(HGDIOBJ(f.0));
                    }
                }
            }
        });
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                px as i32,
                py as i32,
                width,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        if !self.draft {
            CARD_ON_TOP.store(self.hwnd.0 as isize, Ordering::Relaxed);
        }
        self.shown = true;
    }

    pub fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            if !self.draft {
                CARD_ON_TOP.store(0, Ordering::Relaxed);
            }
            self.shown = false;
        }
    }
}
