//! The hover "why" card: verdict with a sample of its line, how often
//! human writing scores as high, what tipped it (ranked, with shares), "A
//! hint, not proof.", model and sensitivity pills. No score or meter. A
//! non-activating, click-through panel.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSColor, NSFont, NSFontWeightMedium, NSFontWeightSemibold, NSPanel, NSTextField, NSView};
use objc2_foundation::{NSPoint, NSString};

use super::overlay::make_panel;
use super::{from_ns, to_ns};
use crate::{model_rgb, ItemColor, Rect, WhyCard, HINT, STYLE_RGB};

const W: f64 = 330.0;
const PAD: f64 = 14.0;
const DOT: f64 = 8.0;
/// Length of the line sample beside the title.
const SAMPLE: f64 = 28.0;

pub struct WhyPanel {
    mtm: MainThreadMarker,
    panel: Retained<NSPanel>,
    shown: Option<WhyCard>,
}

fn srgb(c: (f64, f64, f64), a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, a)
}

/// The card follows the system appearance (window background color).
fn dark_mode(mtm: MainThreadMarker) -> bool {
    use objc2_app_kit::{NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication};
    let names = objc2_foundation::NSArray::from_slice(&[unsafe { NSAppearanceNameAqua }, unsafe { NSAppearanceNameDarkAqua }]);
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names)
        .is_some_and(|n| n.isEqualToString(unsafe { NSAppearanceNameDarkAqua }))
}

fn layer_box(v: &NSView, bg: &NSColor, radius: f64) {
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setBackgroundColor(Some(&bg.CGColor()));
        l.setCornerRadius(radius);
    }
}

/// Width of the title's text on one line, for placing the line sample.
fn t_width(s: &str, mtm: MainThreadMarker) -> f64 {
    let f = NSTextField::labelWithString(&NSString::from_str(s), mtm);
    f.setFont(Some(&NSFont::systemFontOfSize_weight(14.0, unsafe { NSFontWeightSemibold })));
    f.fittingSize().width.ceil()
}

impl WhyPanel {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let panel = make_panel(mtm, Rect::new(0.0, 0.0, W, 100.0));
        panel.setHasShadow(true);
        super::overlay::above_marks(&panel);
        Self {
            mtm,
            panel,
            shown: None,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    pub fn showing(&self) -> Option<&WhyCard> {
        self.shown.as_ref()
    }

    /// AppKit global frame while shown.
    pub fn frame(&self) -> Option<Rect> {
        self.shown.as_ref().map(|_| from_ns(self.panel.frame()))
    }

    pub fn hide(&mut self) {
        if self.shown.take().is_some() {
            self.panel.orderOut(None);
        }
    }

    /// Show near an AppKit global point, kept on the display `screen`.
    pub fn show(&mut self, card: &WhyCard, at: NSPoint, screen: Rect) {
        let mtm = self.mtm;
        let Some(root) = self.panel.contentView() else { return };
        for v in root.subviews().iter() {
            v.removeFromSuperview();
        }
        layer_box(&root, &NSColor::windowBackgroundColor(), 10.0);
        if let Some(l) = root.layer() {
            l.setBorderWidth(0.5);
            l.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
        }
        let inner = W - 2.0 * PAD;
        // Laid out top-down: y counts down from the top edge.
        let mut views: Vec<(Retained<NSView>, Rect)> = Vec::new();
        let mut y = PAD;
        let label = |s: &str, size: f64, weight: Option<f64>, secondary: bool, width: f64, wrap: bool| {
            let f = if wrap {
                NSTextField::wrappingLabelWithString(&NSString::from_str(s), mtm)
            } else {
                NSTextField::labelWithString(&NSString::from_str(s), mtm)
            };
            let font = match weight {
                Some(w) => NSFont::systemFontOfSize_weight(size, w),
                None => NSFont::systemFontOfSize(size),
            };
            f.setFont(Some(&font));
            if secondary {
                f.setTextColor(Some(&NSColor::secondaryLabelColor()));
            }
            if wrap {
                f.setPreferredMaxLayoutWidth(width);
            } else if let Some(c) = f.cell() {
                c.setTruncatesLastVisibleLine(true);
                c.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
            }
            let h = f.cell().map_or(16.0, |c| {
                c.cellSizeForBounds(to_ns(Rect::new(0.0, 0.0, width, 2000.0))).height
            });
            (f, h.ceil())
        };
        let dark = dark_mode(mtm);
        let model = model_rgb(dark);
        let title_w = if card.line.is_some() { inner - SAMPLE - 10.0 } else { inner };
        let (t, th) = label(&card.title, 14.0, Some(unsafe { NSFontWeightSemibold }), false, title_w, true);
        views.push((Retained::into_super(Retained::into_super(t)), Rect::new(PAD, y, title_w, th)));
        if let Some(style) = card.line {
            // A sample of the line under the text, beside the title.
            let fit = (t_width(&card.title, mtm) + 10.0).min(title_w);
            for r in crate::mark_sample(style, PAD + fit, y + th / 2.0, SAMPLE, 1.0) {
                let v = NSView::new(mtm);
                layer_box(&v, &srgb(model, 1.0), 0.0);
                views.push((v, r));
            }
        }
        y += th + 6.0;
        if let Some(text) = &card.odds {
            let (o, oh) = label(text, 12.0, None, true, inner, true);
            views.push((Retained::into_super(Retained::into_super(o)), Rect::new(PAD, y, inner, oh)));
            y += oh + 8.0;
        }
        if let Some(text) = &card.family {
            // Experimental family naming: its own line under the odds.
            let (o, oh) = label(text, 12.0, Some(unsafe { NSFontWeightMedium }), false, inner, true);
            views.push((Retained::into_super(Retained::into_super(o)), Rect::new(PAD, y, inner, oh)));
            y += oh + 8.0;
        }
        if !card.items.is_empty() {
            let (h, hh) = label("What tipped it", 12.0, Some(unsafe { NSFontWeightSemibold }), false, inner, false);
            views.push((Retained::into_super(Retained::into_super(h)), Rect::new(PAD, y, inner, hh)));
            y += hh + 4.0;
            // One reason is the whole score: no share to show.
            let shares = card.items.len() > 1;
            for (text, pct, color) in &card.items {
                let c = match color {
                    ItemColor::Level(s) => crate::level_rgb(*s, dark),
                    ItemColor::Model => model,
                    ItemColor::Style => STYLE_RGB,
                };
                let (p, ph) = label(&format!("{pct}%"), 12.0, None, true, 40.0, false);
                p.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                let lw = if shares { inner - DOT - 8.0 - 44.0 } else { inner - DOT - 8.0 };
                let (l, lh) = label(text, 12.0, None, false, lw, false);
                let row_h = lh.max(ph);
                let dot = NSView::new(mtm);
                layer_box(&dot, &srgb(c, 1.0), DOT / 2.0);
                views.push((dot, Rect::new(PAD, y + (row_h - DOT) / 2.0, DOT, DOT)));
                views.push((
                    Retained::into_super(Retained::into_super(l)),
                    Rect::new(PAD + DOT + 8.0, y, lw, row_h),
                ));
                if shares {
                    views.push((
                        Retained::into_super(Retained::into_super(p)),
                        Rect::new(W - PAD - 40.0, y, 40.0, row_h),
                    ));
                }
                y += row_h + 3.0;
            }
            y += 4.0;
        }
        if let Some(n) = &card.note {
            let (o, oh) = label(n, 11.0, None, true, inner, true);
            views.push((Retained::into_super(Retained::into_super(o)), Rect::new(PAD, y, inner, oh)));
            y += oh + 6.0;
        }
        if card.line.is_some() {
            let (o, oh) = label(HINT, 11.0, None, true, inner, true);
            views.push((Retained::into_super(Retained::into_super(o)), Rect::new(PAD, y, inner, oh)));
            y += oh + 6.0;
        }
        // Pills.
        let mut x = PAD;
        let mut pill_h: f64 = 0.0;
        for p in &card.pills {
            let (l, lh) = label(p, 11.0, None, true, 200.0, false);
            let w = l.fittingSize().width.ceil() + 16.0;
            let bg = NSView::new(mtm);
            layer_box(&bg, &NSColor::quaternaryLabelColor(), (lh + 4.0) / 2.0);
            if x + w > W - PAD {
                break;
            }
            views.push((bg, Rect::new(x, y, w, lh + 4.0)));
            views.push((Retained::into_super(Retained::into_super(l)), Rect::new(x + 8.0, y + 2.0, w - 16.0, lh)));
            x += w + 6.0;
            pill_h = pill_h.max(lh + 4.0);
        }
        y += pill_h + PAD;
        let total = y;
        // Flip to AppKit's bottom-up coordinates.
        for (v, r) in &views {
            v.setFrame(to_ns(Rect::new(r.x, total - r.y - r.h, r.w, r.h)));
            root.addSubview(v);
        }
        // Below-right of the cursor, close enough to move into, kept on
        // the display.
        let mut px = at.x + 10.0;
        let mut py = at.y - 14.0 - total;
        if px + W > screen.max_x() {
            px = screen.max_x() - W - 4.0;
        }
        if py < screen.y {
            py = at.y + 14.0;
        }
        px = px.max(screen.x + 4.0);
        self.panel.setFrame_display(to_ns(Rect::new(px, py, W, total)), true);
        self.panel.orderFrontRegardless();
        self.shown = Some(card.clone());
    }
}
