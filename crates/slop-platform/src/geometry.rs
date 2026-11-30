//! Coordinate conversion between the Accessibility API and AppKit.
//!
//! AX reports rects in global "screen" coordinates whose origin is the
//! top-left of the primary display (the one with the menu bar), y growing
//! down. AppKit uses the bottom-left of that same display, y growing up.
//! Both span every display, so one flip against the primary display's
//! height converts between them; secondary displays just have origins
//! outside the primary's frame (negative x to the left, y above or below).

/// Axis-aligned rectangle. Which coordinate space it lives in is up to the
/// caller; the functions below say what they expect.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn max_x(&self) -> f64 {
        self.x + self.w
    }

    pub fn max_y(&self) -> f64 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0) || !self.x.is_finite() || !self.y.is_finite()
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.max_x() && py >= self.y && py < self.max_y()
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.max_x() && o.x < self.max_x() && self.y < o.max_y() && o.y < self.max_y()
    }

    pub fn intersection_area(&self, o: &Rect) -> f64 {
        let w = self.max_x().min(o.max_x()) - self.x.max(o.x);
        let h = self.max_y().min(o.max_y()) - self.y.max(o.y);
        if w > 0.0 && h > 0.0 {
            w * h
        } else {
            0.0
        }
    }

    pub fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(
            x,
            y,
            self.max_x().max(o.max_x()) - x,
            self.max_y().max(o.max_y()) - y,
        )
    }
}

/// Convert an AX (top-left origin) global rect to AppKit (bottom-left
/// origin) global coordinates. `primary_height` is the height of
/// `NSScreen.screens[0].frame`, the display whose top-left is AX's origin.
pub fn ax_to_cocoa(r: Rect, primary_height: f64) -> Rect {
    Rect::new(r.x, primary_height - r.y - r.h, r.w, r.h)
}

/// Pick the screen (AppKit global frames) that holds most of `r` (also
/// AppKit global) and return its index plus `r` relative to that screen's
/// origin, which is what a full-screen overlay panel on it draws in.
/// A rect touching no screen returns `None`.
pub fn place_on_screen(r: Rect, screens: &[Rect]) -> Option<(usize, Rect)> {
    let (i, s) = screens
        .iter()
        .enumerate()
        .map(|(i, s)| (i, r.intersection_area(s), s))
        .filter(|(_, a, _)| *a > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _, s)| (i, s))?;
    Some((i, Rect::new(r.x - s.x, r.y - s.y, r.w, r.h)))
}

/// Merge rects that sit on the same text line (similar y and height) and
/// touch or nearly touch horizontally. Used after splitting a wrapped span
/// into words so each line gets one underline instead of one per word.
pub fn merge_line_rects(mut rects: Vec<Rect>, gap: f64) -> Vec<Rect> {
    rects.retain(|r| !r.is_empty());
    rects.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut out: Vec<Rect> = Vec::with_capacity(rects.len());
    for r in rects {
        if let Some(last) = out.last_mut() {
            let same_line = (last.y - r.y).abs() <= last.h.min(r.h) * 0.5;
            if same_line && r.x <= last.max_x() + gap && r.x >= last.x {
                *last = last.union(&r);
                continue;
            }
        }
        out.push(r);
    }
    out
}

/// Width of a paragraph's margin bar and its distance from the text.
pub const BAR_WIDTH: f64 = 3.0;
pub const BAR_GAP: f64 = 5.0;

/// Margin bars for one paragraph from its line rects, each with the clip of
/// its scroll container (as `TextSource::rects_for` returns them): one bar
/// per clip, as tall as the lines found there, just left of the text. A bar
/// that would fall outside its clip sits on the clip's left edge instead.
pub fn margin_bars(lines: &[(Rect, Rect)]) -> Vec<(Rect, Rect)> {
    let mut out: Vec<(Rect, Rect)> = Vec::new();
    for (line, clip) in lines {
        if line.is_empty() {
            continue;
        }
        match out.iter_mut().find(|(_, c)| c == clip) {
            Some((u, _)) => *u = u.union(line),
            None => out.push((*line, *clip)),
        }
    }
    for (u, clip) in &mut out {
        let x = (u.x - BAR_GAP - BAR_WIDTH).max(clip.x);
        *u = Rect::new(x, u.y, BAR_WIDTH, u.h);
    }
    out
}

/// A wavy line along `r` (its width; `r.h` is the stroke thickness), as
/// small squares stepping up and down a triangle wave, so the same rect
/// fills draw it on every platform. `amp` is the wave's height and `period`
/// its length.
pub fn wave(r: Rect, amp: f64, period: f64) -> Vec<Rect> {
    let mut out = Vec::new();
    if r.is_empty() || period <= 0.0 {
        return out;
    }
    let t = r.h.max(1.0);
    let step = (t / 2.0).max(0.5);
    let mut x = r.x;
    while x < r.max_x() {
        let w = step.min(r.max_x() - x);
        let ph = ((x - r.x) / period).fract();
        // 0 -> 1 -> 0 over one period.
        let tri = if ph < 0.5 { ph * 2.0 } else { 2.0 - ph * 2.0 };
        out.push(Rect::new(x, r.y + tri * amp, w, t));
        x += step;
    }
    out
}

/// A line drawn as dots: `r` (a horizontal line when wider than tall, else
/// a vertical bar) cut into squares of its thickness with a gap of the same
/// size, so a dotted line never reads as a spellcheck squiggle.
pub fn dots(r: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    if r.is_empty() {
        return out;
    }
    if r.w >= r.h {
        let d = r.h.max(1.0);
        let mut x = r.x;
        while x + d <= r.max_x() + 0.01 {
            out.push(Rect::new(x, r.y, d, r.h));
            x += 2.0 * d;
        }
    } else {
        let d = r.w.max(1.0);
        let mut y = r.y;
        while y + d <= r.max_y() + 0.01 {
            out.push(Rect::new(r.x, y, r.w, d));
            y += 2.0 * d;
        }
    }
    out
}

/// Pieces of a text-line rect not hidden by any of `covers` (windows or
/// UI on top of it). Only the underline's band, the bottom few points of
/// the line, matters, so a cover that misses that band leaves it whole.
pub fn uncovered(r: Rect, covers: &[Rect]) -> Vec<Rect> {
    let band = Rect::new(r.x, r.max_y() - 4.0, r.w, 4.0);
    let mut pieces = vec![(r.x, r.max_x())];
    for c in covers.iter().filter(|c| c.intersects(&band)) {
        let mut next = Vec::new();
        for (a, b) in pieces {
            if c.max_x() <= a || c.x >= b {
                next.push((a, b));
                continue;
            }
            if c.x > a {
                next.push((a, c.x));
            }
            if c.max_x() < b {
                next.push((c.max_x(), b));
            }
        }
        pieces = next;
    }
    pieces
        .into_iter()
        .filter(|(a, b)| b - a >= 2.0)
        .map(|(a, b)| Rect::new(a, r.y, b - a, r.h))
        .collect()
}

/// Parts of `r` outside every rect in `cuts`, as non-overlapping rects.
pub fn subtract(r: Rect, cuts: &[Rect]) -> Vec<Rect> {
    let mut pieces = vec![r];
    for c in cuts {
        let mut next = Vec::new();
        for p in pieces {
            if !p.intersects(c) {
                next.push(p);
                continue;
            }
            // Above and below the cut, full width; then left and right of it
            // within the cut's band.
            let (top, bottom) = (c.y.max(p.y), c.max_y().min(p.max_y()));
            if top > p.y {
                next.push(Rect::new(p.x, p.y, p.w, top - p.y));
            }
            if bottom < p.max_y() {
                next.push(Rect::new(p.x, bottom, p.w, p.max_y() - bottom));
            }
            if c.x > p.x {
                next.push(Rect::new(p.x, top, c.x - p.x, bottom - top));
            }
            if c.max_x() < p.max_x() {
                next.push(Rect::new(c.max_x(), top, p.max_x() - c.max_x(), bottom - top));
            }
        }
        pieces = next;
    }
    pieces
}

/// Whether the text read from one screenshot line (`prev`, box `prev_box`)
/// ends in a hard line break rather than a soft wrap, given the next line's
/// text and the right edge of the paragraph. A soft-wrapped line runs nearly
/// to the edge; a line that stops well short of it and ends a sentence or
/// label ("Timeline:"), or stops very short, was broken by hand. So was one
/// that ends a sentence when the next line opens with a label or a bullet.
/// OCR text keeps hard breaks as newlines so line-anchored rules still see
/// each line's start.
pub fn hard_break(prev_box: Rect, prev: &str, next: &str, para_right: f64) -> bool {
    let h = prev_box.h;
    let short = para_right - prev_box.max_x();
    let ends = prev.trim_end().ends_with(['.', '!', '?', ':', ';', ',']);
    (short > 2.0 * h && (ends || short > 6.0 * h))
        || (prev.trim_end().ends_with(['.', '!', '?', ':']) && opens_item(next))
}

/// Whether a text run that starts on a new line got there by wrapping: the
/// line before it (ending at `prev_end_x`) ran too close to the paragraph's
/// right edge for the run's first word (and a space) to fit. A hard break
/// leaves room. Window width decides wraps, so text that only wrapped
/// must not get a line break, or the same paragraph would read differently
/// at another width (or on another computer).
pub fn wrapped_onto(prev_end_x: f64, para_right: f64, next: &str, line_h: f64) -> bool {
    let word = next
        .split_whitespace()
        .next()
        .map_or(0, |w| w.chars().count());
    // A generous width per character (wide letters, bold); a space.
    let need = word as f64 * 0.6 * line_h + 0.8 * line_h;
    para_right - prev_end_x < need
}

/// "Cost: ...", "Next steps: ...", "• ...", "- ...", "2. ...".
fn opens_item(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with(['•', '◦', '▪', '–', '—', '-', '*']) {
        return true;
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits < 3 && t[digits..].starts_with(['.', ')']) {
        return true;
    }
    let Some(colon) = t.find(':') else {
        return false;
    };
    let label = &t[..colon];
    colon <= 30
        && t.chars().next().is_some_and(char::is_uppercase)
        && label.split_whitespace().count() <= 3
        && !label.contains(['.', '!', '?', ','])
        && t[colon + 1..].starts_with(char::is_whitespace)
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_run_that_only_wrapped_isnt_a_line_break() {
        // 20 px lines, paragraph right edge at 600.
        // The line before ended 30 px short: "configuration" can't fit.
        assert!(wrapped_onto(570.0, 600.0, "configuration of it", 20.0));
        // Ended 300 px short: a hard break.
        assert!(!wrapped_onto(300.0, 600.0, "configuration of it", 20.0));
        // A short word that would have fit in 60 px.
        assert!(!wrapped_onto(540.0, 600.0, "a b", 20.0));
    }

    #[test]
    fn wave_spans_the_line_and_stays_within_its_height() {
        let r = Rect::new(10.0, 20.0, 30.0, 1.5);
        let w = wave(r, 2.0, 6.0);
        assert!(!w.is_empty());
        assert!((w[0].x - 10.0).abs() < 1e-9);
        assert!((w.last().unwrap().max_x() - 40.0).abs() < 1e-9);
        assert!(w.iter().all(|s| s.y >= 20.0 - 1e-9 && s.max_y() <= 20.0 + 2.0 + 1.5 + 1e-9));
        // It goes up and down, not flat.
        assert!(w.iter().any(|s| s.y > 21.5) && w.iter().any(|s| s.y < 20.5));
    }

    use super::*;

    const PRIMARY: Rect = Rect::new(0.0, 0.0, 1440.0, 900.0);

    #[test]
    fn flips_on_primary() {
        // 20pt-tall line 100pt below the top of a 900pt screen.
        let c = ax_to_cocoa(Rect::new(50.0, 100.0, 80.0, 20.0), 900.0);
        assert_eq!(c, Rect::new(50.0, 780.0, 80.0, 20.0));
        assert_eq!(place_on_screen(c, &[PRIMARY]), Some((0, c)));
    }

    #[test]
    fn secondary_to_the_left_has_negative_x() {
        let left = Rect::new(-1920.0, 0.0, 1920.0, 1080.0);
        let c = ax_to_cocoa(Rect::new(-1000.0, 10.0, 100.0, 20.0), 900.0);
        assert_eq!(c.y, 870.0);
        let (i, local) = place_on_screen(c, &[PRIMARY, left]).unwrap();
        assert_eq!(i, 1);
        assert_eq!(local, Rect::new(920.0, 870.0, 100.0, 20.0));
    }

    #[test]
    fn secondary_above_primary() {
        // A display stacked on top: AppKit y starts at the primary's top.
        let above = Rect::new(0.0, 900.0, 2560.0, 1440.0);
        // AX y is negative above the primary display.
        let c = ax_to_cocoa(Rect::new(100.0, -400.0, 60.0, 20.0), 900.0);
        assert_eq!(c.y, 1280.0);
        let (i, local) = place_on_screen(c, &[PRIMARY, above]).unwrap();
        assert_eq!(i, 1);
        assert_eq!(local, Rect::new(100.0, 380.0, 60.0, 20.0));
    }

    #[test]
    fn secondary_below_primary() {
        let below = Rect::new(200.0, -1080.0, 1920.0, 1080.0);
        let c = ax_to_cocoa(Rect::new(300.0, 1000.0, 60.0, 20.0), 900.0);
        assert_eq!(c.y, -120.0);
        let (i, local) = place_on_screen(c, &[PRIMARY, below]).unwrap();
        assert_eq!(i, 1);
        assert_eq!(local, Rect::new(100.0, 960.0, 60.0, 20.0));
    }

    #[test]
    fn straddling_rect_goes_to_the_screen_with_most_of_it() {
        let right = Rect::new(1440.0, 0.0, 1920.0, 1080.0);
        let c = Rect::new(1430.0, 100.0, 100.0, 20.0);
        assert_eq!(place_on_screen(c, &[PRIMARY, right]).unwrap().0, 1);
        assert_eq!(
            place_on_screen(Rect::new(-500.0, -500.0, 10.0, 10.0), &[PRIMARY]),
            None
        );
    }

    #[test]
    fn subtract_leaves_the_parts_outside_the_cuts() {
        let r = Rect::new(0.0, 0.0, 100.0, 100.0);
        let area = |v: &[Rect]| v.iter().map(|p| p.w * p.h).sum::<f64>();
        // A cut in the middle leaves a frame of four pieces.
        let left = subtract(r, &[Rect::new(25.0, 25.0, 50.0, 50.0)]);
        assert!((area(&left) - 7500.0).abs() < 1e-6);
        // Overlapping cuts don't remove anything twice.
        let left = subtract(
            r,
            &[Rect::new(0.0, 0.0, 60.0, 100.0), Rect::new(40.0, 0.0, 60.0, 50.0)],
        );
        assert!((area(&left) - 2000.0).abs() < 1e-6);
        // A cut elsewhere leaves it whole; a covering cut leaves nothing.
        assert_eq!(subtract(r, &[Rect::new(200.0, 0.0, 10.0, 10.0)]).len(), 1);
        assert!(subtract(r, &[Rect::new(-1.0, -1.0, 102.0, 102.0)]).is_empty());
        for p in &subtract(r, &[Rect::new(25.0, 25.0, 50.0, 50.0)]) {
            assert!(!p.intersects(&Rect::new(25.0, 25.0, 50.0, 50.0)));
        }
    }

    #[test]
    fn covered_parts_of_a_line_are_cut_out() {
        let line = Rect::new(100.0, 200.0, 300.0, 20.0);
        // A popover over the middle of the line.
        let pop = Rect::new(200.0, 150.0, 100.0, 100.0);
        assert_eq!(
            uncovered(line, &[pop]),
            vec![
                Rect::new(100.0, 200.0, 100.0, 20.0),
                Rect::new(300.0, 200.0, 100.0, 20.0)
            ]
        );
        // Something above the line that doesn't reach its underline.
        let header = Rect::new(0.0, 150.0, 1000.0, 55.0);
        assert_eq!(uncovered(line, &[header]), vec![line]);
        // Fully covered.
        assert!(uncovered(line, &[Rect::new(0.0, 0.0, 1000.0, 1000.0)]).is_empty());
    }

    #[test]
    fn merges_words_on_one_line_only() {
        let words = vec![
            Rect::new(10.0, 100.0, 40.0, 16.0),
            Rect::new(54.0, 100.0, 30.0, 16.0),
            Rect::new(0.0, 118.0, 50.0, 16.0),
            Rect::new(0.0, 0.0, 0.0, 16.0),
        ];
        let m = merge_line_rects(words, 8.0);
        assert_eq!(
            m,
            vec![
                Rect::new(10.0, 100.0, 74.0, 16.0),
                Rect::new(0.0, 118.0, 50.0, 16.0)
            ]
        );
    }

    #[test]
    fn margin_bar_spans_the_paragraph_left_of_its_text() {
        let clip = Rect::new(0.0, 0.0, 800.0, 600.0);
        let lines = [
            (Rect::new(100.0, 50.0, 400.0, 18.0), clip),
            (Rect::new(100.0, 68.0, 380.0, 18.0), clip),
            (Rect::new(100.0, 86.0, 120.0, 18.0), clip),
        ];
        let bars = margin_bars(&lines);
        assert_eq!(bars, [(Rect::new(92.0, 50.0, BAR_WIDTH, 54.0), clip)]);
    }

    #[test]
    fn margin_bar_stays_inside_its_clip_and_splits_by_clip() {
        let a = Rect::new(10.0, 0.0, 300.0, 300.0);
        let b = Rect::new(400.0, 0.0, 300.0, 300.0);
        let lines = [
            (Rect::new(12.0, 20.0, 200.0, 16.0), a),
            (Rect::new(420.0, 20.0, 200.0, 16.0), b),
            (Rect::new(0.0, 0.0, 0.0, 0.0), b),
        ];
        let bars = margin_bars(&lines);
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].0.x, 10.0);
        assert_eq!(bars[1].0.x, 412.0);
    }

    #[test]
    fn hard_break_keeps_hand_broken_lines_apart() {
        let line = |w: f64| Rect {
            x: 0.0,
            y: 0.0,
            w,
            h: 10.0,
        };
        // Soft wrap: the line runs to the paragraph's right edge.
        assert!(!hard_break(
            line(400.0),
            "the new contract starts on the",
            "first of October",
            405.0
        ));
        // A sentence that stops well short of the edge.
        assert!(hard_break(
            line(250.0),
            "Quick heads-up on the vendor change for Q3.",
            "Timeline: soon",
            405.0
        ));
        // Short of the edge but no sentence end: likely the next word didn't fit.
        assert!(!hard_break(
            line(350.0),
            "which we offset by dropping the",
            "legacy add-on.",
            405.0
        ));
        // Very short line: a hand break whatever it ends with.
        assert!(hard_break(
            line(100.0),
            "Notes from today",
            "and more",
            405.0
        ));
        // A full-width line that ends a sentence before a "Label:" line.
        assert!(hard_break(
            line(404.0),
            "a week later than planned.",
            "Cost: roughly 12% more",
            405.0
        ));
        assert!(hard_break(
            line(404.0),
            "and that was the plan.",
            "- second point",
            405.0
        ));
        // ...but not before an ordinary sentence: that's prose wrapping.
        assert!(!hard_break(
            line(404.0),
            "and that was the plan.",
            "Then we moved on: fast.",
            405.0
        ));
    }
}
