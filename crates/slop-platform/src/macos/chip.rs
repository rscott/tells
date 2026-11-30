//! "Check my drafts": a small chip on a corner of the text box being typed
//! in, showing the draft's verdict, and the card it opens listing the lines
//! that read as AI. Both are Tells' own non-activating panels: clicking or
//! dragging the chip never takes focus from the app being typed in, and
//! nothing here touches the app's text or its Send button.
//!
//! The chip stays small and out of the way: an aqua dot while the draft
//! reads as the person's own, a purple dot with a count once lines read as
//! AI; clicking it opens the card with the rest. It fades while keys are going,
//! moves off the caret, and can be dragged; where it goes is
//! [`crate::chip_spot`]'s job, shared with the Chrome extension.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSColor, NSFont, NSPanel, NSScreen, NSTextField, NSView};
use objc2_foundation::{NSPoint, NSString};
use slop_engine::Severity;

use super::overlay::make_panel;
use super::{from_ns, to_ns};
use crate::chip_spot::{self, ChipSpot, CHIP_H};
use crate::geometry::{ax_to_cocoa, Rect};
use crate::DraftView;

const CHIP_PAD: f64 = 7.0;
const DOT: f64 = 8.0;
const CARD_W: f64 = 340.0;
const PAD: f64 = 12.0;
/// Opacity while the person is typing.
const FADED: f64 = 0.3;
/// Pointer travel before a press on the chip becomes a drag.
const DRAG_START: f64 = 4.0;

struct Drag {
    /// Pointer and chip origin at the press (AppKit coordinates).
    start: (f64, f64),
    origin: (f64, f64),
    moved: bool,
}

pub struct DraftChip {
    mtm: MainThreadMarker,
    chip: Retained<NSPanel>,
    label: Retained<NSTextField>,
    dot: Retained<NSView>,
    card: Retained<NSPanel>,
    view: Option<DraftView>,
    card_open: bool,
    /// Where it was dragged to in this app; `None`: the default corner.
    spot: Option<ChipSpot>,
    hover: bool,
    faded: bool,
    drag: Option<Drag>,
}

fn srgb(r: f64, g: f64, b: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
}

/// Lines read as AI (medium or strong): the chip turns purple and counts.
fn reads_ai(level: Option<Severity>) -> bool {
    matches!(level, Some(Severity::Medium | Severity::High))
}

fn mix(c: (f64, f64, f64), to: f64, t: f64) -> (f64, f64, f64) {
    (c.0 + (to - c.0) * t, c.1 + (to - c.1) * t, c.2 + (to - c.2) * t)
}

/// (background, text/dot). Aqua green while the draft reads as the
/// person's own (mild lines included); once lines read as AI, the mark
/// color picked in settings (purple by default), deeper for strong lines.
fn colors(level: Option<Severity>) -> ((f64, f64, f64), (f64, f64, f64)) {
    let c = crate::model_rgb(false);
    match level {
        None | Some(Severity::Low) => (HUMAN_BG, HUMAN_FG),
        Some(Severity::Medium) => (mix(c, 1.0, 0.92), mix(c, 0.0, 0.1)),
        Some(Severity::High) => (mix(c, 1.0, 0.85), mix(c, 0.0, 0.3)),
    }
}

/// The chip's aqua green (#0D8C80 on #E0F7F2), on every surface.
const HUMAN_FG: (f64, f64, f64) = (0x0D as f64 / 255.0, 0x8C as f64 / 255.0, 0x80 as f64 / 255.0);
const HUMAN_BG: (f64, f64, f64) = (0xE0 as f64 / 255.0, 0xF7 as f64 / 255.0, 0xF2 as f64 / 255.0);

fn dot_color(s: Severity) -> (f64, f64, f64) {
    crate::level_rgb(s, false)
}

fn round(v: &NSView, radius: f64, bg: (f64, f64, f64), border: Option<(f64, f64, f64)>) {
    v.setWantsLayer(true);
    if let Some(layer) = v.layer() {
        layer.setBackgroundColor(Some(&srgb(bg.0, bg.1, bg.2).CGColor()));
        layer.setCornerRadius(radius);
        if let Some(b) = border {
            layer.setBorderWidth(0.5);
            layer.setBorderColor(Some(&srgb(b.0, b.1, b.2).CGColor()));
        }
    }
}

fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height)
}

/// AppKit frame of the display holding most of `r` (AppKit coordinates).
fn screen_for(mtm: MainThreadMarker, r: Rect) -> Option<Rect> {
    NSScreen::screens(mtm)
        .iter()
        .map(|s| from_ns(s.visibleFrame()))
        .max_by(|a, b| r.intersection_area(a).total_cmp(&r.intersection_area(b)))
}

impl DraftChip {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let chip = make_panel(mtm, Rect::new(0.0, 0.0, CHIP_H, CHIP_H));
        chip.setIgnoresMouseEvents(false);
        chip.setBecomesKeyOnlyIfNeeded(true);
        chip.setHasShadow(true);
        super::overlay::above_marks(&chip);
        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize_weight(12.0, unsafe {
            objc2_app_kit::NSFontWeightSemibold
        })));
        let dot = NSView::new(mtm);
        if let Some(v) = chip.contentView() {
            v.addSubview(&dot);
            v.addSubview(&label);
        }
        let card = make_panel(mtm, Rect::new(0.0, 0.0, CARD_W, 100.0));
        card.setIgnoresMouseEvents(false);
        card.setBecomesKeyOnlyIfNeeded(true);
        card.setHasShadow(true);
        super::overlay::above_marks(&card);
        Self {
            mtm,
            chip,
            label,
            dot,
            card,
            view: None,
            card_open: false,
            spot: None,
            hover: false,
            faded: false,
            drag: None,
        }
    }

    pub fn is_shown(&self) -> bool {
        self.view.is_some()
    }

    /// The app the chip is showing for (its id), for the spot it's saved under.
    pub fn app(&self) -> Option<&str> {
        self.view.as_ref().map(|v| v.app.as_str())
    }

    /// Is this AppKit window number the chip's (for clicks)?
    pub fn is_chip_window(&self, n: isize) -> bool {
        self.view.is_some() && self.chip.windowNumber() == n
    }

    /// Is this AppKit window number the chip's or its card's?
    pub fn owns_window(&self, n: isize) -> bool {
        self.view.is_some() && (self.chip.windowNumber() == n || self.card.windowNumber() == n)
    }

    /// The chip's frame (AppKit coordinates) while shown.
    pub fn frame(&self) -> Option<Rect> {
        self.view.as_ref().map(|_| from_ns(self.chip.frame()))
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
            self.layout_chip();
        }
    }

    /// Keys are going: fade the chip so it doesn't pull the eye.
    pub fn set_faded(&mut self, faded: bool) {
        if self.faded != faded {
            self.faded = faded;
            self.layout_chip();
        }
    }

    pub fn show(&mut self, view: DraftView) {
        if self.view.as_ref() == Some(&view) {
            return;
        }
        self.view = Some(view);
        self.layout_chip();
        self.chip.orderFrontRegardless();
        if self.card_open {
            self.layout_card();
        }
    }

    /// Size, color and place the chip for the current view and state.
    fn layout_chip(&mut self) {
        let Some(view) = self.view.as_ref() else { return };
        // Always the dot (and count): the card, on click, says the rest.
        let text = if reads_ai(view.level) && !view.lines.is_empty() {
            view.lines.len().to_string()
        } else {
            String::new()
        };
        let (w, tw, th) = if text.is_empty() {
            (CHIP_H, 0.0, 0.0)
        } else {
            self.label.setStringValue(&NSString::from_str(&text));
            let tw = self.label.fittingSize().width.ceil();
            let th = self.label.fittingSize().height.ceil();
            (CHIP_PAD + DOT + 4.0 + tw + CHIP_PAD, tw, th)
        };
        let (bg, fg) = colors(view.level);
        self.label.setTextColor(Some(&srgb(fg.0, fg.1, fg.2)));
        self.label.setHidden(text.is_empty());
        if let Some(v) = self.chip.contentView() {
            round(&v, CHIP_H / 2.0, bg, Some(fg));
        }
        let dot_x = if text.is_empty() { (CHIP_H - DOT) / 2.0 } else { CHIP_PAD };
        self.dot
            .setFrame(to_ns(Rect::new(dot_x, (CHIP_H - DOT) / 2.0, DOT, DOT)));
        round(&self.dot, DOT / 2.0, fg, None);
        if !text.is_empty() {
            self.label.setFrame(to_ns(Rect::new(
                CHIP_PAD + DOT + 4.0,
                (CHIP_H - th) / 2.0,
                tw,
                th,
            )));
        }
        let frame = if self.drag.is_some() {
            // Mid-drag the chip stays under the pointer.
            let f = from_ns(self.chip.frame());
            Rect::new(f.x, f.y, w, CHIP_H)
        } else {
            let (ax_x, ax_y) = chip_spot::place(view.anchor, w, self.spot, view.caret);
            let mut c = ax_to_cocoa(Rect::new(ax_x, ax_y, w, CHIP_H), primary_height(self.mtm));
            if let Some(s) = screen_for(self.mtm, c) {
                c.x = c.x.clamp(s.x + 4.0, (s.max_x() - w - 4.0).max(s.x + 4.0));
                c.y = c.y.clamp(s.y + 4.0, (s.max_y() - CHIP_H - 4.0).max(s.y + 4.0));
            }
            c
        };
        self.chip.setFrame_display(to_ns(frame), true);
        let dim = self.faded && !self.hover && self.drag.is_none();
        self.chip.setAlphaValue(if dim { FADED } else { 1.0 });
    }

    /// A press on the chip, at `p` (AppKit coordinates). A click opens the
    /// card; moving past a few points drags the chip instead.
    pub fn drag_begin(&mut self, p: NSPoint) {
        if self.view.is_none() {
            return;
        }
        let f = from_ns(self.chip.frame());
        self.drag = Some(Drag {
            start: (p.x, p.y),
            origin: (f.x, f.y),
            moved: false,
        });
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn drag_move(&mut self, p: NSPoint) {
        let Some(d) = self.drag.as_mut() else { return };
        let (dx, dy) = (p.x - d.start.0, p.y - d.start.1);
        if !d.moved && dx.hypot(dy) < DRAG_START {
            return;
        }
        let first = !d.moved;
        d.moved = true;
        let at = NSPoint::new(d.origin.0 + dx, d.origin.1 + dy);
        if first {
            self.close_card();
            self.layout_chip();
        }
        self.chip.setFrameOrigin(at);
    }

    /// The press ended. `None`: it was a click. `Some(spot)`: the chip was
    /// dropped, standing for `spot` on this box (`Some(None)`: back home).
    pub fn drag_end(&mut self) -> Option<Option<ChipSpot>> {
        let d = self.drag.take()?;
        if !d.moved {
            return None;
        }
        let Some(view) = self.view.as_ref() else {
            return Some(self.spot);
        };
        let f = ax_to_cocoa(from_ns(self.chip.frame()), primary_height(self.mtm));
        let spot = chip_spot::spot_from_drop(view.anchor, f);
        self.spot = spot;
        self.layout_chip();
        Some(spot)
    }

    pub fn hide(&mut self) {
        if self.view.take().is_some() {
            self.chip.orderOut(None);
        }
        self.hover = false;
        self.faded = false;
        self.drag = None;
        self.close_card();
    }

    pub fn close_card(&mut self) {
        if self.card_open {
            self.card.orderOut(None);
            self.card_open = false;
        }
    }

    /// Click on the chip: open or close the card.
    pub fn toggle_card(&mut self) {
        if self.card_open {
            self.close_card();
        } else if self.view.is_some() {
            self.card_open = true;
            self.layout_card();
        }
    }

    /// (Re)build the card's contents and place it above the chip.
    fn layout_card(&mut self) {
        let Some(view) = self.view.clone() else { return };
        let mtm = self.mtm;
        let Some(root) = self.card.contentView() else { return };
        for v in root.subviews().iter() {
            v.removeFromSuperview();
        }
        round(&root, 10.0, (1.0, 1.0, 1.0), Some((0.80, 0.80, 0.83)));
        if let Some(layer) = root.layer() {
            layer.setBackgroundColor(Some(&NSColor::windowBackgroundColor().CGColor()));
            layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
        }
        let inner = CARD_W - 2.0 * PAD;
        // Built top-down as (view, height, indent, gap above), placed
        // bottom-up once the total height is known.
        let mut rows: Vec<(Retained<NSView>, f64, f64, f64)> = Vec::new();
        let text = |s: &str, size: f64, bold: bool, secondary: bool, width: f64| {
            let f = NSTextField::wrappingLabelWithString(&NSString::from_str(s), mtm);
            let font = if bold {
                NSFont::boldSystemFontOfSize(size)
            } else {
                NSFont::systemFontOfSize(size)
            };
            f.setFont(Some(&font));
            if secondary {
                f.setTextColor(Some(&NSColor::secondaryLabelColor()));
            }
            f.setPreferredMaxLayoutWidth(width);
            let h = f.cell().map_or(16.0, |c| {
                c.cellSizeForBounds(to_ns(Rect::new(0.0, 0.0, width, 2000.0)))
                    .height
            });
            (f, h)
        };
        let title = if view.lines.is_empty() && view.whole.is_none() {
            "Nothing here reads as AI"
        } else {
            "Before you send"
        };
        let (t, h) = text(title, 13.0, true, false, inner);
        rows.push((Retained::into_super(Retained::into_super(t)), h, 0.0, 0.0));
        if let Some(w) = &view.whole {
            let msg = format!("The draft as a whole reads like AI writing. {w}");
            let (t, h) = text(&msg, 12.0, false, true, inner);
            rows.push((Retained::into_super(Retained::into_super(t)), h, 0.0, 4.0));
        }
        let indent = DOT + 8.0;
        // (row, color): a dot beside each quoted line.
        let mut dots: Vec<(usize, (f64, f64, f64))> = Vec::new();
        for (quote, hint, sev) in &view.lines {
            let (q, qh) = text(&format!("\u{201c}{quote}\u{201d}"), 12.0, false, false, inner - indent);
            dots.push((rows.len(), dot_color(*sev)));
            rows.push((Retained::into_super(Retained::into_super(q)), qh, indent, 8.0));
            let (hn, hh) = text(hint, 12.0, false, true, inner - indent);
            rows.push((Retained::into_super(Retained::into_super(hn)), hh, indent, 1.0));
        }
        let (f, fh) = text("Tells only reads your draft. It never changes it.", 11.0, false, true, inner);
        f.setTextColor(Some(&NSColor::tertiaryLabelColor()));
        rows.push((Retained::into_super(Retained::into_super(f)), fh, 0.0, 10.0));
        let total: f64 = PAD + rows.iter().map(|r| r.1 + r.3).sum::<f64>() + PAD;
        let mut y = total - PAD;
        for (i, (v, h, ind, gap)) in rows.iter().enumerate() {
            y -= gap + h;
            v.setFrame(to_ns(Rect::new(PAD + ind, y, inner - ind, *h)));
            root.addSubview(v);
            if let Some((_, c)) = dots.iter().find(|d| d.0 == i) {
                // Level with the quote's first line.
                let dot = NSView::new(mtm);
                dot.setFrame(to_ns(Rect::new(PAD, y + h - DOT - 4.0, DOT, DOT)));
                round(&dot, DOT / 2.0, *c, None);
                root.addSubview(&dot);
            }
        }
        let chip = from_ns(self.chip.frame());
        let mut x = chip.max_x() - CARD_W;
        let mut cy = chip.max_y() + 6.0;
        if let Some(s) = screen_for(mtm, chip) {
            if cy + total > s.max_y() {
                cy = chip.y - 6.0 - total;
            }
            x = x.clamp(s.x + 4.0, (s.max_x() - CARD_W - 4.0).max(s.x + 4.0));
        }
        self.card
            .setFrame_display(to_ns(Rect::new(x, cy, CARD_W, total)), true);
        self.card.orderFrontRegardless();
    }
}
