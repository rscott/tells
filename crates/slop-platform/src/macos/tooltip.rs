//! Small non-activating panel that explains the mark under the cursor.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSColor, NSFont, NSPanel, NSTextField};
use objc2_foundation::{NSPoint, NSSize, NSString};

use super::overlay::make_panel;
use super::to_ns;
use crate::Rect;

const PAD: f64 = 10.0;
const WIDTH: f64 = 300.0;

pub struct Tooltip {
    panel: Retained<NSPanel>,
    title: Retained<NSTextField>,
    body: Retained<NSTextField>,
    visible: bool,
}

impl Tooltip {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let panel = make_panel(mtm, Rect::new(0.0, 0.0, WIDTH, 60.0));
        panel.setHasShadow(true);
        super::overlay::above_marks(&panel);
        let title = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        title.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
        let body = NSTextField::wrappingLabelWithString(&NSString::from_str(""), mtm);
        body.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        body.setTextColor(Some(&NSColor::secondaryLabelColor()));
        body.setPreferredMaxLayoutWidth(WIDTH - 2.0 * PAD);
        if let Some(v) = panel.contentView() {
            v.addSubview(&title);
            v.addSubview(&body);
            if let Some(layer) = v.layer() {
                let bg = NSColor::windowBackgroundColor().CGColor();
                layer.setBackgroundColor(Some(&bg));
                layer.setCornerRadius(8.0);
                layer.setBorderWidth(0.5);
                layer.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
            }
        }
        Self {
            panel,
            title,
            body,
            visible: false,
        }
    }

    /// Show near an AppKit global point, kept on the display that holds it.
    pub fn show(&mut self, name: &str, why: &str, at: NSPoint, screen: Rect) {
        self.title.setStringValue(&NSString::from_str(name));
        self.body.setStringValue(&NSString::from_str(why));
        let inner = WIDTH - 2.0 * PAD;
        let th = self.title.fittingSize().height;
        let bs = self.body.cell().map_or(NSSize::new(inner, 16.0), |c| {
            c.cellSizeForBounds(to_ns(Rect::new(0.0, 0.0, inner, 1000.0)))
        });
        let h = PAD + th + 4.0 + bs.height + PAD;
        self.title
            .setFrame(to_ns(Rect::new(PAD, h - PAD - th, inner, th)));
        self.body
            .setFrame(to_ns(Rect::new(PAD, PAD, inner, bs.height)));
        // Below-right of the cursor, flipped back inside the screen.
        let mut x = at.x + 12.0;
        let mut y = at.y - 18.0 - h;
        if x + WIDTH > screen.max_x() {
            x = screen.max_x() - WIDTH - 4.0;
        }
        if y < screen.y {
            y = at.y + 18.0;
        }
        x = x.max(screen.x + 4.0);
        self.panel
            .setFrame_display(to_ns(Rect::new(x, y, WIDTH, h)), true);
        self.panel.orderFrontRegardless();
        self.visible = true;
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.panel.orderOut(None);
            self.visible = false;
        }
    }
}
