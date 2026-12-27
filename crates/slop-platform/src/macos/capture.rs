//! Reads the visible text of the front window over AX.
//!
//! The window's AX tree is walked depth-first (with node and time budgets)
//! and pruned to what is on screen. Editable text areas and fields are read
//! whole and limited to their visible character range. Static text (labels
//! in native apps, all page text in browsers) is grouped into paragraphs by
//! its block-level parent, so a phrase split across a link still reads as
//! one sentence; each piece keeps its own element for position lookups.

use std::ops::Range;
use std::time::{Duration, Instant};

use slop_engine::Redacted;

use super::ax::{self, attr, role, secure_input_enabled, Element};
use super::ocr;
use super::ocr_client::{OcrClient, Page};
use crate::geometry::{merge_line_rects, Rect};
use crate::{TextSnapshot, TextSource};

/// Elements longer than this (UTF-16 units) are skipped.
const MAX_CHARS: i64 = 200_000;
/// Walk budget per scan.
const MAX_NODES: usize = 1500;
const MAX_WALK: Duration = Duration::from_millis(80);
/// Apps that answer slowly (Keynote, ~1.5 ms per element) get more time,
/// since each walk is followed by cheap cached re-reads while typing.
/// Keynote answers some calls in 100-300 ms while it is busy.
const MAX_WALK_SLOW: Duration = Duration::from_millis(1500);
const SLOW_NODE: Duration = Duration::from_micros(600);
const MAX_DEPTH: usize = 40;
/// Total text read per scan.
const MAX_TOTAL_BYTES: usize = 400_000;

/// Subtrees that never hold prose worth scanning.
const SKIP_ROLES: &[&str] = &[
    "AXMenuBar",
    "AXMenu",
    "AXMenuItem",
    "AXToolbar",
    "AXScrollBar",
    "AXImage",
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXPopUpButton",
    "AXMenuButton",
    "AXSlider",
    "AXProgressIndicator",
    "AXValueIndicator",
    "AXDisclosureTriangle",
    "AXIncrementor",
    "AXColorWell",
    "AXRuler",
    "AXBusyIndicator",
    "AXComboBox",
    "AXSplitter",
    "AXRadioGroup",
];

/// Roles that sit inside a sentence: their text joins the parent's paragraph.
const INLINE_ROLES: &[&str] = &["AXLink", "AXStaticText"];

/// Groups that are text styles inside a sentence (code, bold, emphasis,
/// marked, inserted or deleted text, sub- and superscript, a time), not
/// blocks: Chromium and WebKit give them an AXGroup role with a style
/// subrole. Their words stay in the sentence's paragraph, as Windows
/// keeps its inline text elements.
fn inline_group(subrole: Option<&str>) -> bool {
    subrole.is_some_and(|s| s.ends_with("StyleGroup") || s == "AXTimeGroup")
}

/// A node still to visit: (element, depth, block key, visible clip,
/// enclosing web area).
type WalkItem = (Element, usize, usize, Rect, Option<Element>);

/// One run of static text inside a paragraph.
struct Piece {
    el: Element,
    /// Visible area of the nearest scrolling ancestor.
    clip: Rect,
    /// Enclosing web area, for WebKit's text-marker positions.
    web: Option<Element>,
    /// UTF-16 offsets of this piece in the paragraph's text.
    u: Range<usize>,
    /// Where the element was on screen when read.
    frame: Option<Rect>,
    /// Whether its glyphs are laid out inside the clip, once asked.
    shown: Option<bool>,
    /// The walk put a hard line break before it (a <br>, or it starts a
    /// new visual line): a re-read keeps it.
    brk: bool,
}

/// A paragraph's text from its pieces' current values, joined as the walk
/// joined them: a newline where the walk found a hard line break, else a
/// space when neither side brings one. Returns each piece's UTF-16 range.
fn join_pieces<'a>(
    values: impl IntoIterator<Item = (&'a str, bool)>,
) -> (String, Vec<Range<usize>>) {
    let mut text = String::new();
    let mut u = 0usize;
    let mut ranges = Vec::new();
    for (v, brk) in values {
        if !text.is_empty() && brk && !text.ends_with('\n') {
            let trimmed = text.trim_end_matches([' ', '\t']).len();
            u -= text.len() - trimmed;
            text.truncate(trimmed);
            text.push('\n');
            u += 1;
        } else if !text.is_empty()
            && !text.ends_with(char::is_whitespace)
            && !v.starts_with(char::is_whitespace)
        {
            text.push(' ');
            u += 1;
        }
        let n = v.encode_utf16().count();
        ranges.push(u..u + n);
        text.push_str(v);
        u += n;
    }
    (text, ranges)
}

enum Target {
    /// Editable text area or field, read with character ranges.
    Field { el: Element, clip: Rect },
    /// A paragraph assembled from static text pieces.
    Block { pieces: Vec<Piece> },
    /// A paragraph of OCR lines: (index into the page's lines, UTF-16
    /// range of that line in the paragraph text).
    Ocr { lines: Vec<(usize, Range<usize>)> },
}

/// Apps that answer accessibility too slowly are read by screenshot + OCR
/// instead (Keynote with a large deck can take seconds per call). Two
/// passes in a row that blow the walk budget or can't get the window
/// switch an app over; while in OCR mode, a quick timing probe every
/// PROBE_EVERY passes switches it back after PROBES_TO_LEAVE fast answers.
const SLOW_STRIKES: u32 = 2;
const PROBE_EVERY: u32 = 8;
const PROBES_TO_LEAVE: u32 = 3;
const FAST_CALL: Duration = Duration::from_millis(60);

/// Window titles of web apps that draw text on a canvas, where only OCR
/// finds positions.
const CANVAS_TITLES: &[&str] = &[" - Google Docs", " - Google Slides"];

/// Window titles of web decks, scored as a whole like a Keynote deck.
const DECK_TITLES: &[&str] = &[" - Google Slides"];

/// PowerPoint for the web (editor and viewer) titles its tab with the file
/// name and draws each slide as an image, so it is read by screenshot too.
const PPT_EXTS: &[&str] = &[".pptx", ".pptm", ".ppsx", ".ppsm", ".potx", ".ppt", ".pps"];
/// Page hosts that serve PowerPoint for the web: the editor
/// (powerpoint.cloud.microsoft, OneDrive, SharePoint) and the viewer
/// (view.officeapps.live.com).
const OFFICE_HOSTS: &[&str] = &[
    "cloud.microsoft",
    "officeapps.live.com",
    "sharepoint.com",
    "onedrive.live.com",
    "office.com",
    "microsoft365.com",
    "officeapps-df.live.com",
];
/// Height of PowerPoint's simplified (one-row) ribbon, which its page
/// reports as zero high.
const RIBBON_MIN_H: f64 = 40.0;
/// How long the slide area found in a PowerPoint window is trusted before
/// it is looked up again (panes can open or close without a window change).
const SLIDE_AREA_TTL: Duration = Duration::from_secs(3);
/// How long a deck page that couldn't be read is left alone. Short: Chrome
/// builds its tree a moment after coming to the front, and waiting out the
/// full TTL on that miss kept a deck unmarked for 3.5 s after a switch.
const SLIDE_MISS_TTL: Duration = Duration::from_millis(300);

/// The part of a window title that names a web deck, without what the
/// browser appends (" - Google Chrome", " - High memory usage - 1.1 GB"),
/// which changes while the deck stays the same.
fn deck_title(title: &str) -> Option<&str> {
    for m in DECK_TITLES {
        if let Some(i) = title.find(m) {
            return Some(&title[..i + m.len()]);
        }
    }
    ppt_title(title)
}

/// The file name at the start of a PowerPoint-for-the-web title, if the
/// title has one ("Q3 plan.pptx - Google Chrome" -> "Q3 plan.pptx").
fn ppt_title(title: &str) -> Option<&str> {
    let lower = title.to_ascii_lowercase();
    for ext in PPT_EXTS {
        let mut from = 0;
        while let Some(i) = lower[from..].find(ext) {
            let end = from + i + ext.len();
            // The extension must end the name: end of title, " - ...", or
            // a space before Chrome's own suffixes.
            let rest = &title[end..];
            if rest.is_empty() || rest.starts_with(' ') || rest.starts_with(" -") {
                return Some(&title[..end]);
            }
            from = end;
        }
    }
    None
}

fn office_host(url: &str) -> bool {
    let host = url
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split(['/', '?', '#', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    OFFICE_HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// Screen area to keep from a canvas window's screenshot.
struct ContentArea {
    window: Rect,
    deck: Option<String>,
    at: Instant,
    /// `None` when the page doesn't qualify (a PowerPoint-looking title on
    /// a page that isn't Office); `Some(None)` reads the whole window.
    area: Option<Option<Rect>>,
    /// Web decks: where the slide is and what to leave out.
    parts: Option<DeckArea>,
}

/// Largest share of a window thumbnail's cells that may differ for the last
/// visibility mask to be reused (a caret blink or a ticking timestamp stays
/// under it; a popover or a scrolled pane goes well over).
const MASK_THUMB_SAME: f64 = 0.002;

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
    /// Re-read the cached element list instead of walking.
    pub cached: bool,
    /// Read by screenshot + OCR because the app answers too slowly.
    pub by_screenshot: bool,
    /// This pass found the app too slow and switched it to screenshots.
    pub switched_to_ocr: bool,
    /// The app didn't name its window in time (busy), so nothing was read.
    pub window_failed: bool,
    /// This pass continued an unfinished walk: its snapshots add to the
    /// previous pass's instead of replacing them.
    pub continued: bool,
    /// OCR pass: capture ms, recognition ms, lines.
    pub ocr: Option<(f64, f64, usize)>,
    /// Text read through accessibility, with a screenshot (capture ms,
    /// recognition ms, lines) as the visibility mask.
    pub mask: Option<(f64, f64, usize)>,
    /// The mask above is the previous read's, kept because neither the text
    /// read nor the window's pixels changed since it was taken.
    pub mask_reused: bool,
    /// Why the last mask couldn't be reused: "new" (none to reuse),
    /// "text" (the read differs) or "pixels" (the window's picture does),
    /// with the share of thumbnail cells that changed.
    pub mask_miss: Option<(&'static str, f64)>,
    pub ocr_fail: Option<&'static str>,
    /// Text boxes whose text accessibility gives but can't place on screen
    /// (an app that draws its own text, such as a terminal), read from a
    /// screenshot instead.
    pub unplaced: usize,
    /// OCR wanted but Screen Recording isn't granted.
    pub needs_screen_capture: bool,
    /// The browser extension draws this window's underlines itself.
    pub covered: bool,
    /// Never set on the Mac (Windows keeps a browser's visible ranges
    /// between edit-only rescans).
    pub ranges_reused: bool,
    /// Never set on the Mac, which always reads web pages from their
    /// element tree (Windows does once a document's visible ranges are slow).
    pub tree_docs: usize,
    pub switched_to_tree: bool,
}

/// Longest text box (UTF-16 units) checked as a draft.
const MAX_DRAFT_CHARS: i64 = 40_000;

/// The text box being typed in; see [`MacTextSource::draft_box`].
pub struct DraftBox {
    /// Top-left-origin global coordinates, cut to the window.
    pub frame: Rect,
    pub text: Option<Redacted>,
    /// The focused element, to tell one box from another.
    pub element: Element,
    /// The caret, when the app reports where it is (same coordinates).
    pub caret: Option<Rect>,
}

pub struct MacTextSource {
    own_pid: i32,
    pid: Option<i32>,
    window: Option<Rect>,
    targets: Vec<Target>,
    page: Option<Page>,
    ocr: OcrClient,
    asked_screen_capture: bool,
    /// WebKit (Safari): static text character ranges don't map to
    /// positions reliably, so web text uses text markers instead.
    webkit: bool,
    /// The element list must be rebuilt before the next read.
    stale: bool,
    /// The front app is read by OCR (too slow, or chosen).
    ocr_app: bool,
    /// Reading method chosen for the front app, if not automatic.
    forced: Option<bool>,
    slow_pid: Option<i32>,
    /// Apps (pids) currently known to be too slow for accessibility.
    slow_apps: std::collections::HashSet<i32>,
    slow_strikes: u32,
    fast_probes: u32,
    ocr_passes: u32,
    /// Rest of a walk that ran out of time.
    resume: Option<Vec<WalkItem>>,
    /// The Tells browser extension is active in this browser: leave web
    /// pages to it (except canvas pages like Google Docs, which need OCR).
    extension_covers: bool,
    /// Frame of each target's first element at the last read, to notice
    /// content that moved or grew without an AX notification.
    /// First element of each text target (by target index) and its frame
    /// at the last read.
    anchors: Vec<(usize, Element, Rect)>,
    /// Title of the front window when it shows a web deck (Google Slides),
    /// so the deck's evidence can be kept per tab. Never logged.
    web_deck: Option<String>,
    /// Page area of the last canvas window read, keyed by its window frame
    /// (and deck), so the browser's own tabs and toolbars, and PowerPoint's
    /// ribbon and thumbnails, stay out of screenshot reads.
    content: Option<ContentArea>,
    /// The slide and the left-out areas of the web deck last read.
    deck_parts: Option<DeckArea>,
    /// Read text through accessibility but trust only what a screenshot of
    /// the window shows (Electron apps, whose hit test sees through sticky
    /// headers and floating composers). See `set_visibility_mask`.
    mask_on: bool,
    /// The last screenshot's lines: screen rect and their words.
    mask: Option<Vec<(Rect, Vec<String>)>>,
    /// What the mask was taken over: a fingerprint of the accessibility read
    /// (text, where each element sat, the window frame; the text itself is
    /// not kept), a thumbnail of the window, and the screenshot's stats.
    /// (A walk clears `page`, so the page is kept here too.)
    mask_basis: Option<(u64, ocr::Thumb, Page)>,
    /// Visible frames of the text boxes the last walk found holding text it
    /// can't place on screen; see [`Stats::unplaced`].
    unplaced: Vec<Rect>,
    pub stats: Stats,
}

impl Default for MacTextSource {
    fn default() -> Self {
        Self::new()
    }
}

/// Does a static text piece start a new visual line? Positions only.
/// A one-line piece: its box sits below the previous piece and back at (or
/// left of) where that one started. A wrapped piece's box spans the full
/// width from its second line, so its first glyph decides instead. A piece
/// that is on a new line only because the line before it wrapped (it
/// reached `right`, the paragraph's right edge) doesn't count.
fn starts_new_line(
    pieces: &[Piece],
    el: &Element,
    frame: Option<Rect>,
    right: Option<f64>,
    text: &str,
) -> bool {
    let Some(f) = frame.filter(|f| !f.is_empty()) else { return false };
    let Some(prev) = pieces.last() else { return false };
    let Some(pf) = prev.frame.filter(|r| !r.is_empty()) else { return false };
    let line_h = pieces
        .iter()
        .filter_map(|p| p.frame.map(|r| r.h))
        .filter(|h| *h > 0.0)
        .fold(f64::MAX, f64::min);
    let n = prev.u.len();
    let last = || prev.el.bounds_for_range(n.saturating_sub(1), 1).filter(|r| !r.is_empty());
    let prev_end = if f.h < 1.6 * line_h {
        if !(f.y >= pf.max_y() - 2.0 && f.x <= pf.x + 4.0) {
            return false;
        }
        // A one-line piece ends where its box does.
        if pf.h < 1.6 * line_h {
            pf.max_x()
        } else {
            last().map_or(pf.max_x(), |r| r.max_x())
        }
    } else {
        if f.max_y() <= pf.max_y() + 2.0 {
            return false;
        }
        match (last(), el.bounds_for_range(0, 1).filter(|r| !r.is_empty())) {
            (Some(last), Some(first)) if first.y >= last.max_y() - 2.0 && first.x < last.x => {
                last.max_x()
            }
            _ => return false,
        }
    };
    !right.is_some_and(|r| crate::geometry::wrapped_onto(prev_end, r, text, line_h.min(f.h)))
}

/// Paragraph under construction during the walk.
struct BlockBuild {
    text: String,
    u16_len: usize,
    pieces: Vec<Piece>,
    /// Right edge of the element the paragraph belongs to.
    right: Option<f64>,
}

impl MacTextSource {
    pub fn new() -> Self {
        Self {
            own_pid: std::process::id() as i32,
            pid: None,
            window: None,
            targets: Vec::new(),
            page: None,
            ocr: OcrClient::default(),
            asked_screen_capture: false,
            webkit: false,
            stale: true,
            resume: None,
            ocr_app: false,
            forced: None,
            slow_pid: None,
            slow_apps: std::collections::HashSet::new(),
            slow_strikes: 0,
            fast_probes: 0,
            ocr_passes: 0,
            extension_covers: false,
            anchors: Vec::new(),
            web_deck: None,
            deck_parts: None,
            content: None,
            mask_on: false,
            mask: None,
            mask_basis: None,
            unplaced: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// The frontmost app changed.
    pub fn set_app(&mut self, pid: i32, bundle_id: &str) {
        self.pid = Some(pid);
        if self.slow_pid != Some(pid) {
            self.slow_pid = Some(pid);
            self.forced = None;
            // Apps found slow before go straight to screenshots.
            self.ocr_app = self.slow_apps.contains(&pid);
            self.slow_strikes = 0;
            self.fast_probes = 0;
            self.ocr_passes = 0;
        }
        let _ = bundle_id;
        self.webkit = bundle_id.starts_with("com.apple.Safari");
        self.stale = true;
    }

    /// Force a reading method for the front app: `Some(true)` screenshot,
    /// `Some(false)` accessibility (never switch), `None` automatic.
    pub fn set_forced(&mut self, forced: Option<bool>) {
        if self.forced != forced {
            self.forced = forced;
            if let Some(f) = forced {
                self.ocr_app = f;
            } else if let Some(p) = self.slow_pid {
                self.ocr_app = self.slow_apps.contains(&p);
            }
            self.resume = None;
            self.stale = true;
        }
    }

    /// Electron apps: read the text through accessibility (exact text, one
    /// element per message, no stitching), and after each read take one
    /// screenshot of the window and OCR it. An underline is kept only where
    /// the screenshot shows the same words at that spot, so text under a
    /// sticky header, a date pill or a floating composer gets none.
    pub fn set_visibility_mask(&mut self, on: bool) {
        if self.mask_on != on {
            self.mask_on = on;
            self.mask = None;
            self.mask_basis = None;
            self.stale = true;
        }
    }

    /// Whether the screenshot shows `text` (or some of its words) at `r`.
    /// `None` when there is no mask.
    pub fn mask_shows(&self, r: &Rect, text: &str) -> Option<bool> {
        let mask = self.mask.as_ref()?;
        let words = mask_words(text);
        Some(mask.iter().any(|(b, ws)| {
            let top = r.y.max(b.y);
            let bottom = r.max_y().min(b.max_y());
            let overlap_v = bottom - top;
            let overlap_h = r.max_x().min(b.max_x()) - r.x.max(b.x);
            overlap_v >= 0.5 * r.h.min(b.h)
                && overlap_h > 0.0
                && (words.is_empty() || words.iter().any(|w| ws.contains(w)))
        }))
    }

    /// Text the screenshot shows where accessibility has none (an image of a
    /// document, a link preview drawn as a picture): read from the mask's
    /// screenshot, one paragraph per target, so it's judged too.
    fn text_without_ax(&mut self) -> Vec<TextSnapshot> {
        let Some(page) = self.page.take() else { return Vec::new() };
        let mut frames: Vec<Rect> = Vec::new();
        for t in &self.targets {
            match t {
                Target::Block { pieces } => frames.extend(pieces.iter().filter_map(|p| p.frame)),
                Target::Field { el, clip } => frames.push(el.frame().unwrap_or(*clip)),
                Target::Ocr { .. } => {}
            }
        }
        let window = self.window;
        let out = self.ocr_targets(&page, &|r: Rect| {
            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            window.map_or(true, |w| w.contains(cx, cy))
                && !frames.iter().any(|f| f.contains(cx, cy))
        });
        self.page = Some(page);
        out
    }

    /// Hash of what an accessibility read found: each snapshot's text and
    /// visible range, where each element sits, and the window frame. Only
    /// the hash is kept.
    fn read_fingerprint(&self, out: &[TextSnapshot]) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let px = |r: &Rect, h: &mut DefaultHasher| {
            (r.x.round() as i64, r.y.round() as i64, r.w.round() as i64, r.h.round() as i64).hash(h)
        };
        let mut h = DefaultHasher::new();
        for s in out {
            s.text.expose().hash(&mut h);
            (s.visible.start, s.visible.end, s.target).hash(&mut h);
        }
        for (t, _, f) in &self.anchors {
            t.hash(&mut h);
            px(f, &mut h);
        }
        if let Some(w) = &self.window {
            px(w, &mut h);
        }
        h.finish()
    }

    /// Take the screenshot the visibility mask is made from.
    fn read_mask(&mut self) {
        self.mask = None;
        let (Some(pid), Some(w)) = (self.pid, self.window) else {
            return;
        };
        if !ocr::screen_capture_allowed() {
            self.stats.needs_screen_capture = true;
            if !self.asked_screen_capture {
                self.asked_screen_capture = true;
                ocr::request_screen_capture();
            }
            return;
        }
        match self.ocr.read_window(pid, w) {
            Ok(page) => {
                self.stats.mask = Some((page.capture_ms, page.ocr_ms, page.lines.len()));
                self.mask = Some(
                    page.lines
                        .iter()
                        .map(|l| (page.to_screen(l.bbox), mask_tokens(l.text.expose())))
                        .collect(),
                );
                self.page = Some(page);
            }
            Err(e) => self.stats.ocr_fail = Some(e),
        }
    }

    /// Is the text of `target` what's actually on top at this screen point,
    /// or is something (a popover, a sticky header, a floating composer)
    /// drawn over it? `None` when the app can't say.
    pub fn text_on_top(&self, target: usize, x: f64, y: f64) -> Option<bool> {
        // The screenshot already decided (see `rects_for`).
        if self.mask.is_some() {
            return None;
        }
        let pid = self.pid?;
        let hit = Element::application(pid).element_at(x, y)?;
        let els: Vec<&Element> = match self.targets.get(target)? {
            Target::Field { el, .. } => vec![el],
            Target::Block { pieces } => pieces.iter().map(|p| &p.el).collect(),
            Target::Ocr { .. } => return None,
        };
        if els.iter().any(|e| **e == hit) {
            return Some(true);
        }
        // The hit may be a container of the text (a paragraph group) or a
        // run inside it (a link).
        if let Some(parent) = hit.element_attr("AXParent") {
            if els.iter().any(|e| **e == parent) {
                return Some(true);
            }
        }
        Some(
            els.iter()
                .any(|e| e.element_attr("AXParent").is_some_and(|p| p == hit)),
        )
    }

    /// Windows in front of the app's front window (menus, popovers, other
    /// apps), AX coordinates.
    pub fn windows_above(&self) -> Vec<Rect> {
        match self.pid {
            Some(pid) => ocr::windows_above(pid, self.window, self.own_pid),
            None => Vec::new(),
        }
    }

    /// The app and window the marks belong to, so the overlay can keep
    /// them out from under windows that come up in front later.
    pub fn front_window(&self) -> Option<(i32, Option<Rect>)> {
        self.pid
            .filter(|p| *p != self.own_pid)
            .map(|p| (p, self.window))
    }

    /// Did any text element move or change size since the last read, and
    /// did any of the `marked` ones (target indexes that carry marks)?
    /// Something unmarked moving (a spinner, text streaming in another
    /// pane) calls for a fresh read but leaves the drawn marks where they
    /// are, since their own text hasn't moved.
    pub fn positions_moved(&self, marked: &std::collections::HashSet<usize>) -> (bool, bool) {
        let mut any = false;
        for (t, el, f) in &self.anchors {
            if el.frame().is_none_or_moved(f) {
                any = true;
                if marked.contains(t) {
                    return (true, true);
                }
            }
        }
        (any, false)
    }

    fn set_anchors(&mut self) {
        self.anchors = self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let el = match t {
                    Target::Field { el, .. } => el,
                    Target::Block { pieces } => &pieces.first()?.el,
                    Target::Ocr { .. } => return None,
                };
                Some((i, el.clone(), el.frame()?))
            })
            .collect();
    }

    /// The front window's title when it shows a web deck such as Google
    /// Slides, else `None`.
    pub fn web_deck(&self) -> Option<&str> {
        self.web_deck.as_deref()
    }

    /// Visible area of the scroll view that holds a text element, when it
    /// was read through accessibility (`None` for screenshot reads).
    pub fn target_clip(&self, target: usize) -> Option<Rect> {
        match self.targets.get(target)? {
            Target::Field { clip, .. } => Some(*clip),
            Target::Block { pieces } => pieces.first().map(|p| p.clip),
            Target::Ocr { .. } => None,
        }
    }

    /// Where a paragraph sits on screen, and the height of its shortest
    /// line (or text run), to group paragraphs into messages the same way
    /// in every app. `None` for editable fields, which are read whole.
    pub fn text_place(&self, target: usize) -> Option<(Rect, f64)> {
        let mut out: Option<Rect> = None;
        let mut h = f64::MAX;
        let mut add = |b: Rect| {
            h = h.min(b.h);
            out = Some(out.map_or(b, |o| o.union(&b)));
        };
        match self.targets.get(target)? {
            Target::Ocr { lines } => {
                let page = self.page.as_ref()?;
                for (li, _) in lines {
                    add(page.to_screen(page.lines.get(*li)?.bbox));
                }
            }
            Target::Block { pieces } => {
                for p in pieces {
                    if let Some(f) = p.frame.filter(|f| !f.is_empty()) {
                        add(f);
                    }
                }
            }
            Target::Field { .. } => return None,
        }
        Some((out?, h))
    }

    /// Whether a paragraph of a web deck is off the slide (speaker notes,
    /// presenter view notes): judged as writing, not as part of the slide.
    pub fn off_slide(&self, target: usize) -> bool {
        let Some(d) = &self.deck_parts else {
            return false;
        };
        self.text_place(target).is_some_and(|(r, _)| {
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            !d.slide.is_some_and(|s| s.contains(x, y))
        })
    }

    /// The slide area found on the web deck last read, how many areas were
    /// left out, and (elements looked at, pictures, ms) while finding it.
    /// For the log; no text.
    pub fn deck_debug(&self) -> Option<DeckDebug> {
        self.deck_parts
            .as_ref()
            .map(|d| (d.slide, d.skip.len(), d.looked))
    }

    /// Whether any of a paragraph's text is actually drawn on screen.
    /// Some apps (Electron ones) report element frames inside the window
    /// for text they keep in the page but don't show; only the text's own
    /// glyph bounds tell. One bounds call per piece, remembered until the
    /// next walk.
    pub fn on_screen(&mut self, target: usize) -> bool {
        let webkit = self.webkit;
        if let (Some(mask), Some(Target::Block { pieces })) = (&self.mask, self.targets.get(target)) {
            // Drawn where the screenshot has text over one of its pieces.
            return pieces.iter().any(|p| {
                p.frame.is_some_and(|f| {
                    mask.iter().any(|(b, _)| {
                        b.intersects(&f) && b.y + b.h / 2.0 >= f.y && b.y + b.h / 2.0 <= f.max_y()
                    })
                })
            });
        }
        let Some(Target::Block { pieces }) = self.targets.get_mut(target) else {
            return true;
        };
        let mut any = false;
        for p in pieces.iter_mut() {
            let shown = *p.shown.get_or_insert_with(|| {
                let n = p.u.len();
                let b = match (&p.web, webkit) {
                    (Some(web), true) => webkit_bounds(web, &p.el, 0..n),
                    _ => p.el.bounds_for_range(0, n),
                };
                b.is_some_and(|r| !r.is_empty() && r.intersects(&p.clip))
            });
            any |= shown;
        }
        any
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
    }

    /// Elements came or went: the same as [`Self::invalidate`] here.
    pub fn invalidate_structure(&mut self) {
        self.invalidate();
    }

    /// First editable field among the targets, for value-change watching.
    pub fn focused(&self) -> Option<&Element> {
        self.targets.iter().find_map(|t| match t {
            Target::Field { el, .. } => Some(el),
            Target::Block { .. } | Target::Ocr { .. } => None,
        })
    }

    /// The text box the user is typing in, for "Check my drafts": the
    /// focused editable element of the front app. Its frame is cut to the
    /// window. `text` is the whole box when accessibility gives it; `None`
    /// when the window is read by screenshot and the box's own text isn't
    /// readable (a canvas editor such as Google Docs, whose focused element
    /// is an invisible input: the page itself is then the box).
    /// Password fields and secure input are never read.
    pub fn draft_box(&self) -> Option<DraftBox> {
        let pid = self.pid.filter(|p| *p != self.own_pid)?;
        if secure_input_enabled() {
            return None;
        }
        let el = Element::application(pid).element_attr(attr::FOCUSED_UI_ELEMENT)?;
        let v = el.multi(&[attr::ROLE, attr::SUBROLE, attr::NUMBER_OF_CHARACTERS]);
        let r = v[0].as_deref().and_then(ax::as_string).unwrap_or_default();
        let sub = v[1].as_deref().and_then(ax::as_string).unwrap_or_default();
        if r != role::TEXT_AREA && r != role::TEXT_FIELD {
            return None;
        }
        if sub == role::SECURE_TEXT_FIELD || sub == "AXSearchField" {
            return None;
        }
        let window = self.window.or_else(|| self.page.as_ref().map(|p| p.window));
        let cut = |f: Rect| match window {
            Some(w) => intersect(&f, &w),
            None => Some(f),
        };
        let frame = el.frame().and_then(cut);
        if let Some(f) = frame.filter(|f| f.w >= 40.0 && f.h >= 14.0) {
            let n = v[2].as_deref().and_then(ax::as_i64).unwrap_or(0);
            if n > MAX_DRAFT_CHARS {
                return None;
            }
            let text = el.string_attr(attr::VALUE).map(Redacted::new);
            let caret = el.caret().filter(|c| c.intersects(&f));
            return Some(DraftBox { frame: f, text, element: el, caret });
        }
        // An invisible input standing in for a canvas editor: the page is
        // the box, read from the screenshot.
        self.page.as_ref()?;
        let mut up = el.element_attr("AXParent");
        for _ in 0..24 {
            let p = up?;
            // The input may sit in its own tiny frame: the page's web area
            // is the first one of a real size.
            if p.string_attr(attr::ROLE).as_deref() == Some(role::WEB_AREA) {
                if let Some(f) = p.frame().and_then(cut).filter(|f| f.w >= 200.0 && f.h >= 100.0) {
                    return Some(DraftBox { frame: f, text: None, element: el, caret: None });
                }
            }
            up = p.element_attr("AXParent");
        }
        None
    }

    /// Whether a paragraph read by screenshot sits in an editable text box
    /// (a send box, a compose field), focused or not: one accessibility
    /// hit test at its middle. Text being written there is a draft, not a
    /// message already in the window. `false` for other reads, or when the
    /// app can't say.
    pub fn in_editable(&self, target: usize) -> bool {
        let (Some(pid), Some(Target::Ocr { .. })) = (self.pid, self.targets.get(target)) else {
            return false;
        };
        let Some((r, _)) = self.text_place(target) else { return false };
        let Some(mut el) = Element::application(pid).element_at(r.x + r.w / 2.0, r.y + r.h / 2.0)
        else {
            return false;
        };
        // The hit is usually a run of text inside the box.
        for _ in 0..4 {
            let v = el.multi(&[attr::ROLE, attr::SUBROLE]);
            let role = v[0].as_deref().and_then(ax::as_string).unwrap_or_default();
            if role == role::TEXT_AREA || role == role::TEXT_FIELD {
                // A box whose text can't be changed (a terminal's screen, a
                // log) shows output, not a draft.
                return el.is_settable(attr::VALUE) != Some(false);
            }
            if role == role::WEB_AREA {
                return false;
            }
            match el.element_attr("AXParent") {
                Some(p) => el = p,
                None => return false,
            }
        }
        false
    }

    /// Screen rect of an OCR'd paragraph (screenshot reads only).
    pub fn ocr_place(&self, target: usize) -> Option<Rect> {
        match self.targets.get(target)? {
            Target::Ocr { .. } => self.text_place(target).map(|p| p.0),
            _ => None,
        }
    }

    /// Walk the front window and read its visible text.
    fn walk(&mut self) -> Vec<TextSnapshot> {
        self.stats = Stats::default();
        let t0 = Instant::now();
        let mut st = Stats::default();
        let mut out = Vec::new();
        // Slow apps (Keynote) can need several passes to walk a window:
        // a pass that runs out of time leaves the rest of its stack here and
        // the next pass continues it, adding to the targets found so far.
        let resume = if self.stale { None } else { self.resume.take() };
        let continuing = resume.is_some();
        let (mut stack, _wframe) = match (resume, self.window) {
            (Some(stack), Some(wframe)) => (stack, wframe),
            _ => {
                self.targets.clear();
                self.unplaced.clear();
                self.resume = None;
                self.window = None;
                self.web_deck = None;
                self.deck_parts = None;
                let Some(pid) = self.pid.filter(|p| *p != self.own_pid) else {
                    return out;
                };
                if self.ocr_app && self.forced.is_none() {
                    self.ocr_passes += 1;
                    if self.ocr_passes % PROBE_EVERY == 0 {
                        // Has it sped up? Time one cheap call.
                        let t = Instant::now();
                        let ok = Element::application(pid)
                            .element_attr(attr::FOCUSED_WINDOW)
                            .is_some();
                        self.fast_probes = if ok && t.elapsed() < FAST_CALL {
                            self.fast_probes + 1
                        } else {
                            0
                        };
                        if self.fast_probes >= PROBES_TO_LEAVE {
                            self.ocr_app = false;
                            self.slow_strikes = 0;
                            self.slow_apps.remove(&pid);
                        }
                    }
                }
                if self.ocr_app {
                    // Its window comes from the window server, not AX.
                    self.window = None;
                    let out = self.read_ocr(pid, Rect::default(), None);
                    self.stats.by_screenshot = true;
                    self.window = self.page.as_ref().map(|p| p.window);
                    return out;
                }
                let app = Element::application(pid);
                // Busy apps (Keynote with big decks) can take longer than
                // the usual 0.25 s just to name their window; give that one
                // call a second rather than reading nothing.
                let win = app.element_attr(attr::FOCUSED_WINDOW).or_else(|| {
                    app.set_timeout(1.5);
                    let w = app.element_attr(attr::FOCUSED_WINDOW);
                    app.set_timeout(super::ax::MESSAGING_TIMEOUT);
                    w
                });
                let Some(win) = win else {
                    self.stats.window_failed = true;
                    self.strike();
                    return out;
                };
                let Some(wframe) = win.frame() else {
                    return out;
                };
                self.window = Some(wframe);
                self.page = None;
                let title = win.string_attr("AXTitle");
                let ppt = title.as_deref().and_then(ppt_title).map(str::to_owned);
                let canvas = ppt.is_some()
                    || title
                        .as_deref()
                        .is_some_and(|t| CANVAS_TITLES.iter().any(|c| t.contains(c)));
                let deck = title.as_deref().and_then(deck_title).map(str::to_owned);
                if canvas {
                    let fresh = self.content.as_ref().is_some_and(|c| {
                        let ttl = if c.area.is_some() {
                            SLIDE_AREA_TTL
                        } else {
                            SLIDE_MISS_TTL
                        };
                        c.window == wframe
                            && c.deck == deck
                            && (deck.is_none() || c.at.elapsed() < ttl)
                    });
                    if !fresh {
                        // A deck's slide is found the same way whatever site
                        // shows it, so every web deck's slide is scored on
                        // the same text: the slide alone. Text off the slide
                        // (speaker notes) is judged as writing; thumbnails,
                        // toolbars and buttons are left out.
                        let whole = || {
                            web_area(&win)
                                .and_then(|w| w.frame())
                                .filter(|f| !f.is_empty())
                        };
                        let (area, parts) = match &deck {
                            None => (Some(whole()), None),
                            Some(_) => match web_slide_area(&win, ppt.is_some()) {
                                Some((page, d)) => (Some(Some(page)), Some(d)),
                                // The page isn't readable yet (Chrome builds
                                // it after coming to the front, and for a
                                // new popup window): read nothing rather
                                // than the whole page as one slide, and
                                // look again on the next scan.
                                None if ppt.is_none() => {
                                    self.content = None;
                                    return out;
                                }
                                None => (None, None),
                            },
                        };
                        self.content = Some(ContentArea {
                            window: wframe,
                            deck: deck.clone(),
                            at: Instant::now(),
                            area,
                            parts,
                        });
                    }
                    if let Some(c) = self.content.as_ref().filter(|c| c.area.is_some()) {
                        let area = c.area.flatten();
                        self.deck_parts = c.parts.clone();
                        self.web_deck = deck;
                        return self.read_ocr(pid, wframe, area);
                    }
                }
                if self.extension_covers {
                    self.stats.covered = true;
                    return out;
                }
                (vec![(win, 0, 0, wframe, None)], wframe)
            }
        };
        st.continued = continuing;

        // Blocks keyed by the walk index of their block-level parent.
        let mut blocks: Vec<(usize, BlockBuild)> = Vec::new();
        // Right edge of each element walked (by walk index), for telling a
        // wrapped line from a hard break in the paragraphs inside it.
        let mut rights: std::collections::HashMap<usize, f64> = Default::default();
        let mut bytes = 0usize;
        let mut budget = MAX_WALK;
        let mut out_of_time = false;
        // The budget covers the walk itself, not finding the window (which
        // a busy app can take a while to answer).
        let tw = Instant::now();
        while let Some((el, depth, parent_block, clip, web)) = stack.pop() {
            // An app averaging slower than SLOW_NODE per element gets the
            // longer budget (decided as soon as we'd otherwise stop).
            if budget == MAX_WALK
                && tw.elapsed() > MAX_WALK
                && tw.elapsed() > SLOW_NODE * (st.nodes.max(1) as u32)
            {
                budget = MAX_WALK_SLOW;
            }
            if budget == MAX_WALK_SLOW {
                // Slow apps answer in 100-300 ms; the default 0.25 s timeout
                // would drop elements at random.
                el.set_timeout(1.0);
            }
            if st.nodes >= MAX_NODES || tw.elapsed() > budget || bytes > MAX_TOTAL_BYTES {
                st.cut_short = true;
                out_of_time =
                    tw.elapsed() > budget && st.nodes < MAX_NODES && bytes <= MAX_TOTAL_BYTES;
                stack.push((el, depth, parent_block, clip, web));
                break;
            }
            if secure_input_enabled() {
                return Vec::new();
            }
            let me = st.nodes;
            st.nodes += 1;
            // Everything a node can need in one round trip: slow apps answer
            // each call in tens of milliseconds.
            let v = el.multi(&[
                attr::ROLE,
                attr::SUBROLE,
                attr::POSITION,
                attr::SIZE,
                attr::CHILDREN,
                attr::VALUE,
                attr::VISIBLE_CHARACTER_RANGE,
            ]);
            let r = v[0].as_deref().and_then(ax::as_string).unwrap_or_default();
            let sub = v[1].as_deref().and_then(ax::as_string);
            let frame = match (
                v[2].as_deref().and_then(ax::as_point),
                v[3].as_deref().and_then(ax::as_size),
            ) {
                (Some((x, y)), Some((w, h))) => Some(Rect::new(x, y, w, h)),
                _ => None,
            };
            if depth > 0 {
                if let Some(f) = frame {
                    // Out of view or collapsed: nothing in here shows.
                    if f.is_empty() || visually_hidden(&f) || !f.intersects(&clip) {
                        continue;
                    }
                }
            }
            if let Some(f) = frame {
                rights.insert(me, f.max_x());
            }
            // Scroll views and web viewports clip what is inside them.
            let mut clip = match (r.as_str(), frame) {
                ("AXScrollArea" | role::WEB_AREA, Some(f)) => intersect(&clip, &f).unwrap_or(clip),
                _ => clip,
            };
            // Rulers and headers inside a scroll view cover its content
            // edge; text scrolled under them is hidden.
            if r == "AXScrollArea" {
                if let Some(kids) = v[4].clone() {
                    for k in ax::as_elements(kids) {
                        let kr = k.string_attr(attr::ROLE);
                        if kr.as_deref() == Some("AXRuler") {
                            if let Some(f) = k.frame() {
                                if f.y <= clip.y + 1.0
                                    && f.max_y() > clip.y
                                    && f.max_y() < clip.max_y()
                                {
                                    clip = Rect::new(
                                        clip.x,
                                        f.max_y(),
                                        clip.w,
                                        clip.max_y() - f.max_y(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            if SKIP_ROLES.contains(&r.as_str())
                || r == role::SECURE_TEXT_FIELD
                || sub.as_deref() == Some(role::SECURE_TEXT_FIELD)
            {
                continue;
            }
            // Rich editors in Electron/Chromium (Slack's composer) are text
            // areas that can't place a character range on screen; their
            // static-text children can, so walk into those instead.
            // (Only web content needs this extra call.)
            let positionable =
                || web.is_none() || el.bounds_for_range(0, 1).is_some_and(|b| !b.is_empty());
            match r.as_str() {
                role::TEXT_AREA | role::TEXT_FIELD if positionable() => {
                    st.fields += 1;
                    let i = self.targets.len();
                    let value = v[5].as_deref().and_then(ax::as_string);
                    let vis = v[6].as_deref().and_then(ax::as_range);
                    let first =
                        el.bounds_for_range(vis.map_or(0, |r| r.location.max(0) as usize), 1);
                    // Text the app gives but can't place on screen (it draws
                    // its own glyphs, as terminals do): read what the box
                    // shows from a screenshot instead. Web fields were
                    // already checked above, and walk into their text runs.
                    if web.is_none()
                        && first.is_none_or(|b| b == Rect::default())
                        && value.as_deref().is_some_and(|t| !t.trim().is_empty())
                    {
                        if let Some(f) = frame.and_then(|f| intersect(&f, &clip)) {
                            self.unplaced.push(f);
                        }
                        continue;
                    }
                    // A scroll view's frame can include a ruler or header
                    // above the text; start the clip at the first visible
                    // line instead.
                    let clip = match first.filter(|_| vis.is_some()) {
                        Some(b) if b.y > clip.y && b.y < clip.max_y() => {
                            Rect::new(clip.x, b.y, clip.w, clip.max_y() - b.y)
                        }
                        _ => clip,
                    };
                    self.targets.push(Target::Field { el, clip });
                    if let Some(s) = value.and_then(|t| field_snapshot(t, vis, i)) {
                        bytes += s.text.expose().len();
                        out.push(s);
                    }
                    continue;
                }
                role::STATIC_TEXT => {
                    let Some(text) = v[5].as_deref().and_then(ax::as_string) else {
                        continue;
                    };
                    if text.trim().is_empty() {
                        // A line break (<br>) in web content is a text run of
                        // just "\n": keep it as a newline in its paragraph
                        // (rules anchor on line starts, the model reads lines).
                        if text.contains('\n') {
                            if let Some((_, b)) =
                                blocks.iter_mut().rev().find(|(k, _)| *k == parent_block)
                            {
                                if !b.text.is_empty() && !b.text.ends_with('\n') {
                                    let trimmed = b.text.trim_end_matches([' ', '\t']).len();
                                    b.u16_len -= b.text.len() - trimmed;
                                    b.text.truncate(trimmed);
                                    b.text.push('\n');
                                    b.u16_len += 1;
                                }
                            }
                        }
                        continue;
                    }
                    bytes += text.len();
                    st.pieces += 1;
                    let b = match blocks.iter_mut().rev().find(|(k, _)| *k == parent_block) {
                        Some((_, b)) => b,
                        None => {
                            blocks.push((
                                parent_block,
                                BlockBuild {
                                    text: String::new(),
                                    u16_len: 0,
                                    pieces: Vec::new(),
                                    right: rights.get(&parent_block).copied(),
                                },
                            ));
                            &mut blocks.last_mut().expect("just pushed").1
                        }
                    };
                    // A piece that starts a new visual line is a hard line
                    // break: web apps such as Slack put a message's lines,
                    // list items and headings in one block, and rules anchor
                    // on line starts and the model reads lines.
                    if !b.text.is_empty()
                        && !b.text.ends_with('\n')
                        && starts_new_line(&b.pieces, &el, frame, b.right, &text)
                    {
                        let trimmed = b.text.trim_end_matches([' ', '\t']).len();
                        b.u16_len -= b.text.len() - trimmed;
                        b.text.truncate(trimmed);
                        b.text.push('\n');
                        b.u16_len += 1;
                    } else if !b.text.is_empty()
                        && !b.text.ends_with(char::is_whitespace)
                        && !text.starts_with(char::is_whitespace)
                    {
                        // Keep words apart when pieces don't carry their own spaces.
                        b.text.push(' ');
                        b.u16_len += 1;
                    }
                    let n16 = text.encode_utf16().count();
                    let brk = b.text.ends_with('\n');
                    b.pieces.push(Piece {
                        el,
                        clip,
                        web: web.clone(),
                        u: b.u16_len..b.u16_len + n16,
                        frame,
                        shown: None,
                        brk,
                    });
                    b.text.push_str(&text);
                    b.u16_len += n16;
                    continue;
                }
                _ => {}
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let block = if INLINE_ROLES.contains(&r.as_str()) || inline_group(sub.as_deref()) {
                parent_block
            } else {
                me
            };
            let web = if r == role::WEB_AREA {
                Some(el.clone())
            } else {
                web
            };
            if let Some(c) = v[4].clone() {
                // Reverse so the stack pops children in document order.
                for c in ax::as_elements(c).into_iter().rev() {
                    stack.push((c, depth + 1, block, clip, web.clone()));
                }
            }
        }
        // Blocks in document order (the order their first piece was seen).
        for (_, b) in blocks {
            st.blocks += 1;
            let i = self.targets.len();
            let len = b.text.len();
            self.targets.push(Target::Block { pieces: b.pieces });
            out.push(TextSnapshot {
                text: Redacted::new(b.text),
                visible: 0..len,
                target: i,
            });
        }
        st.walk_ms = t0.elapsed().as_secs_f64() * 1000.0;
        st.bytes = bytes;
        self.stats = st;
        self.stale = false;
        self.resume = (out_of_time && !stack.is_empty()).then_some(stack);
        if out_of_time {
            self.strike();
        } else if !continuing {
            self.slow_strikes = 0;
        }
        out
    }

    /// One more sign the app is too slow for accessibility reads.
    fn strike(&mut self) {
        if self.forced.is_some() {
            return;
        }
        self.slow_strikes += 1;
        if self.slow_strikes >= SLOW_STRIKES && !self.ocr_app {
            self.ocr_app = true;
            if let Some(p) = self.slow_pid {
                self.slow_apps.insert(p);
            }
            self.fast_probes = 0;
            self.ocr_passes = 0;
            self.resume = None;
            self.stale = true;
            self.stats.switched_to_ocr = true;
        }
    }

    /// The last pass ran out of time; another pass will continue the walk.
    pub fn walk_pending(&self) -> bool {
        self.resume.is_some()
    }

    /// Re-read the text of the elements found by the last walk without
    /// walking again (typing into a field, a slide's text box).
    fn reread(&mut self) -> Vec<TextSnapshot> {
        let t0 = Instant::now();
        let mut out = Vec::new();
        let mut bytes = 0;
        for i in 0..self.targets.len() {
            if secure_input_enabled() {
                return Vec::new();
            }
            let snap = match &mut self.targets[i] {
                Target::Field { .. } => self.read_field(i),
                Target::Block { pieces } => {
                    // Keep the line breaks the walk found: rules anchor on
                    // line starts and the model reads lines.
                    let values: Vec<(String, bool)> = pieces
                        .iter()
                        .map(|p| (p.el.string_attr(attr::VALUE).unwrap_or_default(), p.brk))
                        .collect();
                    let (text, ranges) =
                        join_pieces(values.iter().map(|(v, b)| (v.as_str(), *b)));
                    for (p, r) in pieces.iter_mut().zip(ranges) {
                        p.u = r;
                    }
                    let len = text.len();
                    (len > 0).then(|| TextSnapshot {
                        text: Redacted::new(text),
                        visible: 0..len,
                        target: i,
                    })
                }
                Target::Ocr { .. } => None,
            };
            if let Some(s) = snap {
                bytes += s.text.expose().len();
                out.push(s);
            }
        }
        self.stats = Stats {
            blocks: self.targets.len(),
            bytes,
            walk_ms: t0.elapsed().as_secs_f64() * 1000.0,
            cached: true,
            ..Stats::default()
        };
        out
    }

    /// OCR the window and turn its lines into paragraph snapshots.
    /// Read a window by screenshot. With `content`, only text whose centre
    /// lies inside it (AX global coordinates) is kept.
    fn read_ocr(&mut self, pid: i32, wframe: Rect, content: Option<Rect>) -> Vec<TextSnapshot> {
        let out = Vec::new();
        if !ocr::screen_capture_allowed() {
            self.stats.needs_screen_capture = true;
            if !self.asked_screen_capture {
                self.asked_screen_capture = true;
                ocr::request_screen_capture();
            }
            return out;
        }
        let page = match self.ocr.read_window(pid, wframe) {
            Ok(p) => p,
            Err(e) => {
                self.stats.ocr_fail = Some(e);
                return out;
            }
        };
        let skip = self
            .deck_parts
            .as_ref()
            .map(|d| d.skip.clone())
            .unwrap_or_default();
        let out = self.ocr_targets(&page, &|r: Rect| {
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            content.map_or(true, |c| c.contains(x, y)) && !skip.iter().any(|b| b.contains(x, y))
        });
        self.stats.ocr = Some((page.capture_ms, page.ocr_ms, page.lines.len()));
        self.page = Some(page);
        out
    }

    /// Read the text boxes accessibility can't place (see
    /// [`Stats::unplaced`]) from a screenshot of the window: the lines whose
    /// centre lies in one. `only`: nothing else in the window was readable,
    /// so this read counts as a screenshot read.
    fn read_unplaced(&mut self, only: bool) -> Vec<TextSnapshot> {
        let (Some(pid), Some(w)) = (self.pid, self.window) else {
            return Vec::new();
        };
        if !ocr::screen_capture_allowed() {
            self.stats.needs_screen_capture = true;
            if !self.asked_screen_capture {
                self.asked_screen_capture = true;
                ocr::request_screen_capture();
            }
            return Vec::new();
        }
        let page = match self.ocr.read_window(pid, w) {
            Ok(p) => p,
            Err(e) => {
                self.stats.ocr_fail = Some(e);
                return Vec::new();
            }
        };
        let boxes = std::mem::take(&mut self.unplaced);
        let out = self.ocr_targets(&page, &|r: Rect| {
            let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            boxes.iter().any(|b| b.contains(x, y))
        });
        self.unplaced = boxes;
        let read = Some((page.capture_ms, page.ocr_ms, page.lines.len()));
        // With accessibility text beside it, the read keeps its hit tests;
        // either way a screenshot needs no settling.
        if only {
            self.stats.ocr = read;
        } else {
            self.stats.mask = read;
        }
        self.page = Some(page);
        out
    }

    /// One snapshot (and `Target::Ocr`) per paragraph of a screenshot's
    /// lines, keeping the lines whose screen rect `keep` accepts.
    fn ocr_targets(&mut self, page: &Page, keep: &dyn Fn(Rect) -> bool) -> Vec<TextSnapshot> {
        let mut out = Vec::new();
        let boxes: Vec<Rect> = page.lines.iter().map(|l| l.bbox).collect();
        let inside = |li: usize| keep(page.to_screen(boxes[li]));
        for mut para in ocr::paragraphs(&boxes) {
            para.retain(|&li| inside(li));
            if para.is_empty() {
                continue;
            }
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
                    let hard = crate::geometry::hard_break(
                        boxes[p],
                        page.lines[p].text.expose(),
                        s,
                        right,
                    );
                    text.push(if hard { '\n' } else { ' ' });
                    u += 1;
                }
                prev = Some(li);
                let n = s.encode_utf16().count();
                lines.push((li, u..u + n));
                text.push_str(s);
                u += n;
            }
            let i = self.targets.len();
            let len = text.len();
            self.targets.push(Target::Ocr { lines });
            out.push(TextSnapshot {
                text: Redacted::new(text),
                visible: 0..len,
                target: i,
            });
        }
        out
    }

    fn read_field(&self, i: usize) -> Option<TextSnapshot> {
        let Target::Field { el, .. } = &self.targets[i] else {
            return None;
        };
        let v = el.multi(&[attr::VALUE, attr::VISIBLE_CHARACTER_RANGE]);
        let value = v[0].as_deref().and_then(ax::as_string)?;
        field_snapshot(value, v[1].as_deref().and_then(ax::as_range), i)
    }

    /// Metadata about the focused element for debugging new apps: role,
    /// subrole, length and supported parameterized attributes. Never text.
    pub fn describe_focus(&self) -> String {
        let sys = Element::system_wide();
        let Some(el) = sys.element_attr(attr::FOCUSED_UI_ELEMENT) else {
            return format!(
                "no focused element (err {})",
                sys.attr_error(attr::FOCUSED_UI_ELEMENT)
            );
        };
        format!(
            "role={:?} subrole={:?} chars={:?} params={}",
            el.string_attr(attr::ROLE),
            el.string_attr(attr::SUBROLE),
            el.number_attr(attr::NUMBER_OF_CHARACTERS),
            el.param_attr_names().len(),
        )
    }
}

impl TextSource for MacTextSource {
    fn snapshots(&mut self) -> Vec<TextSnapshot> {
        if secure_input_enabled() {
            self.targets.clear();
            self.stale = true;
            return Vec::new();
        }
        let ocr = self.targets.iter().any(|t| matches!(t, Target::Ocr { .. }));
        let out = if self.stale
            || ocr
            || !self.unplaced.is_empty()
            || self.targets.is_empty()
            || self.resume.is_some()
        {
            self.walk()
        } else {
            self.reread()
        };
        self.set_anchors();
        let ax_read = !self.targets.iter().any(|t| matches!(t, Target::Ocr { .. }));
        let mut out = out;
        if self.mask_on && ax_read && !out.is_empty() {
            // The mask's screenshot also reads the boxes it can't place.
            // It costs a full-window capture and text recognition (~150-300
            // ms), while apps re-announce unchanged content all the time (a
            // timestamp ticking over, a presence dot): when the text read
            // and the window's pixels are both as they were when the last
            // mask was taken, that mask still holds.
            let key = self.read_fingerprint(&out);
            let thumb = self.pid.and_then(ocr::window_thumb);
            let miss = match (&self.mask_basis, &thumb) {
                _ if self.mask.is_none() => Some(("new", 0.0)),
                (Some((k, t, _)), Some(now)) => {
                    let changed = t.changed(now);
                    if *k != key {
                        Some(("text", changed))
                    } else if changed > MASK_THUMB_SAME {
                        Some(("pixels", changed))
                    } else {
                        None
                    }
                }
                _ => Some(("new", 0.0)),
            };
            match (miss, &self.mask_basis) {
                (None, Some((_, _, page))) => {
                    self.stats.mask = Some((page.capture_ms, page.ocr_ms, page.lines.len()));
                    self.stats.mask_reused = true;
                    self.page = Some(page.clone());
                }
                _ => {
                    self.stats.mask_miss = miss;
                    self.read_mask();
                    self.mask_basis = match (&self.page, thumb) {
                        (Some(p), Some(t)) if self.mask.is_some() && self.stats.mask.is_some() => {
                            Some((key, t, p.clone()))
                        }
                        _ => None,
                    };
                }
            }
            out.extend(self.text_without_ax());
        } else {
            self.mask = None;
            self.mask_basis = None;
            if ax_read && !self.unplaced.is_empty() {
                out.extend(self.read_unplaced(out.is_empty()));
            }
        }
        self.stats.unplaced = self.unplaced.len();
        out
    }

    fn rects_for(&mut self, target: usize, utf16: Range<usize>, text: &str) -> Vec<(Rect, Rect)> {
        let Some(t) = self.targets.get(target) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match t {
            Target::Field { el, clip, .. } => {
                out.extend(
                    element_rects(el, utf16, text)
                        .into_iter()
                        .filter(|r| shows_in(r, clip))
                        .map(|r| (r, *clip)),
                );
            }
            Target::Ocr { lines } => {
                let Some(page) = &self.page else { return out };
                let window = page.window;
                for (li, u) in lines {
                    let a = utf16.start.max(u.start);
                    let b = utf16.end.min(u.end);
                    if a >= b {
                        continue;
                    }
                    if let Some(bx) = self.ocr.range_box(*li, a - u.start, b - a) {
                        let r = ocr::to_screen(bx, window);
                        if shows_in(&r, &window) {
                            out.push((r, window));
                        }
                    }
                }
            }
            Target::Block { pieces, .. } => {
                // Ask each piece the span overlaps for its part.
                for p in pieces {
                    let a = utf16.start.max(p.u.start);
                    let b = utf16.end.min(p.u.end);
                    if a >= b {
                        continue;
                    }
                    let sub = utf16_slice(text, a - utf16.start..b - utf16.start);
                    let local = a - p.u.start..b - p.u.start;
                    let rects = match (&p.web, self.webkit) {
                        (Some(web), true) => webkit_rects(web, &p.el, local, sub),
                        _ => element_rects(&p.el, local, sub),
                    };
                    out.extend(
                        rects
                            .into_iter()
                            .filter(|r| shows_in(r, &p.clip))
                            .map(|r| (r, p.clip)),
                    );
                }
            }
        }
        if let Some(mask) = self.mask.as_deref() {
            // Keep only the stretches of each line the screenshot shows:
            // a popover or menu drawn inside the window over part of a
            // line hides that part of its underline, not the whole line.
            let words = mask_tokens(text);
            out = out
                .into_iter()
                .flat_map(|(r, clip)| {
                    mask_spans(mask, &r, &words)
                        .into_iter()
                        .map(move |p| (p, clip))
                })
                .collect();
        }
        out
    }
}

/// Words for matching accessibility text against a screenshot's: letters
/// and digits, lowercased, 3+ characters (OCR drops or mangles short ones).
fn mask_words(text: &str) -> Vec<String> {
    mask_tokens(text)
        .into_iter()
        .filter(|w| w.chars().count() >= 3)
        .collect()
}

/// Every word, any length, lowercased letters and digits only. The mask
/// keeps these so a short piece of a line ("PR") can still be matched.
fn mask_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// Parts of a text-line rect where the screenshot has this text: the
/// x-extent of its lines in that band that share a word of 3+ letters with
/// it (or, for a piece of only short words such as "PR", all of whose words
/// are in it), padded a little and joined across gaps shorter than the line
/// is tall. `words` are the text's `mask_tokens`.
fn mask_spans(mask: &[(Rect, Vec<String>)], r: &Rect, words: &[String]) -> Vec<Rect> {
    mask_debug(format_args!(
        "line {:.0},{:.0} {:.0}x{:.0} words={} mask={}",
        r.x,
        r.y,
        r.w,
        r.h,
        words.len(),
        mask.len()
    ));
    let long = |w: &String| w.chars().count() >= 3;
    let shows = |ws: &[String]| {
        if ws.iter().any(long) {
            reads_in_order(ws, words)
        } else {
            !ws.is_empty() && ws.iter().all(|w| words.contains(w))
        }
    };
    let pad = 0.3 * r.h;
    let mut spans: Vec<(f64, f64)> = mask
        .iter()
        .filter(|(b, ws)| {
            let overlap_v = r.max_y().min(b.max_y()) - r.y.max(b.y);
            let overlap_h = r.max_x().min(b.max_x()) - r.x.max(b.x);
            // On the line itself, not a line of something else drawn
            // partly across its band.
            let centered = ((b.y + b.h / 2.0) - (r.y + r.h / 2.0)).abs() <= 0.5 * r.h;
            let keep = overlap_v >= 0.5 * r.h.min(b.h)
                && centered
                && overlap_h > 0.0
                && (words.is_empty() || shows(ws));
            if overlap_h > 0.0 && overlap_v > 0.0 {
                mask_debug(format_args!(
                    "  box {:.0},{:.0} {:.0}x{:.0} ov={:.1} centered={} shows={} keep={} words={}",
                    b.x,
                    b.y,
                    b.w,
                    b.h,
                    overlap_v,
                    centered,
                    words.is_empty() || shows(ws),
                    keep,
                    ws.len()
                ));
            }
            keep
        })
        .map(|(b, _)| ((b.x - pad).max(r.x), (b.max_x() + pad).min(r.max_x())))
        .filter(|(a, b)| b > a)
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match joined.last_mut() {
            Some(last) if a - last.1 < r.h => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    joined
        .into_iter()
        .filter(|(a, b)| b - a >= 2.0)
        .map(|(a, b)| Rect::new(a, r.y, b - a, r.h))
        .collect()
}

/// TELLS_DEBUG_MASK=<file>: append how each underlined line was matched
/// against the screenshot (geometry and counts only, no text).
fn mask_debug(args: std::fmt::Arguments) {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var_os("TELLS_DEBUG_MASK").map(Into::into)) else {
        return;
    };
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{args}");
    }
}

/// Whether a screenshot line's words (`ws`) read as part of the text
/// (`words`). When both have two or more 3+ letter words, two of the
/// line's must follow each other in the text (a few words apart at most):
/// words that merely occur somewhere in it don't count, so a sticky header
/// titled "Fix scores in Slides" over a paragraph using those words doesn't
/// keep the underline under it.
fn reads_in_order(ws: &[String], words: &[String]) -> bool {
    let long = |w: &&String| w.chars().count() >= 3;
    let found: Vec<&String> = ws.iter().filter(long).filter(|w| words.contains(w)).collect();
    let need = 2
        .min(ws.iter().filter(long).count())
        .min(words.iter().filter(long).count());
    if need <= 1 {
        return !found.is_empty();
    }
    found.windows(2).any(|pair| {
        (0..words.len()).filter(|&i| &words[i] == pair[0]).any(|i| {
            words[i + 1..(i + 4).min(words.len())]
                .iter()
                .any(|w| w == pair[1])
        })
    })
}

/// A box clipped to a point: the "visually hidden" pattern web pages use for
/// screen-reader-only text (a 1x1 box with its overflow hidden). Its text
/// is laid out, and reports real line bounds, on top of the visible text
/// next to it, but none of it is drawn. (Browsers also squash boxes
/// scrolled out of view to a 1 pt strip at the viewport's edge; those are
/// kept, as text read ahead of scrolling.)
fn visually_hidden(f: &Rect) -> bool {
    f.w <= HIDDEN_MAX && f.h <= HIDDEN_MAX
}

/// Largest width and height (points) of a box that hides its contents.
const HIDDEN_MAX: f64 = 1.5;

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

trait MovedExt {
    fn is_none_or_moved(&self, was: &Rect) -> bool;
}

impl MovedExt for Option<Rect> {
    fn is_none_or_moved(&self, was: &Rect) -> bool {
        match self {
            None => true,
            Some(r) => {
                (r.x - was.x).abs() > 0.5
                    || (r.y - was.y).abs() > 0.5
                    || (r.w - was.w).abs() > 0.5
                    || (r.h - was.h).abs() > 0.5
            }
        }
    }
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

/// Snapshot of an editable field's text, limited to its visible lines.
/// The page area (AXWebArea) of a browser window, found breadth first within
/// a small budget of elements. `None` when the browser doesn't expose one.
fn web_area(win: &Element) -> Option<Element> {
    let mut queue = std::collections::VecDeque::from([(win.clone(), 0u32)]);
    let mut seen = 0;
    while let Some((el, depth)) = queue.pop_front() {
        seen += 1;
        if seen > 400 {
            break;
        }
        if el.string_attr(attr::ROLE).as_deref() == Some(role::WEB_AREA) {
            return Some(el);
        }
        if depth < 10 {
            if let Some(kids) = el.attr("AXChildren") {
                queue.extend(ax::as_elements(kids).into_iter().map(|k| (k, depth + 1)));
            }
        }
    }
    None
}

/// For a web deck: the page area, the slide on it, and the areas to leave
/// out, the same way in every deck app. Deck pages draw the slide as one
/// large picture (an image, or an SVG drawing) the size of the slide pane;
/// thumbnails are small. Text off the slide (speaker notes, in the editor
/// or presenter view) is read too and judged as writing. Thumbnails,
/// toolbars, the ribbon and buttons ("Beautify this slide") are left out.
/// `None` when a PowerPoint-looking title (`office`) is on a page that
/// isn't served by Office.
fn web_slide_area(win: &Element, office: bool) -> Option<(Rect, DeckArea)> {
    let web = web_area(win)?;
    if office {
        let url = web.url_attr("AXURL")?;
        if !office_host(&url) {
            return None;
        }
    }
    let page = web.frame().filter(|f| !f.is_empty())?;
    let mut images: Vec<Rect> = Vec::new();
    let mut buttons: Vec<Rect> = Vec::new();
    let mut bars: Vec<Rect> = Vec::new();
    let mut fields: Vec<Rect> = Vec::new();
    // Pictures of other slides (in a navigation region).
    let mut others: Vec<Rect> = Vec::new();
    let mut ribbon: Option<Rect> = None;
    // (element, depth, inside a navigation landmark)
    let mut stack = vec![(web, 0u32, false)];
    let mut seen = 0;
    let t = Instant::now();
    while let Some((el, depth, nav)) = stack.pop() {
        seen += 1;
        if seen > 3000 || t.elapsed() > Duration::from_millis(250) {
            break;
        }
        let r = el.string_attr(attr::ROLE);
        // Text runs hold nothing to find; most of a deck page is these.
        if r.as_deref() == Some("AXStaticText") {
            continue;
        }
        let desc = || el.string_attr("AXRoleDescription");
        match r.as_deref() {
            // A picture of a slide: an image, or a drawing (an SVG, which
            // Chrome calls a "graphic") that the editor doesn't mark as one.
            // In a navigation region (the filmstrip, grid view, a slide
            // sorter) they are other slides, never the one on screen.
            Some("AXImage") => {
                let to = if nav { &mut others } else { &mut images };
                to.extend(el.frame());
                continue;
            }
            Some("AXGroup") if desc().as_deref() == Some("graphic") => {
                let to = if nav { &mut others } else { &mut images };
                to.extend(el.frame())
            }
            // Text boxes (the speaker notes) are read, even when the text
            // in them is drawn as a picture.
            Some("AXTextArea") => fields.extend(el.frame()),
            // Buttons ("Beautify this slide", thumbnails in presenter view)
            // are the editor's, not the slide's.
            Some("AXButton" | "AXPopUpButton" | "AXMenuButton") => {
                buttons.extend(el.frame());
                continue;
            }
            // The ribbon and toolbars hold no slide and no notes.
            Some("AXToolbar" | "AXTabGroup" | "AXMenuBar" | "AXMenu") => {
                bars.extend(el.frame());
                continue;
            }
            _ => {}
        }
        let sub = el.string_attr("AXSubrole");
        let nav = nav || sub.as_deref() == Some("AXLandmarkNavigation");
        if sub.as_deref() == Some("AXTabPanel") {
            // The open ribbon tab. The simplified ribbon floats over the top
            // of the slide area and reports no height.
            if let Some(f) = el.frame() {
                ribbon = Some(ribbon.map_or(f, |b: Rect| if f.y > b.y { f } else { b }));
                bars.push(Rect::new(f.x, f.y, f.w, f.h.max(RIBBON_MIN_H)));
            }
            continue;
        }
        if depth < 40 {
            if let Some(kids) = el.attr("AXChildren") {
                stack.extend(
                    ax::as_elements(kids)
                        .into_iter()
                        .rev()
                        .map(|k| (k, depth + 1, nav)),
                );
            }
        }
    }
    // Only other slides' pictures (grid view, a slide sorter): no slide.
    let slide = if images.is_empty() && !others.is_empty() {
        None
    } else {
        pick_slide(page, &images, ribbon)
    };
    let pictures: Vec<Rect> = images.iter().chain(&others).copied().collect();
    let skip = deck_skip(slide, &pictures, &buttons, &bars, &fields);
    let looked = (seen, images.len(), t.elapsed().as_millis() as u32);
    Some((
        page,
        DeckArea {
            slide,
            skip,
            looked,
        },
    ))
}

/// For the log: slide found, areas left out, and (elements looked at,
/// pictures, ms) while finding it.
pub type DeckDebug = (Option<Rect>, usize, (usize, usize, u32));

/// The parts of a web deck page Tells reads.
#[derive(Clone)]
struct DeckArea {
    /// The slide on screen; `None` when the page shows only thumbnails
    /// (grid view), so no slide is scored.
    slide: Option<Rect>,
    /// Areas whose text is left out: other slides' thumbnails, toolbars,
    /// buttons.
    skip: Vec<Rect>,
    /// For the log: elements looked at, pictures found, milliseconds.
    looked: (usize, usize, u32),
}

/// What to leave out of a deck page: pictures that don't overlap the slide
/// (thumbnails; with no slide, every picture) unless they are drawn inside
/// a text box (the notes), toolbars, and buttons unless the slide sits
/// inside one.
fn deck_skip(
    slide: Option<Rect>,
    images: &[Rect],
    buttons: &[Rect],
    bars: &[Rect],
    fields: &[Rect],
) -> Vec<Rect> {
    let mid = |r: &Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let holds_slide = |b: &Rect| {
        slide.is_some_and(|s| {
            let (x, y) = mid(&s);
            b.contains(x, y)
        })
    };
    let in_field = |f: &Rect| {
        let (x, y) = mid(f);
        fields.iter().any(|t| t.contains(x, y))
    };
    images
        .iter()
        .filter(|f| slide.map_or(true, |s| intersect(&s, f).is_none()))
        .filter(|f| !in_field(f))
        .chain(buttons.iter().filter(|b| !holds_slide(b)))
        .chain(bars.iter())
        .filter(|f| !f.is_empty())
        .copied()
        .collect()
}

/// Slides shorter than this (points) are too small for a screenshot read.
const MIN_SLIDE_H: f64 = 250.0;

/// Whether a picture is a grid of slide thumbnails (grid view, slide
/// sorter) rather than a slide: it holds three or more slide-shaped
/// pictures of about the same size, each a small part of it.
fn is_grid(b: &Rect, pics: &[Rect]) -> bool {
    let size = |r: &Rect| r.w * r.h;
    let tiles: Vec<f64> = pics
        .iter()
        .filter(|f| {
            let aspect = f.w / f.h.max(1.0);
            b.contains(f.x + f.w / 2.0, f.y + f.h / 2.0)
                && (1.2..=2.0).contains(&aspect)
                && (0.02..=0.4).contains(&(size(f) / size(b)))
        })
        .map(size)
        .collect();
    let Some(&big) = tiles.iter().max_by(|a, b| a.total_cmp(b)) else {
        return false;
    };
    tiles.iter().filter(|&&t| t >= big * 0.8).count() >= 3
}

/// The slide among a deck page's pictures: the largest landscape one, when
/// it covers a fifth of the page (the editor, a slideshow) or is at least
/// twice the size of every other picture outside it (presenter view, with
/// the next slide beside it). Thumbnails alone (grid view) don't count.
/// Trimmed by a ribbon that overlaps its top. The whole page when there
/// are no pictures at all (a page still loading, or drawn some other way);
/// `None` when there are pictures but none is the slide.
fn pick_slide(page: Rect, images: &[Rect], ribbon: Option<Rect>) -> Option<Rect> {
    let size = |r: &Rect| r.w * r.h;
    let pics: Vec<Rect> = images
        .iter()
        .filter_map(|f| intersect(&page, f))
        .filter(|f| f.w >= f.h)
        .collect();
    let best = pics.iter().copied().filter(|b| !is_grid(b, &pics)).fold(
        None,
        |b: Option<Rect>, f| match b {
            Some(b) if size(&b) >= size(&f) => Some(b),
            _ => Some(f),
        },
    );
    let best = best.filter(|b| {
        let share = size(b) / size(&page);
        let inside = |f: &Rect| {
            f.x >= b.x - 2.0
                && f.y >= b.y - 2.0
                && f.max_x() <= b.max_x() + 2.0
                && f.max_y() <= b.max_y() + 2.0
        };
        let runner_up = pics
            .iter()
            .filter(|f| !inside(f))
            .map(size)
            .fold(0.0, f64::max);
        // Too small to read reliably by screenshot (presenter view's
        // preview): leave the slide unscored rather than misjudge it.
        b.h >= MIN_SLIDE_H && (share >= 0.2 || (share >= 0.04 && size(b) >= runner_up * 2.0))
    });
    let mut area = match best {
        Some(b) => b,
        None if pics.is_empty() => page,
        None => return None,
    };
    if let Some(r) = ribbon {
        let bottom = r.y + r.h.max(RIBBON_MIN_H);
        let overlaps = r.x < area.max_x() && area.x < r.max_x();
        if overlaps && r.y >= area.y - 8.0 && r.y < area.y + 80.0 && bottom > area.y {
            let cut = (bottom - area.y).min(area.h);
            area.y += cut;
            area.h -= cut;
        }
    }
    Some(area)
}

fn field_snapshot(
    value: String,
    vis: Option<objc2_core_foundation::CFRange>,
    i: usize,
) -> Option<TextSnapshot> {
    if value.trim().is_empty() || value.len() as i64 > MAX_CHARS * 3 {
        return None;
    }
    let text = Redacted::new(value);
    let s = text.expose();
    let visible = match vis {
        Some(r) if r.length > 0 => {
            // A screenful before and after, so scrolling reveals text that
            // is already underlined.
            let (loc, len) = (r.location.max(0), r.length.max(0));
            let start = utf16_to_byte(s, (loc - len).max(0) as usize);
            let end = utf16_to_byte(s, (loc + 2 * len) as usize);
            widen_to_lines(s, start..end)
        }
        _ => 0..s.len(),
    };
    Some(TextSnapshot {
        text,
        visible,
        target: i,
    })
}

/// Line rects for a UTF-16 range of one element's text. Spans that wrap
/// are split into words and merged back per line.
fn element_rects(el: &Element, utf16: Range<usize>, text: &str) -> Vec<Rect> {
    let Some(whole) = el.bounds_for_range(utf16.start, utf16.len()) else {
        return Vec::new();
    };
    let line_h = el
        .bounds_for_range(utf16.start, 1)
        .map(|r| r.h)
        .filter(|h| *h > 0.0)
        .unwrap_or(whole.h);
    if whole.h <= line_h * 1.5 {
        return vec![whole];
    }
    let words = word_ranges_utf16(text)
        .filter_map(|w| el.bounds_for_range(utf16.start + w.start, w.len()))
        .collect();
    merge_line_rects(words, line_h)
}

/// Line rects for a UTF-16 range of a WebKit static text, through text
/// markers: the element's own marker range gives its document index, and
/// markers at that index plus offsets give exact bounds.
/// Bounds of a UTF-16 range of a WebKit static text, as one rect.
fn webkit_bounds(web: &Element, el: &Element, utf16: Range<usize>) -> Option<Rect> {
    let base = webkit_base(web, el)?;
    let a = web.param_attr(
        attr::MARKER_FOR_INDEX,
        &ax::number_value(base + utf16.start as i64),
    )?;
    let b = web.param_attr(
        attr::MARKER_FOR_INDEX,
        &ax::number_value(base + utf16.end as i64),
    )?;
    let range = web.param_attr(attr::MARKER_RANGE_FOR_UNORDERED, &ax::pair(&a, &b))?;
    ax::as_rect(&*web.param_attr(attr::BOUNDS_FOR_MARKER_RANGE, &range)?)
}

fn webkit_rects(web: &Element, el: &Element, utf16: Range<usize>, text: &str) -> Vec<Rect> {
    let Some(base) = webkit_base(web, el) else {
        return Vec::new();
    };
    let bounds = |r: Range<usize>| -> Option<Rect> {
        let a = web.param_attr(
            attr::MARKER_FOR_INDEX,
            &ax::number_value(base + r.start as i64),
        )?;
        let b = web.param_attr(
            attr::MARKER_FOR_INDEX,
            &ax::number_value(base + r.end as i64),
        )?;
        let range = web.param_attr(attr::MARKER_RANGE_FOR_UNORDERED, &ax::pair(&a, &b))?;
        ax::as_rect(&*web.param_attr(attr::BOUNDS_FOR_MARKER_RANGE, &range)?)
    };
    let Some(whole) = bounds(utf16.clone()) else {
        return Vec::new();
    };
    let line_h = bounds(utf16.start..utf16.start + 1)
        .map(|r| r.h)
        .filter(|h| *h > 0.0)
        .unwrap_or(whole.h);
    if whole.h <= line_h * 1.5 {
        return vec![whole];
    }
    let words = word_ranges_utf16(text)
        .filter_map(|w| bounds(utf16.start + w.start..utf16.start + w.end))
        .collect();
    merge_line_rects(words, line_h)
}

/// Document index of the first character of a WebKit element.
fn webkit_base(web: &Element, el: &Element) -> Option<i64> {
    let range = web.param_attr(attr::MARKER_RANGE_FOR_ELEMENT, &el.0)?;
    let range = range
        .downcast::<objc2_application_services::AXTextMarkerRange>()
        .ok()?;
    let start = unsafe { range.start_marker() };
    ax::as_i64(&*web.param_attr(attr::INDEX_FOR_MARKER, &start)?)
}

/// Substring of `s` by UTF-16 offsets.
fn utf16_slice(s: &str, r: Range<usize>) -> &str {
    let a = utf16_to_byte(s, r.start);
    let b = utf16_to_byte(s, r.end);
    &s[a..b.max(a)]
}

/// Byte offset of the char at UTF-16 offset `u` (clamped to the end).
pub fn utf16_to_byte(s: &str, u: usize) -> usize {
    let mut units = 0;
    for (b, ch) in s.char_indices() {
        if units >= u {
            return b;
        }
        units += ch.len_utf16();
    }
    s.len()
}

/// Grow a byte range to start and end on line boundaries, so paragraph
/// scoring sees whole paragraphs even when only part is scrolled into view.
pub fn widen_to_lines(s: &str, r: Range<usize>) -> Range<usize> {
    let start = s[..r.start].rfind('\n').map_or(0, |i| i + 1);
    let end = s[r.end..].find('\n').map_or(s.len(), |i| r.end + i);
    start..end
}

/// UTF-16 ranges of whitespace-separated words in `text`, relative to it.
fn word_ranges_utf16(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut u = 0;
    let mut start: Option<usize> = None;
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        while let Some(ch) = chars.next() {
            let here = u;
            u += ch.len_utf16();
            if ch.is_whitespace() {
                if let Some(s) = start.take() {
                    return Some(s..here);
                }
            } else if start.is_none() {
                start = Some(here);
            }
            if chars.peek().is_none() {
                if let Some(s) = start.take() {
                    return Some(s..u);
                }
            }
        }
        None
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn reread_keeps_the_walks_line_breaks() {
        use super::join_pieces;
        // <br><br> between lines: the walk marked the pieces after them.
        let (t, r) = join_pieces([
            ("Hi Sam,", false),
            ("FYI - we are on it.", true),
            ("Thanks,", true),
            ("Pat", true),
        ]);
        assert_eq!(t, "Hi Sam,\nFYI - we are on it.\nThanks,\nPat");
        assert_eq!(r, vec![0..7, 8..27, 28..35, 36..39]);
        // Runs on one line (bold, a link) and a run that only wrapped: spaces.
        let (t, r) = join_pieces([("A", false), ("bold", false), (" run", false), ("wrapped", false)]);
        assert_eq!(t, "A bold run wrapped");
        assert_eq!(r, vec![0..1, 2..6, 6..10, 11..18]);
        // A break after text ending in a space drops the space.
        let (t, r) = join_pieces([("Line one ", false), ("Line two", true)]);
        assert_eq!(t, "Line one\nLine two");
        assert_eq!(r, vec![0..9, 9..17]);
    }

    use super::*;

    #[test]
    fn utf16_offsets_map_to_bytes() {
        let s = "é🚀 delve";
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 1), 2);
        assert_eq!(utf16_to_byte(s, 3), 6);
        assert_eq!(utf16_to_byte(s, 4), 7);
        assert_eq!(utf16_to_byte(s, 99), s.len());
    }

    #[test]
    fn widens_to_whole_lines() {
        let s = "one\ntwo three\nfour";
        let i = s.find("three").unwrap();
        assert_eq!(&s[widen_to_lines(s, i..i + 2)], "two three");
        assert_eq!(widen_to_lines(s, 0..s.len()), 0..s.len());
    }

    #[test]
    fn splits_words_in_utf16_units() {
        let w: Vec<_> = word_ranges_utf16("a 🚀b  cd").collect();
        assert_eq!(w, vec![0..1, 2..5, 7..9]);
        assert_eq!(word_ranges_utf16("  ").count(), 0);
    }

    #[test]
    fn underlines_stop_at_a_popover_inside_the_window() {
        let words = |t: &str| super::mask_tokens(t);
        // The screenshot shows the line's words left and right of a popover.
        let mask = vec![
            (Rect::new(0.0, 100.0, 120.0, 20.0), words("one thing to watch")),
            (Rect::new(300.0, 100.0, 80.0, 20.0), words("small mark")),
            (Rect::new(140.0, 100.0, 140.0, 20.0), words("Auto-fix")),
        ];
        let line = Rect::new(0.0, 100.0, 380.0, 20.0);
        let spans = super::mask_spans(&mask, &line, &words("thing to watch on a small mark"));
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert!(spans[0].max_x() < 140.0 && spans[1].x > 280.0, "{spans:?}");
        // Unobstructed: one box, one full-length span.
        let mask = vec![(Rect::new(0.0, 100.0, 380.0, 20.0), words("thing to watch small mark"))];
        let spans = super::mask_spans(&mask, &line, &words("thing to watch small mark"));
        assert_eq!(spans.len(), 1);
        assert!((spans[0].w - 380.0).abs() < 1e-6);
        // A short piece right of the popover ("PR") still counts when its
        // words are the line's; a popover's own short label doesn't.
        let mask = vec![
            (Rect::new(0.0, 100.0, 120.0, 20.0), words("screenshot a")),
            (Rect::new(140.0, 100.0, 140.0, 20.0), words("OK")),
            (Rect::new(300.0, 100.0, 20.0, 20.0), words("PR")),
        ];
        let spans = super::mask_spans(&mask, &line, &words("screenshot a pull PR"));
        assert_eq!(spans.len(), 2, "{spans:?}");
        // A header whose title shares words with the paragraph, but not
        // as a run of it, doesn't keep the underline under it.
        let mask = vec![(
            Rect::new(0.0, 100.0, 380.0, 20.0),
            words("Fix different scores in Slides vs PowerPoint"),
        )];
        let para = words(
            "The scores differ a lot because Slides was read over the whole page \
             while PowerPoint was cropped, so the fix differs",
        );
        assert!(super::mask_spans(&mask, &line, &para).is_empty());
        // Words the screenshot doesn't show there: hidden.
        assert!(super::mask_spans(&mask, &line, &words("elsewhere entirely")).is_empty());
    }

    #[test]
    fn hairline_boxes_hide_their_text() {
        // A screen-reader-only heading: 1x1, its text overflowing it.
        assert!(visually_hidden(&Rect::new(39.0, 133.0, 1.0, 1.0)));
        // Scrolled out of view: squashed to a strip, still read ahead.
        assert!(!visually_hidden(&Rect::new(40.0, 33.0, 818.0, 1.0)));
        assert!(!visually_hidden(&Rect::new(39.0, 135.0, 829.0, 17.0)));
        assert!(!visually_hidden(&Rect::new(0.0, 0.0, 4.0, 16.0)));
    }

    #[test]
    fn clipping() {
        let clip = Rect::new(0.0, 100.0, 500.0, 300.0);
        assert!(shows_in(&Rect::new(10.0, 120.0, 50.0, 18.0), &clip));
        assert!(
            !shows_in(&Rect::new(10.0, 390.0, 50.0, 18.0), &clip),
            "cut off at the bottom"
        );
        assert!(
            !shows_in(&Rect::new(10.0, 90.0, 50.0, 18.0), &clip),
            "cut off at the top"
        );
        assert_eq!(
            intersect(&clip, &Rect::new(400.0, 0.0, 200.0, 200.0)),
            Some(Rect::new(400.0, 100.0, 100.0, 100.0))
        );
        assert_eq!(intersect(&clip, &Rect::new(600.0, 0.0, 10.0, 10.0)), None);
    }

    #[test]
    fn utf16_slices() {
        assert_eq!(utf16_slice("a🚀bc", 1..4), "🚀b");
        assert_eq!(utf16_slice("abc", 2..9), "c");
    }
}

#[cfg(test)]
mod web_deck_tests {
    use super::*;

    #[test]
    fn powerpoint_titles() {
        let t = "Review_2026-11-18.pptx - High memory usage - 1.1 GB - Google Chrome";
        assert_eq!(ppt_title(t), Some("Review_2026-11-18.pptx"));
        assert_eq!(deck_title(t), Some("Review_2026-11-18.pptx"));
        assert_eq!(ppt_title("test.pptx"), Some("test.pptx"));
        assert_eq!(
            ppt_title("Old deck.PPT - Google Chrome"),
            Some("Old deck.PPT")
        );
        assert_eq!(ppt_title("notes.pptxyz - Google Chrome"), None);
        assert_eq!(ppt_title("How to use PowerPoint - Google Search"), None);
    }

    #[test]
    fn slides_title_drops_browser_suffix() {
        let t = "Plan - Google Slides - High memory usage - 971 MB - Google Chrome";
        assert_eq!(deck_title(t), Some("Plan - Google Slides"));
    }

    /// Frames measured on a Google Slides editor (screen points): the
    /// slide pane's image, a filmstrip thumbnail and a toolbar icon.
    #[test]
    fn slide_is_the_big_image() {
        let page = Rect::new(126.0, 114.0, 1266.0, 801.0);
        let slide = Rect::new(362.0, 247.0, 926.0, 530.0);
        let thumb = Rect::new(172.0, 251.0, 146.0, 83.0);
        let icon = Rect::new(150.0, 180.0, 24.0, 24.0);
        assert_eq!(pick_slide(page, &[icon, thumb, slide], None), Some(slide));
        // Only small pictures: no slide on screen.
        assert_eq!(pick_slide(page, &[icon, thumb], None), None);
        // No pictures at all (still loading): the whole page, as before.
        assert_eq!(pick_slide(page, &[], None), Some(page));
        // Presenting: the slide fills the page.
        assert_eq!(pick_slide(page, &[page], None), Some(page));
        // The filmstrip's drawing is tall and narrow: never the slide.
        let strip = Rect::new(126.0, 227.0, 202.0, 616.0);
        assert_eq!(pick_slide(page, &[strip, thumb], None), None);
        assert_eq!(pick_slide(page, &[strip, slide, slide], None), Some(slide));
    }

    /// Presenter view (a 730x523 page): the current slide beside the
    /// previous and next slides, all small.
    #[test]
    fn presenter_and_grid_views_score_no_slide() {
        let page = Rect::new(0.0, 156.0, 730.0, 523.0);
        let current = Rect::new(19.0, 276.0, 325.0, 183.0);
        let prev = Rect::new(18.0, 480.0, 151.0, 85.0);
        let next = Rect::new(194.0, 480.0, 151.0, 85.0);
        // Its preview of the current slide is too small to read reliably
        // by screenshot, so no slide is scored there (the slideshow in the
        // other window is).
        assert_eq!(pick_slide(page, &[current, prev, next], None), None);
        // Grid view, with the grid itself drawn as one picture.
        let grid = Rect::new(126.0, 283.0, 1160.0, 560.0);
        let tiles: Vec<Rect> = (0..6)
            .map(|i| {
                Rect::new(
                    140.0 + (i % 3) as f64 * 380.0,
                    300.0 + (i / 3) as f64 * 260.0,
                    330.0,
                    186.0,
                )
            })
            .collect();
        let mut all = vec![grid];
        all.extend(&tiles);
        let big = Rect::new(0.0, 100.0, 1400.0, 900.0);
        assert_eq!(pick_slide(big, &all, None), None);
        // A slide with two pictures on it is still a slide.
        let slide = Rect::new(200.0, 200.0, 900.0, 506.0);
        let shots = [
            Rect::new(220.0, 300.0, 400.0, 225.0),
            Rect::new(650.0, 300.0, 400.0, 225.0),
        ];
        assert_eq!(
            pick_slide(big, &[slide, shots[0], shots[1]], None),
            Some(slide)
        );
        // Grid view: thumbnails of the same size, none of them the slide.
        let a = Rect::new(20.0, 200.0, 150.0, 85.0);
        let b = Rect::new(200.0, 200.0, 150.0, 85.0);
        assert_eq!(pick_slide(page, &[a, b], None), None);
    }

    #[test]
    fn thumbnails_toolbars_and_buttons_are_left_out() {
        let slide = Rect::new(362.0, 247.0, 926.0, 530.0);
        let thumb = Rect::new(172.0, 251.0, 146.0, 83.0);
        let logo = Rect::new(1200.0, 700.0, 40.0, 30.0);
        let chip = Rect::new(700.0, 760.0, 200.0, 30.0);
        let bar = Rect::new(126.0, 140.0, 1266.0, 40.0);
        let notes = Rect::new(362.0, 859.0, 910.0, 48.0);
        let notes_drawing = Rect::new(362.0, 859.0, 910.0, 48.0);
        let skip = deck_skip(
            Some(slide),
            &[slide, thumb, logo, notes_drawing],
            &[chip],
            &[bar],
            &[notes],
        );
        assert_eq!(skip, vec![thumb, chip, bar]);
        // Presenter view: the slide inside a button is kept.
        let holder = Rect::new(10.0, 260.0, 345.0, 210.0);
        let current = Rect::new(19.0, 276.0, 325.0, 183.0);
        assert!(deck_skip(Some(current), &[current], &[holder], &[], &[]).is_empty());
        // Grid view: no slide, every thumbnail left out.
        assert_eq!(deck_skip(None, &[thumb], &[], &[], &[]), vec![thumb]);
    }

    #[test]
    fn ribbon_trims_the_slide_top() {
        let page = Rect::new(0.0, 100.0, 1400.0, 800.0);
        let slide = Rect::new(200.0, 150.0, 1000.0, 600.0);
        let ribbon = Rect::new(0.0, 150.0, 1400.0, 0.0);
        let got = pick_slide(page, &[slide], Some(ribbon));
        assert_eq!(got, Some(Rect::new(200.0, 190.0, 1000.0, 560.0)));
    }

    #[test]
    fn office_hosts() {
        assert!(office_host(
            "https://powerpoint.cloud.microsoft/open/onedrive?docId=1"
        ));
        assert!(office_host(
            "https://view.officeapps.live.com/op/view.aspx?src=x"
        ));
        assert!(office_host("https://contoso.sharepoint.com/:p:/r/sites/x"));
        assert!(!office_host(
            "https://evil-sharepoint.com.example.org/x.pptx"
        ));
        assert!(!office_host("https://example.com/officeapps.live.com"));
    }
}
