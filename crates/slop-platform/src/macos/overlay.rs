//! Click-through underline overlay: one transparent, non-activating panel
//! per display, drawn with Core Animation shape layers.

use std::ptr;

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSBackingStoreType, NSColor,
    NSPanel, NSScreen, NSStatusWindowLevel, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{
    kCAMediaTimingFunctionEaseInEaseOut, kCAMediaTimingFunctionEaseOut, CABasicAnimation, CALayer,
    CAMediaTiming, CAMediaTimingFunction, CAShapeLayer, CATransaction,
};
use slop_engine::Severity;

use super::{from_ns, to_ns};
use crate::geometry::{ax_to_cocoa, dots, place_on_screen, wave, Rect};
use crate::{look, model_bar, model_rgb, LineStyle, Mark, MarkKind, MarkStyle, Overlay, PhraseLine, MODEL_DOT, MODEL_RGB, MODEL_SOLID};

/// Underline thickness in points.
const THICKNESS: f64 = 2.0;
/// Fade out when what's under the underlines starts moving, and back in
/// once positions are re-read. Underlines never move with the content.
const FADE_OUT: f64 = 0.12;
const FADE_IN: f64 = 0.18;

struct ScreenPanel {
    panel: Retained<NSPanel>,
    /// AppKit global frame of the display.
    frame: Rect,
}

/// A drawn mark with its hit rect in AppKit global coordinates.
pub struct Placed {
    pub hit: Rect,
    /// Where a click opens the card (the bar itself in the bar style).
    pub click: Rect,
    pub mark: Mark,
    group: usize,
}

/// Underlines that share a scroll container: clipped to its visible area.
struct Group {
    /// Visible area, AX coordinates (as reported with the marks).
    clip_ax: Rect,
    /// Same, AppKit global coordinates.
    clip: Rect,
}

pub struct MacOverlay {
    mtm: MainThreadMarker,
    panels: Vec<ScreenPanel>,
    primary_height: f64,
    placed: Vec<Placed>,
    groups: Vec<Group>,
    /// Faded out (or fading): waiting for fresh positions.
    faded: bool,
    /// Windows in front of the marked window (AppKit global coordinates):
    /// marks under them are masked out, so they never draw over a dialog,
    /// a menu or another app.
    covers: Vec<Rect>,
    /// Underline thickness and colors (low, medium, high, style bar, then
    /// the model's purple for the current appearance).
    thickness: f64,
    colors: [(f64, f64, f64); 5],
    /// Colors picked in settings (low, medium, high, style bar). A phrase
    /// color left at the model's purple follows light or dark mode too.
    picked: [(f64, f64, f64); 4],
}

impl MacOverlay {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let mut o = Self {
            mtm,
            panels: Vec::new(),
            primary_height: 0.0,
            placed: Vec::new(),
            groups: Vec::new(),
            faded: false,
            covers: Vec::new(),
            thickness: THICKNESS,
            colors: SEV_COLORS,
            picked: [SEV_COLORS[0], SEV_COLORS[1], SEV_COLORS[2], SEV_COLORS[3]],
        };
        o.rebuild();
        o
    }

    fn rebuild(&mut self) {
        for p in self.panels.drain(..) {
            p.panel.orderOut(None);
        }
        let screens = NSScreen::screens(self.mtm);
        self.primary_height = screens.firstObject().map_or(0.0, |s| s.frame().size.height);
        for s in screens.iter() {
            let frame = from_ns(s.frame());
            self.panels.push(ScreenPanel { panel: make_panel(self.mtm, frame), frame });
        }
    }

    /// Underline thickness (points) and mark colors (sRGB 0..1): low,
    /// medium, high strength, then the paragraph style bar. Applies from
    /// the next `show`.
    pub fn set_style(&mut self, thickness: f64, colors: [[f64; 3]; 4]) {
        self.thickness = thickness.clamp(1.0, 4.0);
        for (c, n) in self.picked.iter_mut().zip(colors) {
            *c = (n[0], n[1], n[2]);
        }
    }

    /// Windows now in front of the marked window (AX coordinates). Marks
    /// under them are hidden until they move away. Cheap when unchanged.
    pub fn set_covers(&mut self, covers_ax: &[Rect]) {
        let covers: Vec<Rect> = covers_ax
            .iter()
            .map(|r| ax_to_cocoa(*r, self.primary_height))
            .collect();
        let same = covers.len() == self.covers.len()
            && covers.iter().zip(&self.covers).all(|(a, b)| same_rect(a, b));
        if same {
            return;
        }
        self.covers = covers;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.apply_mask();
        CATransaction::commit();
    }

    /// Whether a rect (AppKit global coordinates) is partly under a window
    /// in front of the marked one.
    pub fn is_covered(&self, r: &Rect) -> bool {
        self.covers.iter().any(|c| c.intersects(r))
    }

    /// Mask each display's layer to the parts no window in front covers.
    fn apply_mask(&self) {
        for p in &self.panels {
            let Some(root) = p.panel.contentView().and_then(|v| v.layer()) else { continue };
            let local: Vec<Rect> = self
                .covers
                .iter()
                .filter(|c| c.intersects(&p.frame))
                .map(|c| Rect::new(c.x - p.frame.x, c.y - p.frame.y, c.w, c.h))
                .collect();
            if local.is_empty() {
                // SAFETY: main thread; the mask layer is ours and unshared.
                unsafe { root.setMask(None) };
                continue;
            }
            let whole = Rect::new(0.0, 0.0, p.frame.w, p.frame.h);
            let path = CGMutablePath::new();
            for r in crate::geometry::subtract(whole, &local) {
                unsafe { CGMutablePath::add_rect(Some(&path), ptr::null(), cg(r)) };
            }
            let mask = CAShapeLayer::new();
            mask.setFrame(cg(whole));
            mask.setPath(Some(&path));
            mask.setFillColor(Some(&CGColor::new_srgb(0.0, 0.0, 0.0, 1.0)));
            // SAFETY: as above.
            unsafe { root.setMask(Some(&mask)) };
        }
    }

    /// Marks currently on screen, for hover hit-testing.
    pub fn placed(&self) -> &[Placed] {
        &self.placed
    }

    /// Mark under an AppKit global point (as from `NSEvent.mouseLocation`),
    /// with its hit rect.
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
        if self.faded || self.covers.iter().any(|c| c.contains(x, y)) {
            return None;
        }
        let at = |p: &'_ Placed| {
            let area = if click { p.click } else { p.hit };
            (area.contains(x, y) && self.groups[p.group].clip.contains(x, y)).then_some(p.hit)
        };
        // A phrase underline wins over the bar's wider strip.
        let pick = |kind: MarkKind| {
            self.placed.iter().filter(|p| p.mark.kind == kind).find_map(|p| at(p).map(|hit| (hit, p)))
        };
        pick(MarkKind::Underline)
            .or_else(|| pick(MarkKind::Model))
            .or_else(|| pick(MarkKind::ModelBar))
            .or_else(|| pick(MarkKind::Bar))
    }

    /// Fade the underlines out (ease-out). They stay where they are; the
    /// next `show` brings them back at fresh positions.
    pub fn fade_out(&mut self) {
        if self.placed.is_empty() || self.faded {
            return;
        }
        self.faded = true;
        self.fade_to(0.0, FADE_OUT, unsafe { kCAMediaTimingFunctionEaseOut });
    }

    /// Gone at once, no fade (the text under them moved). The next `show`
    /// brings them back at fresh positions.
    pub fn clear_now(&mut self) {
        if self.placed.is_empty() {
            return;
        }
        self.faded = true;
        self.set_opacity_now(0.0);
    }

    /// Each overlay window's number with the display it covers, in AX
    /// (top-left origin) coordinates: what is under the marks can be
    /// captured from the windows below these.
    pub fn panel_windows(&self) -> Vec<(Rect, isize)> {
        self.panels
            .iter()
            .map(|p| {
                let f = p.frame;
                (Rect::new(f.x, self.primary_height - f.y - f.h, f.w, f.h), p.panel.windowNumber())
            })
            .collect()
    }

    /// Fade back in (ease-in-out) from wherever the opacity is now, so a
    /// fade that reverses mid-way doesn't jump.
    pub fn fade_in(&mut self) {
        if !self.faded {
            return;
        }
        self.faded = false;
        self.fade_to(1.0, FADE_IN, unsafe { kCAMediaTimingFunctionEaseInEaseOut });
    }

    fn fade_to(&self, to: f32, full: f64, curve: &objc2_quartz_core::CAMediaTimingFunctionName) {
        let key = NSString::from_str("fade");
        let path = NSString::from_str("opacity");
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for p in &self.panels {
            let Some(layer) = p.panel.contentView().and_then(|v| v.layer()) else { continue };
            let from = unsafe { layer.presentationLayer() }.map_or(layer.opacity(), |l| l.opacity());
            layer.removeAnimationForKey(&key);
            layer.setOpacity(to);
            // Part of the way there already: take that part of the time.
            let dur = full * f64::from((to - from).abs()).min(1.0);
            if dur < 0.01 {
                continue;
            }
            let anim = CABasicAnimation::animationWithKeyPath(Some(&path));
            unsafe {
                anim.setFromValue(Some(&NSNumber::new_f32(from)));
                anim.setToValue(Some(&NSNumber::new_f32(to)));
            }
            anim.setDuration(dur);
            anim.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(curve)));
            layer.addAnimation_forKey(&anim, Some(&key));
        }
        CATransaction::commit();
    }

    /// Opacity without animation (hidden overlays start transparent so the
    /// next `show` fades in).
    fn set_opacity_now(&self, o: f32) {
        let key = NSString::from_str("fade");
        for p in &self.panels {
            if let Some(layer) = p.panel.contentView().and_then(|v| v.layer()) {
                layer.removeAnimationForKey(&key);
                layer.setOpacity(o);
            }
        }
    }

    /// AppKit global frame of the display holding a point.
    pub fn screen_at(&self, x: f64, y: f64) -> Option<Rect> {
        self.panels.iter().map(|p| p.frame).find(|f| f.contains(x, y))
    }

    pub fn is_visible(&self) -> bool {
        !self.placed.is_empty()
    }
}

impl Overlay for MacOverlay {
    fn show(&mut self, marks: &[Mark]) {
        // Nothing was on screen: come in with a fade rather than a pop.
        if self.placed.is_empty() && !self.faded {
            self.faded = true;
            CATransaction::begin();
            CATransaction::setDisableActions(true);
            self.set_opacity_now(0.0);
            CATransaction::commit();
        }
        self.placed.clear();
        self.groups.clear();
        let frames: Vec<Rect> = self.panels.iter().map(|p| p.frame).collect();
        // Group by scroll container; within each, per panel and severity,
        // underline rects relative to the group's clip origin.
        let dark = dark_mode(self.mtm);
        // One color for every mark (the picked one, or the purple for this
        // appearance); the style bar keeps its gray.
        self.colors[MODEL_INDEX] = model_rgb(dark);
        for (i, (c, p)) in self.colors.iter_mut().zip(self.picked).enumerate() {
            *c = if i != BAR_INDEX || same_rgb(p, MODEL_RGB) { model_rgb(dark) } else { p };
        }
        let bars;
        let marks = if look().style == MarkStyle::LeftBar {
            bars = crate::to_left_bars(marks);
            &bars[..]
        } else {
            marks
        };
        let mut per: Vec<Vec<[Vec<Rect>; 5]>> = Vec::new();
        for m in marks {
            let gi = match self.groups.iter().position(|g| same_rect(&g.clip_ax, &m.clip)) {
                Some(i) => i,
                None => {
                    self.groups.push(Group {
                        clip_ax: m.clip,
                        clip: ax_to_cocoa(m.clip, self.primary_height),
                    });
                    per.push(vec![Default::default(); self.panels.len()]);
                    self.groups.len() - 1
                }
            };
            let c = ax_to_cocoa(m.rect, self.primary_height);
            let Some((pi, _)) = place_on_screen(c, &frames) else { continue };
            let clip = self.groups[gi].clip;
            let mut click = None;
            // Relative to the clip's bottom-left corner.
            let hit = match m.kind {
                MarkKind::Underline => {
                    let line = Rect::new(c.x - clip.x, c.y - clip.y, c.w, self.thickness);
                    let slot = &mut per[gi][pi][sev_index(m.severity)];
                    match PhraseLine::of(m.severity) {
                        PhraseLine::Wavy => slot.extend(wave(Rect::new(line.x, line.y - 1.0, line.w, line.h), WAVE_AMP, WAVE_PERIOD)),
                        PhraseLine::Dotted => slot.extend(dots(Rect::new(line.x, line.y + 1.0, line.w, line.h))),
                        // Mild phrases: on the card only.
                        PhraseLine::None => continue,
                    }
                    // The line sits under the text: the pointer on it counts.
                    hover_area(c, UNDER_PAD.0, UNDER_PAD.1)
                }
                MarkKind::Bar => {
                    // Style bars: gray dots, never mistaken for a model flag.
                    per[gi][pi][BAR_INDEX].extend(dots(Rect::new(c.x - clip.x, c.y - clip.y, c.w, c.h)));
                    // A 3 pt bar is hard to point at: accept a wider strip.
                    Rect::new(c.x - BAR_HIT_PAD, c.y, c.w + 2.0 * BAR_HIT_PAD, c.h)
                }
                MarkKind::Model => {
                    // Just below where a phrase underline sits, so both show.
                    let y = c.y - clip.y - 2.0;
                    let slot = &mut per[gi][pi][MODEL_INDEX];
                    match LineStyle::of(m.severity) {
                        LineStyle::Solid => slot.push(Rect::new(c.x - clip.x, y - MODEL_SOLID + 1.0, c.w, MODEL_SOLID)),
                        LineStyle::Dotted => slot.extend(dots(Rect::new(c.x - clip.x, y - MODEL_DOT + 1.0, c.w, MODEL_DOT))),
                    }
                    hover_area(c, 0.0, MODEL_PAD_BELOW)
                }
                MarkKind::ModelBar => {
                    // The "Left bar" style: one bar beside the paragraph,
                    // which is the hover area.
                    let bar = model_bar(c, clip, 1.0);
                    let r = Rect::new(bar.x - clip.x, bar.y - clip.y, bar.w, bar.h);
                    let slot = &mut per[gi][pi][MODEL_INDEX];
                    match LineStyle::of(m.severity) {
                        LineStyle::Solid => slot.push(r),
                        LineStyle::Dotted => slot.extend(dots(r)),
                    }
                    click = Some(Rect::new(bar.x - BAR_HIT_PAD, c.y, bar.w + 2.0 * BAR_HIT_PAD, c.h));
                    c.union(&Rect::new(bar.x - BAR_HIT_PAD, c.y, c.x - bar.x + BAR_HIT_PAD, c.h))
                }
            };
            self.placed.push(Placed { hit, click: click.unwrap_or(hit), mark: m.clone(), group: gi });
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let mut used = vec![false; self.panels.len()];
        for p in &self.panels {
            if let Some(layer) = p.panel.contentView().and_then(|v| v.layer()) {
                unsafe { layer.setSublayers(None) };
            }
        }
        for (gi, by_panel) in per.into_iter().enumerate() {
            let clip = self.groups[gi].clip;
            for (pi, rects) in by_panel.into_iter().enumerate() {
                if rects.iter().all(|r| r.is_empty()) {
                    continue;
                }
                let p = &self.panels[pi];
                let Some(root) = p.panel.contentView().and_then(|v| v.layer()) else { continue };
                // Clipping container at the scroll area, in panel coordinates.
                let local_clip = Rect::new(clip.x - p.frame.x, clip.y - p.frame.y, clip.w, clip.h);
                let container = CALayer::new();
                container.setFrame(cg(local_clip));
                container.setMasksToBounds(true);
                let base = Rect::new(0.0, 0.0, clip.w, clip.h);
                for (si, rs) in rects.iter().enumerate() {
                    if rs.is_empty() {
                        continue;
                    }
                    let path = CGMutablePath::new();
                    for r in rs {
                        unsafe { CGMutablePath::add_rect(Some(&path), ptr::null(), cg(*r)) };
                    }
                    let shape = CAShapeLayer::new();
                    shape.setPath(Some(&path));
                    let (r, g, b) = self.colors[si];
                    shape.setFillColor(Some(&CGColor::new_srgb(r, g, b, 0.9)));
                    shape.setFrame(cg(base));
                    container.addSublayer(&shape);
                }
                root.addSublayer(&container);
                used[pi] = true;
            }
        }
        self.apply_mask();
        for (p, u) in self.panels.iter().zip(used) {
            if u {
                p.panel.orderFrontRegardless();
            } else {
                p.panel.orderOut(None);
            }
        }
        CATransaction::commit();
        if self.placed.is_empty() {
            return;
        }
        self.fade_in();
    }

    fn hide(&mut self) {
        if self.placed.is_empty() {
            return;
        }
        self.placed.clear();
        self.groups.clear();
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for p in &self.panels {
            if let Some(layer) = p.panel.contentView().and_then(|v| v.layer()) {
                unsafe { layer.setSublayers(None) };
            }
            p.panel.orderOut(None);
        }
        self.set_opacity_now(0.0);
        self.faded = false;
        CATransaction::commit();
    }

    fn screens_changed(&mut self) {
        self.placed.clear();
        self.groups.clear();
        self.covers.clear();
        self.faded = false;
        self.rebuild();
    }
}

/// Height and length of a strong phrase's wavy underline, points.
const WAVE_AMP: f64 = 2.0;
const WAVE_PERIOD: f64 = 6.0;

fn same_rgb(a: (f64, f64, f64), b: (f64, f64, f64)) -> bool {
    (a.0 - b.0).abs() < 0.005 && (a.1 - b.1).abs() < 0.005 && (a.2 - b.2).abs() < 0.005
}

/// Low, medium, high, the paragraph style bar (gray), then the model. All
/// phrase lines are the model's purple: their shape (wavy, dotted) shows
/// strength.
const SEV_COLORS: [(f64, f64, f64); 5] = [
    MODEL_RGB,
    MODEL_RGB,
    MODEL_RGB,
    crate::STYLE_RGB,
    crate::MODEL_RGB,
];
const BAR_INDEX: usize = 3;
const MODEL_INDEX: usize = 4;

/// The system is in dark mode: model lines use the lighter purple.
fn dark_mode(mtm: MainThreadMarker) -> bool {
    let names = NSArray::from_slice(&[unsafe { NSAppearanceNameAqua }, unsafe { NSAppearanceNameDarkAqua }]);
    NSApplication::sharedApplication(mtm)
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names)
        .is_some_and(|n| n.isEqualToString(unsafe { NSAppearanceNameDarkAqua }))
}
const BAR_HIT_PAD: f64 = 5.0;

/// How far past a text line the pointer still counts as on its mark
/// (above, below), in points, so pointing at the line drawn just under
/// the text opens the card. The same as the extensions' hover areas.
const UNDER_PAD: (f64, f64) = (2.0, 4.0);
const MODEL_PAD_BELOW: f64 = 7.0;

/// A line rect (AppKit coordinates, y up) grown by `above` and `below`.
fn hover_area(r: Rect, above: f64, below: f64) -> Rect {
    Rect::new(r.x, r.y - below, r.w, r.h + above + below)
}

fn sev_index(s: Severity) -> usize {
    match s {
        Severity::Low => 0,
        Severity::Medium => 1,
        Severity::High => 2,
    }
}

fn same_rect(a: &Rect, b: &Rect) -> bool {
    (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5 && (a.w - b.w).abs() < 0.5 && (a.h - b.h).abs() < 0.5
}

fn cg(r: Rect) -> CGRect {
    CGRect { origin: CGPoint { x: r.x, y: r.y }, size: CGSize { width: r.w, height: r.h } }
}

/// Window level of the marks overlay.
const MARK_LEVEL: isize = NSStatusWindowLevel + 1;

/// Put a Tells card (hover card, draft chip, tooltip) one level above the
/// marks overlay. At the same level, the overlay's orderFront on every redraw
/// (the browser re-check runs every 700 ms) lifts the underlines over a card
/// that's already open.
pub(crate) fn above_marks(panel: &NSPanel) {
    panel.setLevel(MARK_LEVEL + 1);
}

/// Borderless, transparent, click-through panel that never takes focus and
/// follows the user across Spaces and into full-screen apps.
pub(crate) fn make_panel(mtm: MainThreadMarker, frame: Rect) -> Retained<NSPanel> {
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        to_ns(frame),
        style,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setIgnoresMouseEvents(true);
    panel.setLevel(MARK_LEVEL);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    if let Some(v) = panel.contentView() {
        v.setWantsLayer(true);
    }
    panel
}
