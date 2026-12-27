//! Whole messages from screenfuls.
//!
//! A long message is read a screenful at a time (Slack is read by
//! screenshot), so what is on screen is only part of it, and which part
//! depends on where it is scrolled. Scoring each slice gives a different
//! answer at every scroll position. Instead, paragraphs that sit together on
//! screen are grouped into one message ([`group`]), and each view of a
//! message is stitched onto what was seen of it before ([`Memory`]), so the
//! model can judge the whole message seen so far and keep that verdict
//! while it scrolls.

use std::collections::HashMap;

use crate::Redacted;

/// Where a paragraph sits on screen (top-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub x: f64,
    pub top: f64,
    pub bottom: f64,
    /// Height of one line of its text.
    pub line_h: f64,
    /// It opens with a chat header (a name and a time, "Dana Lee 3:12 PM"):
    /// a new message starts here, however close it sits.
    pub header: bool,
}

/// Whether a paragraph's first line looks like a chat message header: a
/// short line with a clock time in it.
pub fn is_header(first_line: &str) -> bool {
    let ws: Vec<&str> = first_line.split_whitespace().collect();
    ws.len() <= 8
        && ws.iter().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != ':');
            let (h, m) = w.split_once(':').unwrap_or(("", ""));
            let m = m.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            !h.is_empty()
                && h.len() <= 2
                && m.len() == 2
                && h.bytes().all(|b| b.is_ascii_digit())
                && m.bytes().all(|b| b.is_ascii_digit())
        })
}

/// Whether a line starts a list item ("• ", "- ", "1. ", "2) "). A
/// screenshot read returns a whole list as one paragraph; each item still
/// gets judged as its own piece.
pub fn is_bullet(line: &str) -> bool {
    let t = line.trim_start();
    let mut cs = t.chars();
    match cs.next() {
        Some('•' | '◦' | '▪' | '‣' | '·' | '-' | '–' | '—' | '*') => {
            cs.next().is_some_and(char::is_whitespace)
        }
        Some(c) if c.is_ascii_digit() => {
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            let rest = &t[digits..];
            digits <= 2 && (rest.starts_with(". ") || rest.starts_with(") "))
        }
        _ => false,
    }
}

/// A paragraph joins the message above it when the gap is under this many
/// line heights (Slack: paragraphs of one message about 1, separate
/// messages 1.5 or more with the name line between).
const JOIN_GAP: f64 = 1.4;
/// ...and its left edge is within this many line heights (bullets indent).
const JOIN_INDENT: f64 = 3.0;

/// Group paragraphs, in reading order, into messages: indices into
/// `places`. Paragraphs without a place (read through accessibility, where
/// each element is already whole) stay on their own.
pub fn group(places: &[Option<Place>]) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, p) in places.iter().enumerate() {
        let Some(p) = *p else {
            out.push(vec![i]);
            continue;
        };
        let joins = |g: &Vec<usize>| {
            if p.header {
                return false;
            }
            let Some(q) = g.last().and_then(|&j| places[j]) else {
                return false;
            };
            let h = q.line_h.min(p.line_h).max(1.0);
            let gap = p.top - q.bottom;
            gap > -0.5 * h && gap < JOIN_GAP * h && (p.x - q.x).abs() < JOIN_INDENT * h
        };
        // A sidebar column interleaves in reading order; look a few back.
        match out.iter_mut().rev().take(8).find(|g| joins(g)) {
            Some(g) => g.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

struct Line {
    key: u64,
    /// Long enough to tie two views together.
    anchors: bool,
    text: Redacted,
    /// First line of a paragraph.
    starts: bool,
    /// `starts` was seen away from the top edge of a view. The first line
    /// of a view may only look like a paragraph start because the window
    /// cuts the message there.
    sure: bool,
}

struct Passage {
    lines: Vec<Line>,
    used: u64,
}

/// Messages remembered so far, stitched together from the views of them.
/// Text is held only in [`Redacted`] and wiped when forgotten.
#[derive(Default)]
pub struct Memory {
    passages: HashMap<u64, Passage>,
    next: u64,
    tick: u64,
}

/// Messages remembered at most (least recently seen go first). Every scan
/// also brings interface text (sidebar names, buttons) that can't be tied
/// to an earlier view and starts a new entry each time; with too few kept,
/// those pushed out messages scrolled away a few seconds ago, which then
/// came back judged on just the part on screen.
const MAX_PASSAGES: usize = 256;
/// Lines kept per message at most.
const MAX_LINES: usize = 800;
/// Chunks the model scores: at least this many words (as it was trained)...
const CHUNK_MIN_WORDS: usize = 15;
/// ...and at most about this many.
const CHUNK_MAX_WORDS: usize = 150;
/// Lines shorter than this can't tie two views together ("ok", "Thanks!").
const ANCHOR_WORDS: usize = 3;

fn key(line: &str) -> u64 {
    fingerprint(line)
}

/// A hash of text that two screenshot reads of the same words agree on:
/// letters and digits only, lowercased, so OCR's small differences
/// (a quote mark, a bullet glyph, "Auth0" vs "AuthO" aside) between
/// scroll positions don't make it a different line or chunk.
pub fn fingerprint(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for w in text.split_whitespace() {
        let mut any = false;
        for c in w.chars().filter(|c| c.is_alphanumeric()) {
            for l in c.to_lowercase() {
                l.hash(&mut h);
            }
            any = true;
        }
        if any {
            ' '.hash(&mut h);
        }
    }
    h.finish()
}

fn words(s: &str) -> usize {
    s.split_whitespace().count()
}

impl Memory {
    pub fn clear(&mut self) {
        self.passages.clear();
    }

    /// Add one on-screen view of a message, top to bottom: each line with
    /// whether it starts a paragraph. Returns the remembered message it
    /// belongs to, with this view merged in.
    pub fn observe(&mut self, view: &[(&str, bool)]) -> u64 {
        self.tick += 1;
        let view: Vec<(&str, bool)> = view
            .iter()
            .map(|&(l, s)| (l.trim(), s))
            .filter(|(l, _)| !l.is_empty())
            .collect();
        let keys: Vec<u64> = view.iter().map(|(l, _)| key(l)).collect();
        // The remembered message sharing the most long lines with this view,
        // and where the first shared line sits in each.
        let mut best: Option<(u64, usize, usize, usize)> = None; // id, shared, view i, passage j
        for (&id, p) in &self.passages {
            let mut shared = 0;
            let mut anchor = None;
            for (i, (&k, (l, _))) in keys.iter().zip(&view).enumerate() {
                if words(l) < ANCHOR_WORDS {
                    continue;
                }
                if let Some(j) = p.lines.iter().position(|x| x.key == k) {
                    shared += 1;
                    anchor.get_or_insert((i, j));
                }
            }
            if let Some((i, j)) = anchor {
                if best.map_or(true, |b| shared > b.1) {
                    best = Some((id, shared, i, j));
                }
            }
        }
        // The view's first line sits at the window's edge: whether it
        // starts a paragraph isn't known from this view.
        let line_at = |v: usize, &(l, s): &(&str, bool)| Line {
            key: key(l),
            anchors: words(l) >= ANCHOR_WORDS,
            text: Redacted::new(l.to_string()),
            starts: s,
            sure: v > 0,
        };
        let Some((id, _, i, j)) = best else {
            let id = self.next;
            self.next += 1;
            self.passages.insert(
                id,
                Passage {
                    lines: view.iter().enumerate().map(|(v, l)| line_at(v, l)).collect(),
                    used: self.tick,
                },
            );
            self.evict();
            return id;
        };
        let p = self.passages.get_mut(&id).expect("found above");
        p.used = self.tick;
        // View line v sits at passage line v + j - i.
        let ahead = i.saturating_sub(j);
        if ahead > 0 {
            let front: Vec<Line> = view[..ahead]
                .iter()
                .enumerate()
                .map(|(v, l)| line_at(v, l))
                .collect();
            p.lines.splice(0..0, front);
        }
        let off = j + ahead - i;
        for (v, l) in view.iter().enumerate().skip(ahead) {
            let at = off + v;
            match p.lines.get_mut(at) {
                None => p.lines.push(line_at(v, l)),
                // Paragraph starts come from views where the line isn't at
                // the top edge, so the chunks (and verdicts) don't depend on
                // where the message was cut by scrolling.
                Some(old) if old.key == key(l.0) => {
                    if v > 0 {
                        old.starts = if old.sure { old.starts || l.1 } else { l.1 };
                        old.sure = true;
                    }
                }
                // A line cut at the top or bottom of the window reads
                // shorter: keep the fuller one there. Elsewhere the message
                // changed (an edit): take the new line.
                Some(old) => {
                    let edge = v == 0 || v + 1 == view.len();
                    if !edge || words(l.0) >= words(old.text.expose()) {
                        *old = line_at(v, l);
                    }
                }
            }
        }
        p.lines.truncate(MAX_LINES);
        id
    }

    fn evict(&mut self) {
        while self.passages.len() > MAX_PASSAGES {
            // Entries no later view can join (no line long enough to tie
            // views together) go first, then the least recently seen.
            let Some((&old, _)) = self
                .passages
                .iter()
                .min_by_key(|(_, p)| (p.lines.iter().any(|l| l.anchors), p.used))
            else {
                return;
            };
            self.passages.remove(&old);
        }
    }

    /// Lines remembered for a message.
    pub fn len(&self, id: u64) -> usize {
        self.passages.get(&id).map_or(0, |p| p.lines.len())
    }

    /// The whole message as remembered, paragraphs on their own lines.
    pub fn text(&self, id: u64) -> String {
        let Some(p) = self.passages.get(&id) else {
            return String::new();
        };
        let mut s = String::new();
        for l in &p.lines {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(l.text.expose());
        }
        s
    }

    /// The message cut into pieces the size the model was trained on:
    /// paragraphs, short ones joined to the next, long ones split at lines.
    pub fn chunks(&self, id: u64) -> Vec<String> {
        let Some(p) = self.passages.get(&id) else {
            return Vec::new();
        };
        let lines: Vec<(&str, bool)> = p
            .lines
            .iter()
            .map(|l| (&l.text.expose()[..], l.starts))
            .collect();
        chunk_lines(&lines)
            .into_iter()
            .map(|r| lines[r].iter().map(|l| l.0).collect::<Vec<_>>().join("\n"))
            .collect()
    }
}

/// Which lines make each piece the model judges: paragraphs (a line that
/// starts one), short ones joined to the next, long ones split at lines.
/// `lines` are each line's text and whether it starts a paragraph; the
/// result is ranges of line indices.
fn chunk_lines(lines: &[(&str, bool)]) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    let (mut from, mut n) = (0, 0);
    for (i, &(t, starts)) in lines.iter().enumerate() {
        let full = n >= CHUNK_MIN_WORDS && (starts || n + words(t) > CHUNK_MAX_WORDS);
        if full {
            out.push(from..i);
            (from, n) = (i, 0);
        }
        n += words(t);
    }
    if from < lines.len() {
        match out.last_mut() {
            Some(last) if n < CHUNK_MIN_WORDS => last.end = lines.len(),
            _ => out.push(from..lines.len()),
        }
    }
    out
}

/// A line without a leading clock time ("11:20 AM ", "9:05 "): a message
/// read through accessibility can open with its time.
pub fn strip_clock(l: &str) -> &str {
    let t = l.trim_start();
    let Some((first, rest)) = t.split_once(' ') else {
        return l;
    };
    let (h, m) = first.split_once(':').unwrap_or(("", ""));
    let is_time = !h.is_empty()
        && h.len() <= 2
        && m.len() == 2
        && h.bytes().all(|b| b.is_ascii_digit())
        && m.bytes().all(|b| b.is_ascii_digit());
    if !is_time {
        return l;
    }
    let rest = rest.trim_start();
    for ampm in ["AM ", "PM ", "am ", "pm "] {
        if let Some(r) = rest.strip_prefix(ampm) {
            return r;
        }
    }
    rest
}

/// One piece of a text that the model judges on its own: its lines joined
/// by newlines, and the bytes of the text it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub range: std::ops::Range<usize>,
    pub text: String,
}

/// A text (one message, one paragraph, one page block) cut into the pieces
/// the model judges, as the Tells app cuts a message: a chat header line
/// ("Dana Lee 9:00 AM") and a leading time are not writing; each line
/// starts a paragraph, except in text read from a screenshot (`by_shot`),
/// where a line may only be a wrap and only bullets start one. Every
/// surface judges a text this way, so the same words get the same verdict
/// on the Mac, on Windows, in the browsers and on the iPhone.
pub fn pieces(text: &str, by_shot: bool) -> Vec<Piece> {
    let mut lines: Vec<(&str, bool, std::ops::Range<usize>)> = Vec::new();
    let mut at = 0;
    let skip = text.lines().next().is_some_and(is_header) as usize;
    for (k, raw) in text.split('\n').enumerate() {
        let start = at;
        at += raw.len() + 1;
        if k < skip {
            continue;
        }
        let l = if k == skip { strip_clock(raw) } else { raw };
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        let off = start + (l.as_ptr() as usize - raw.as_ptr() as usize);
        lines.push((l, k == skip || !by_shot || is_bullet(l), off..off + l.len()));
    }
    let plain: Vec<(&str, bool)> = lines.iter().map(|l| (l.0, l.1)).collect();
    chunk_lines(&plain)
        .into_iter()
        .map(|r| Piece {
            range: lines[r.start].2.start..lines[r.end - 1].2.end,
            text: lines[r].iter().map(|l| l.0).collect::<Vec<_>>().join("\n"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(top: f64, lines: f64, x: f64) -> Option<Place> {
        Some(Place {
            x,
            top,
            bottom: top + lines * 20.0,
            line_h: 20.0,
            header: false,
        })
    }

    #[test]
    fn bullets() {
        for b in [
            "• Faster tests",
            "- item",
            "1. first",
            "12) twelfth",
            "  – dash",
        ] {
            assert!(is_bullet(b), "{b}");
        }
        for n in [
            "-5 degrees",
            "2026. A year",
            "Plain text",
            "3.5 GHz",
            "*bold*",
        ] {
            assert!(!is_bullet(n), "{n}");
        }
    }

    #[test]
    fn paragraphs_group_into_messages() {
        let places = [
            place(0.0, 1.0, 10.0),    // 0 sidebar
            place(0.0, 3.0, 300.0),   // 1 message A para 1
            place(80.0, 2.0, 300.0),  // 2 A para 2 (gap 1 line)
            place(125.0, 1.0, 330.0), // 3 A bullet (indented, small gap)
            place(30.0, 1.0, 10.0),   // 4 sidebar
            place(190.0, 2.0, 300.0), // 5 message B (gap 2.25 lines)
            None,                     // 6 read whole
        ];
        assert_eq!(
            group(&places),
            vec![vec![0, 4], vec![1, 2, 3], vec![5], vec![6]]
        );
    }

    #[test]
    fn chat_headers_start_a_new_message() {
        assert!(is_header("Sam Ortiz 3:12 PM"));
        assert!(is_header("Dana  10:04"));
        assert!(is_header("Dana 9:41AM"));
        assert!(!is_header(
            "We meet at 3 tomorrow and then review the deck with the client team"
        ));
        assert!(!is_header("ratio 3:1 is fine"));
        let mut b = place(65.0, 1.0, 300.0);
        if let Some(p) = b.as_mut() {
            p.header = true;
        }
        let places = [place(0.0, 3.0, 300.0), b, place(85.0, 2.0, 300.0)];
        assert_eq!(group(&places), vec![vec![0], vec![1, 2]]);
    }

    fn view<'a>(lines: &[&'a str], starts: &[usize]) -> Vec<(&'a str, bool)> {
        lines
            .iter()
            .enumerate()
            .map(|(i, l)| (*l, starts.contains(&i)))
            .collect()
    }

    const MSG: [&str; 8] = [
        "Here is the plan for the Apple Pay change we discussed.",
        "First we hide the button for guests until they sign in.",
        "- the checkout page keeps the old layout for now",
        "- the cart page shows the new wallet buttons",
        "- the mobile app gets the same change next sprint",
        "Second, we turn on the visibility flag in production.",
        "Let me know if anything here looks wrong to you.",
        "Thanks everyone for the quick turnaround on this one.",
    ];

    #[test]
    fn scrolled_views_stitch_into_one_message() {
        let mut m = Memory::default();
        let a = m.observe(&view(&MSG[..4], &[0, 1]));
        // Scrolled down: the top is gone, the rest shows, the first line cut.
        let cut = "the cart page shows";
        let mut v = view(&MSG[3..], &[2, 4]);
        v.insert(0, (cut, false));
        let b = m.observe(&v);
        assert_eq!(a, b);
        assert_eq!(m.len(a), 8);
        // Scrolled back up past the start: lines above are prepended.
        let c = m.observe(&view(&["Hey all,", MSG[0], MSG[1]], &[0, 1]));
        assert_eq!(c, a);
        assert_eq!(m.len(a), 9);
        assert!(m.text(a).starts_with("Hey all,\nHere is the plan"));
        // A cut-off copy of a line doesn't replace the full one.
        m.observe(&view(&["Here is the plan for", MSG[1], MSG[2]], &[0]));
        assert!(m.text(a).contains(MSG[0]));
        // An edit in the middle of the view replaces the line.
        m.observe(&view(&[MSG[0], "First we hide it.", MSG[2]], &[0]));
        assert!(m.text(a).contains("\nFirst we hide it.\n"));
        // Every view gives the same whole message, so the same chunks.
        let chunks = m.chunks(a);
        assert!(
            chunks.iter().all(|c| words(c) >= CHUNK_MIN_WORDS),
            "{chunks:?}"
        );
        assert_eq!(chunks.join("\n"), m.text(a));
    }

    #[test]
    fn chunks_dont_depend_on_where_the_window_cut_the_message() {
        // Seen whole, then scrolled so a middle line sits at the top edge
        // (where it looks like the start of a paragraph).
        let mut whole = Memory::default();
        let a = whole.observe(&view(&MSG, &[0, 2, 3, 4, 5]));
        let before = whole.chunks(a);
        for top in 1..MSG.len() {
            let b = whole.observe(&view(&MSG[top..], &[0]));
            assert_eq!(a, b);
            assert_eq!(whole.chunks(a), before, "cut at line {top}");
        }
        // Seen first from the middle, then whole: same chunks as above.
        let mut late = Memory::default();
        let c = late.observe(&view(&MSG[4..], &[0, 1]));
        late.observe(&view(&MSG, &[0, 2, 3, 4, 5]));
        assert_eq!(late.chunks(c), before);
    }

    #[test]
    fn pieces_cut_like_remembered_messages() {
        // A text read whole is cut exactly as a message seen whole.
        for by_shot in [false, true] {
            let text = MSG.join("\n");
            let starts: Vec<usize> = (0..MSG.len())
                .filter(|&i| i == 0 || !by_shot || is_bullet(MSG[i]))
                .collect();
            let mut m = Memory::default();
            let id = m.observe(&view(&MSG, &starts));
            let ps = pieces(&text, by_shot);
            let want = m.chunks(id);
            assert_eq!(ps.iter().map(|p| p.text.clone()).collect::<Vec<_>>(), want);
            for p in &ps {
                assert_eq!(
                    text[p.range.clone()].replace("\n", " "),
                    p.text.replace("\n", " ")
                );
            }
        }
    }

    #[test]
    fn pieces_skip_a_chat_header_and_time() {
        let t = "Dana Lee 9:00 AM\n  10:02 AM one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen";
        let ps = pieces(t, false);
        assert_eq!(ps.len(), 1);
        assert!(ps[0].text.starts_with("one two"), "{:?}", ps[0]);
        assert_eq!(&t[ps[0].range.clone()], ps[0].text);
    }

    #[test]
    fn fingerprints_ignore_ocr_punctuation_noise() {
        assert_eq!(
            fingerprint("\u{2022}Who owns each company\u{2019}s connection"),
            fingerprint("Who owns each company's connection")
        );
        assert_ne!(fingerprint("ship it Monday"), fingerprint("ship it Tuesday"));
    }

    #[test]
    fn unrelated_messages_stay_apart_and_short_lines_dont_join() {
        let mut m = Memory::default();
        let a = m.observe(&view(
            &["ok", "We should ship the fix on Monday morning."],
            &[0],
        ));
        let b = m.observe(&view(
            &["ok", "Lunch is at noon in the big room today."],
            &[0],
        ));
        assert_ne!(a, b);
    }

    #[test]
    fn interface_text_doesnt_push_out_messages() {
        let mut m = Memory::default();
        let a = m.observe(&view(&MSG[..4], &[0, 1]));
        // Many scans' worth of short interface lines that start new entries.
        for i in 0..(MAX_PASSAGES * 3) {
            let s = format!("Chat {i}");
            m.observe(&view(&[s.as_str()], &[0]));
        }
        // A few other real messages come and go too.
        for i in 0..(MAX_PASSAGES / 2) {
            let s = format!("Another message number {i} about the plan");
            m.observe(&view(&[s.as_str()], &[0]));
        }
        // Scrolled back to the first message: still remembered whole.
        let b = m.observe(&view(&MSG[3..5], &[]));
        assert_eq!(a, b);
        assert_eq!(m.len(a), 5);
    }

    #[test]
    fn long_paragraphs_split_near_the_cap() {
        let line = "one two three four five six seven eight nine ten";
        let mut m = Memory::default();
        let lines = vec![line; 40]; // one 400-word paragraph
        let a = m.observe(&view(&lines, &[0]));
        let chunks = m.chunks(a);
        assert!(chunks.len() >= 3, "{}", chunks.len());
        assert!(chunks.iter().all(|c| words(c) <= CHUNK_MAX_WORDS));
    }
}
