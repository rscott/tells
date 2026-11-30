//! OS integration for the slop detector: reading the focused text field and
//! drawing underlines over it.
//!
//! Captured text only ever travels inside [`slop_engine::Redacted`]. Nothing
//! in this crate logs or stores it.

pub mod chip_spot;
pub mod geometry;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

pub use chip_spot::ChipSpot;
pub use geometry::Rect;
use slop_engine::{Redacted, Severity};
use std::ops::Range;

/// Text read from one element of the front window.
pub struct TextSnapshot {
    /// The element's text (for web areas: just the on-screen part).
    pub text: Redacted,
    /// Byte range of `text` that is on screen, widened to whole lines.
    /// Only this part is scanned and underlined.
    pub visible: Range<usize>,
    /// Which element of the source this came from, for [`TextSource::rects_for`].
    pub target: usize,
}

/// Reads the visible text of the front window.
pub trait TextSource {
    /// Read every visible text element of the front window. Empty when
    /// nothing is readable or secure input is on. Password fields are never
    /// read.
    fn snapshots(&mut self) -> Vec<TextSnapshot>;

    /// Screen rects for a UTF-16 range of a snapshot's `text`, one per line,
    /// in top-left-origin global coordinates, each with the visible area of
    /// its scroll container (underlines outside it are kept but clipped, so
    /// they can scroll into view). `text` is the substring for that range,
    /// used to split spans that wrap.
    fn rects_for(&mut self, target: usize, utf16: Range<usize>, text: &str) -> Vec<(Rect, Rect)>;
}

/// How a mark is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkKind {
    /// A flagged phrase: a line under `rect`.
    #[default]
    Underline,
    /// A paragraph flagged for its style: `rect` itself, a thin gray dotted
    /// bar in the left margin (see [`geometry::margin_bars`]).
    Bar,
    /// The model's verdict on a paragraph or message: a purple line under
    /// each text line `rect`, solid when likely AI, dotted when possibly
    /// ([`LineStyle::of`] the mark's severity).
    Model,
    /// The model's verdict drawn as a bar left of the paragraph instead
    /// (the "Left bar" mark style): `rect` is the box of the paragraph's
    /// lines; the bar goes just left of it, solid or dotted as the line
    /// would be. Made by [`to_left_bars`] from [`MarkKind::Model`] marks.
    ModelBar,
}

/// How a model flag's line is drawn, on every surface: solid for "Likely
/// AI", dotted for "Possibly AI".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle {
    Solid,
    Dotted,
}

impl LineStyle {
    /// Solid from the model's middle grade up (severity Medium or High).
    pub fn of(s: Severity) -> Self {
        if s >= Severity::Medium {
            LineStyle::Solid
        } else {
            LineStyle::Dotted
        }
    }

    /// For the extension: "solid", "dotted".
    pub fn key(self) -> &'static str {
        match self {
            LineStyle::Solid => "solid",
            LineStyle::Dotted => "dotted",
        }
    }
}

/// Model flags, sRGB 0..1: purple #6D3FC0 over light backgrounds.
pub const MODEL_RGB: (f64, f64, f64) = (0x6D as f64 / 255.0, 0x3F as f64 / 255.0, 0xC0 as f64 / 255.0);
/// Model flags over dark backgrounds: lighter purple #B990F0.
pub const MODEL_RGB_DARK: (f64, f64, f64) = (0xB9 as f64 / 255.0, 0x90 as f64 / 255.0, 0xF0 as f64 / 255.0);
/// Style signals: neutral gray #8A8799, so they never read as a model flag.
pub const STYLE_RGB: (f64, f64, f64) = (0x8A as f64 / 255.0, 0x87 as f64 / 255.0, 0x99 as f64 / 255.0);
/// Model line thickness in points: solid, and the dots of a dotted line.
pub const MODEL_SOLID: f64 = 2.5;
pub const MODEL_DOT: f64 = 2.0;

/// The mark color for the current look: the color picked in settings, or
/// the model's purple (lighter over dark backgrounds) when none was.
pub fn model_rgb(dark: bool) -> (f64, f64, f64) {
    match look().color {
        Some(c) => c,
        None if dark => MODEL_RGB_DARK,
        None => MODEL_RGB,
    }
}

/// The mark colors offered on every surface (Mac, Windows, the Chrome and
/// iPhone extensions, the iPhone app), as sRGB bytes; the first is the
/// default purple. Any other color can be picked too.
pub const MARK_PRESETS: [(&str, [u8; 3]); 6] = [
    ("Purple", [0x6D, 0x3F, 0xC0]),
    ("Blue", [0x2F, 0x6F, 0xDB]),
    ("Teal", [0x0F, 0x8A, 0x7A]),
    ("Green", [0x2F, 0x9E, 0x44]),
    ("Orange", [0xE8, 0x59, 0x0C]),
    ("Pink", [0xD6, 0x33, 0x6C]),
];

/// A preset as settings keep it: sRGB 0..1 to three places (the purple is
/// exactly the default).
pub fn preset_rgb(c: [u8; 3]) -> [f64; 3] {
    let f = |v: u8| (v as f64 / 255.0 * 1000.0).round() / 1000.0;
    [f(c[0]), f(c[1]), f(c[2])]
}

/// How the model's flag on a paragraph is drawn, on every surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkStyle {
    /// A line under each text line.
    Underline,
    /// One bar in the left margin, beside the whole paragraph (the
    /// default).
    #[default]
    LeftBar,
}

impl MarkStyle {
    /// As kept in settings and sent to the extension: "underline", "bar".
    pub fn key(self) -> &'static str {
        match self {
            MarkStyle::Underline => "underline",
            MarkStyle::LeftBar => "bar",
        }
    }

    pub fn parse(s: &str) -> Self {
        // Anything but an explicit "underline" is the default bar.
        if s == "underline" {
            MarkStyle::Underline
        } else {
            MarkStyle::LeftBar
        }
    }
}

/// The marks' look, picked in settings: one color for every mark (`None`:
/// the model's purple, following light and dark mode) and the style of the
/// model's flag.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    pub color: Option<(f64, f64, f64)>,
    pub style: MarkStyle,
}

static LOOK: std::sync::RwLock<Look> = std::sync::RwLock::new(Look { color: None, style: MarkStyle::LeftBar });

/// Use this look for every mark and card drawn from now on.
pub fn set_look(l: Look) {
    if let Ok(mut g) = LOOK.write() {
        *g = l;
    }
}

pub fn look() -> Look {
    LOOK.read().map(|g| *g).unwrap_or_default()
}

/// A color mixed toward `to` by `t` (0..1).
fn mix(c: (f64, f64, f64), to: f64, t: f64) -> (f64, f64, f64) {
    (c.0 + (to - c.0) * t, c.1 + (to - c.1) * t, c.2 + (to - c.2) * t)
}

/// Bar width and its gap from the text, in points (pixels at 100% on
/// Windows), for the "Left bar" style.
pub const MODEL_BAR_WIDTH: f64 = 3.0;
pub const MODEL_BAR_GAP: f64 = 6.0;

/// Where the model's bar goes for a paragraph box (see
/// [`MarkKind::ModelBar`]), `scale` times its usual size: just left of the
/// text, or on the left edge of the scroll area when that is closer.
pub fn model_bar(paragraph: Rect, clip: Rect, scale: f64) -> Rect {
    let w = (MODEL_BAR_WIDTH * scale).round().max(2.0);
    let x = (paragraph.x - MODEL_BAR_GAP * scale - w).max(clip.x);
    Rect::new(x, paragraph.y, w, paragraph.h)
}

/// The "Left bar" style: the model's marks on the lines of one paragraph
/// become one [`MarkKind::ModelBar`] each (consecutive lines of the same
/// text, flag and scroll area). Other marks are kept as they are.
pub fn to_left_bars(marks: &[Mark]) -> Vec<Mark> {
    let mut out: Vec<Mark> = Vec::with_capacity(marks.len());
    let mut run: Option<Mark> = None;
    let same_card = |a: &Option<std::sync::Arc<WhyCard>>, b: &Option<std::sync::Arc<WhyCard>>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
        _ => false,
    };
    for m in marks {
        if m.kind != MarkKind::Model || m.rect.is_empty() {
            out.push(m.clone());
            continue;
        }
        if let Some(r) = run.as_mut() {
            // The next line down (or a wrapped piece of the same one), at
            // most a blank line's gap away.
            let near = m.rect.y <= r.rect.max_y() + m.rect.h && m.rect.max_y() >= r.rect.y - m.rect.h;
            if near
                && r.target == m.target
                && r.severity == m.severity
                && r.why == m.why
                && r.clip == m.clip
                && same_card(&r.card, &m.card)
            {
                r.rect = r.rect.union(&m.rect);
                continue;
            }
            out.extend(run.take());
        }
        let mut b = m.clone();
        b.kind = MarkKind::ModelBar;
        run = Some(b);
    }
    out.extend(run);
    out
}

/// The sample of the model's mark beside a card's title, drawn as it is on
/// the text: a short line, or a short upright bar for the "Left bar" style.
/// `x` is where it starts, `mid` the title's middle, `len` the line's
/// length, `scale` 1.0 in points.
pub fn mark_sample(style: LineStyle, x: f64, mid: f64, len: f64, scale: f64) -> Vec<Rect> {
    // Points as they are on the Mac; whole pixels, at least 2, on Windows.
    let size = |v: f64| if scale == 1.0 { v } else { (v * scale).round().max(2.0) };
    let r = if look().style == MarkStyle::LeftBar {
        let h = (14.0 * scale).round();
        Rect::new(x, mid - h / 2.0, size(MODEL_BAR_WIDTH), h)
    } else {
        Rect::new(x, mid, len, size(if style == LineStyle::Solid { MODEL_SOLID } else { MODEL_DOT }))
    };
    match style {
        LineStyle::Solid => vec![r],
        LineStyle::Dotted => geometry::dots(r),
    }
}

/// Weaker purple for medium-strength phrases on cards and chips: #B094E2
/// over light backgrounds, #7C63A6 over dark ones (the robot's "Possibly").
pub const SOFT_RGB: (f64, f64, f64) = (0xB0 as f64 / 255.0, 0x94 as f64 / 255.0, 0xE2 as f64 / 255.0);
pub const SOFT_RGB_DARK: (f64, f64, f64) = (0x7C as f64 / 255.0, 0x63 as f64 / 255.0, 0xA6 as f64 / 255.0);

/// One color family for every mark: a flagged phrase's dot on a card or
/// chip by strength. Strong is the model's purple, medium a softer purple,
/// mild the neutral gray.
pub fn level_rgb(s: Severity, dark: bool) -> (f64, f64, f64) {
    match s {
        Severity::High => model_rgb(dark),
        Severity::Medium => match look().color {
            // A picked color's softer shade, as #B094E2 / #7C63A6 are of the
            // purple.
            Some(c) if dark => mix(c, 0x2B as f64 / 255.0, 0.43),
            Some(c) => mix(c, 1.0, 0.45),
            None if dark => SOFT_RGB_DARK,
            None => SOFT_RGB,
        },
        Severity::Low => STYLE_RGB,
    }
}

/// How a phrase underline is drawn, by strength: strong phrases get a wavy
/// line, medium ones a dotted line, mild ones none (they are listed only on
/// the card). The model's line under a paragraph stays straight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhraseLine {
    Wavy,
    Dotted,
    None,
}

impl PhraseLine {
    pub fn of(s: Severity) -> Self {
        match s {
            Severity::High => PhraseLine::Wavy,
            Severity::Medium => PhraseLine::Dotted,
            Severity::Low => PhraseLine::None,
        }
    }
}

/// One underline or margin bar to draw.
#[derive(Debug, Clone)]
pub struct Mark {
    pub kind: MarkKind,
    /// Text line rect (or the bar itself) in top-left-origin global (AX)
    /// coordinates.
    pub rect: Rect,
    /// Visible area of the scroll container the text is in (AX coords).
    /// Underlines are clipped to it and scroll together.
    pub clip: Rect,
    pub severity: Severity,
    pub rule_id: String,
    pub name: String,
    pub why: String,
    /// Which text element of the read it belongs to (set by the reader of
    /// the marks; 0 when unknown).
    pub target: usize,
    /// The "why" card for the paragraph or message this mark belongs to,
    /// shown on hover. `None`: only `name` and `why` are shown.
    pub card: Option<std::sync::Arc<WhyCard>>,
}

impl Mark {
    /// Whether two marks open the same card (or, without one, the same
    /// name and explanation): the same mark across two reads, wherever it
    /// is drawn now. As the extensions compare hovered marks.
    pub fn same_card(&self, other: &Mark) -> bool {
        self.name == other.name && self.why == other.why && self.card.as_deref() == other.card.as_deref()
    }
}

/// Color of one item in a "why" card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemColor {
    /// A flagged phrase, by strength.
    Level(Severity),
    /// One of the model's sentences (purple, as its line).
    Model,
    /// A paragraph style signal (gray, as the style bar).
    Style,
}

/// The verdict on a text, a page or a window, as the robot shows it: its
/// color and title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Verdict {
    #[default]
    Human,
    Tells,
    Ai,
}

impl Verdict {
    pub fn title(self) -> &'static str {
        match self {
            Verdict::Human => "Reads human",
            Verdict::Tells => "Some tells",
            Verdict::Ai => "Likely AI",
        }
    }

    /// sRGB 0..1: blue reads human, orange some tells, red likely AI.
    pub fn rgb(self) -> (f64, f64, f64) {
        match self {
            Verdict::Human => (0x40 as f64 / 255.0, 0x8C as f64 / 255.0, 0xF2 as f64 / 255.0),
            Verdict::Tells => (0xF5 as f64 / 255.0, 0x9E as f64 / 255.0, 0x0B as f64 / 255.0),
            Verdict::Ai => (0xE6 as f64 / 255.0, 0x33 as f64 / 255.0, 0x40 as f64 / 255.0),
        }
    }

    /// For the extension: "human", "tells", "ai".
    pub fn key(self) -> &'static str {
        match self {
            Verdict::Human => "human",
            Verdict::Tells => "tells",
            Verdict::Ai => "ai",
        }
    }
}

/// What the hover card shows for a flagged paragraph or message: the
/// verdict with a sample of its line, how often human writing scores as
/// high, and what tipped it, ranked. Holds a few quoted words of the
/// text, never all of it. No score: the card never reads as a probability.
#[derive(Debug, Clone, PartialEq)]
pub struct WhyCard {
    /// "Likely AI", "Possibly AI", "AI-typical phrasing", "Generic AI style".
    pub title: String,
    pub level: Severity,
    /// The robot's verdict.
    pub verdict: Verdict,
    /// The model's line, drawn beside the title, when the model flagged it.
    pub line: Option<LineStyle>,
    /// "Fewer than 1 in 200 human paragraphs we tested score this high."
    pub odds: Option<String>,
    /// (label, share of the score in percent, color), strongest first.
    /// With one item, its share is always 100 and isn't shown.
    pub items: Vec<(String, u8, ItemColor)>,
    /// "Model: work2", "Sensitivity: Normal".
    pub pills: Vec<String>,
    /// One more line, e.g. "Judged on the whole message (240 words)."
    pub note: Option<String>,
    /// Experimental, when turned on in Settings: which AI family the text
    /// sounds most like ("Sounds most like Claude."), or that it doesn't
    /// point to one. Only on cards the model flagged.
    pub family: Option<String>,
}

/// The card's last line, on every surface.
pub const HINT: &str = "A hint, not proof.";

/// What the "Check my drafts" chip and its card show for the text box
/// being typed in. Holds a few quoted words of the draft, never all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct DraftView {
    /// The text box, top-left-origin global (AX) coordinates.
    pub anchor: Rect,
    /// The caret (or the character before it), same coordinates, when the
    /// app reports it: the chip moves off it.
    pub caret: Option<Rect>,
    /// The app's id, for the spot the chip was dragged to there.
    pub app: String,
    /// Chip text: "2 lines read as AI", "Reads as yours".
    pub label: String,
    /// Strongest line; `None` when the draft reads clean.
    pub level: Option<Severity>,
    /// (quote, hint, severity) per line, in text order.
    pub lines: Vec<(String, String, Severity)>,
    /// Whole-draft model verdict ("About 1 in 400 human messages...").
    pub whole: Option<String>,
}

/// Draws underlines above every other window.
pub trait Overlay {
    fn show(&mut self, marks: &[Mark]);
    fn hide(&mut self);
    /// Displays were added, removed or rearranged.
    fn screens_changed(&mut self);
}

#[cfg(test)]
mod look_tests {
    use super::*;

    fn model(y: f64, target: usize, why: &str) -> Mark {
        Mark {
            kind: MarkKind::Model,
            rect: Rect::new(100.0, y, 300.0, 16.0),
            clip: Rect::new(0.0, 0.0, 800.0, 600.0),
            severity: Severity::Medium,
            rule_id: "MODEL".into(),
            name: "Likely AI".into(),
            why: why.into(),
            target,
            card: None,
        }
    }

    #[test]
    fn a_paragraphs_lines_become_one_bar() {
        let phrase = Mark { kind: MarkKind::Underline, ..model(20.0, 0, "") };
        let marks = vec![model(0.0, 0, "a"), phrase, model(20.0, 0, "a"), model(40.0, 0, "a"), model(200.0, 1, "b")];
        let out = to_left_bars(&marks);
        let bars: Vec<_> = out.iter().filter(|m| m.kind == MarkKind::ModelBar).collect();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].rect, Rect::new(100.0, 0.0, 300.0, 56.0));
        assert_eq!(bars[1].target, 1);
        // Phrases stay underlined.
        assert_eq!(out.iter().filter(|m| m.kind == MarkKind::Underline).count(), 1);
        // The bar sits just left of the text, inside the scroll area.
        let b = model_bar(bars[0].rect, bars[0].clip, 1.0);
        assert_eq!((b.x, b.w, b.h), (91.0, 3.0, 56.0));
        assert_eq!(model_bar(Rect::new(2.0, 0.0, 10.0, 10.0), bars[0].clip, 1.0).x, 0.0);
    }

    #[test]
    fn far_apart_or_different_flags_stay_apart() {
        let marks = vec![model(0.0, 0, "a"), model(100.0, 0, "a"), model(120.0, 0, "c")];
        assert_eq!(to_left_bars(&marks).len(), 3);
    }
}
