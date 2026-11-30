//! "Check my drafts": score the text box the user is typing in as one
//! draft and list the lines that read as AI, each with a short hint.
//!
//! Shared by the app (native text boxes) and the Chrome host (boxes in web
//! pages), so a draft gets the same verdict everywhere. Tells never edits
//! the draft: this only reads it. Nothing here logs or keeps the text; the
//! caller drops it with the result.

use std::collections::HashMap;
use std::ops::Range;

use slop_engine::{passage, Engine, Options, Sensitivity, Severity};
use slop_model::SlideModel;

/// Shorter drafts get no chip: too little to judge, and a chip on every
/// search box would be noise.
pub const MIN_WORDS: usize = 8;
/// The model judges a draft (or one of its paragraphs) from this many words.
const MODEL_MIN_WORDS: usize = 15;
/// Longest draft checked, in bytes (a long document is still checked, up
/// to here).
pub const MAX_BYTES: usize = 40_000;
/// Lines listed in the card, at most.
const MAX_LINES: usize = 6;
/// Sentences tried when finding the model's key lines (about 10 ms each).
const EXPLAIN_UNITS: usize = 10;
/// Characters of a line quoted in the card.
const QUOTE_CHARS: usize = 60;
/// Model results remembered between checks, by text hash.
const CACHE: usize = 512;

/// One line of the draft that reads as AI.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Byte range of the sentence in the draft.
    pub range: Range<usize>,
    /// Its opening words, for the card.
    pub quote: String,
    /// What reads as AI and what to do instead, in plain words.
    pub hint: String,
    pub severity: Severity,
}

/// The verdict on one draft.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub words: usize,
    /// Strongest line, or `None` when the draft reads clean.
    pub level: Option<Severity>,
    /// The lines that read as AI, in text order.
    pub lines: Vec<Line>,
    /// The model read the draft as a whole as AI-written: "about 1 in 400
    /// human messages score this high".
    pub whole: Option<String>,
    /// The model's score for the whole draft, when it was scored (for
    /// the log; never the text).
    pub p: Option<f32>,
}

impl Draft {
    /// The chip's text.
    pub fn label(&self) -> String {
        match self.lines.len() {
            0 if self.whole.is_some() => "Reads as AI".into(),
            0 => "Reads as yours".into(),
            1 => "1 line reads as AI".into(),
            n => format!("{n} lines read as AI"),
        }
    }
}

/// Model margins of texts seen before. Typing changes the draft a little
/// each time, so the unchanged paragraphs come from here.
#[derive(Default)]
pub struct Cache {
    margins: HashMap<u64, f32>,
    explained: HashMap<u64, Vec<(Range<usize>, f32)>>,
}

impl Cache {
    pub fn clear(&mut self) {
        self.margins.clear();
        self.explained.clear();
    }

    fn margin(&mut self, m: &SlideModel, t: &str) -> Option<f32> {
        let k = hash(t);
        if let Some(&v) = self.margins.get(&k) {
            return Some(v);
        }
        let v = m.margin(t).ok()?;
        if self.margins.len() >= CACHE {
            self.margins.clear();
        }
        self.margins.insert(k, v);
        Some(v)
    }

    /// Sentences of `t` that drive the model's score, strongest first.
    fn key_lines(&mut self, m: &SlideModel, t: &str) -> Vec<(Range<usize>, f32)> {
        let k = hash(t);
        if let Some(v) = self.explained.get(&k) {
            return v.clone();
        }
        // One part split into sentences: a paragraph on its own line is a
        // single line to `explain`, which then splits it into sentences.
        let one_line = t.replace('\n', " ");
        let v: Vec<(Range<usize>, f32)> = m
            .explain(&[one_line.as_str()], EXPLAIN_UNITS)
            .map(|e| e.units.into_iter().map(|u| (u.range, u.drop)).collect())
            .unwrap_or_default();
        if self.explained.len() >= CACHE {
            self.explained.clear();
        }
        self.explained.insert(k, v.clone());
        v
    }
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn threshold(m: &SlideModel, s: Sensitivity) -> f32 {
    match s {
        Sensitivity::Low => m.thresholds.low,
        Sensitivity::Normal => m.thresholds.normal,
        Sensitivity::High => m.thresholds.high,
    }
}

fn grade_severity(g: u8) -> Severity {
    match g {
        0 => Severity::Low,
        1 => Severity::Medium,
        _ => Severity::High,
    }
}

/// Check a draft. `None` when it is too short to judge.
pub fn check(
    engine: &Engine,
    model: Option<&SlideModel>,
    text: &str,
    opts: Options,
    min_words: usize,
    cache: &mut Cache,
) -> Option<Draft> {
    let text = cut(text, MAX_BYTES);
    let words = text.split_whitespace().count();
    // Code, lists of names and other interface text aren't a draft.
    if words < min_words.max(3) || !slop_model::is_prose(text) {
        return None;
    }
    let sentences = sentence_ranges(text);
    let sentence_of = |at: usize| {
        sentences
            .iter()
            .find(|r| r.start <= at && at < r.end.max(r.start + 1))
            .cloned()
            .unwrap_or(at..at)
    };
    // (sentence, severity, hint, priority): rule hits first, then style,
    // then the model, so a sentence with a named phrase gets that hint.
    let mut found: Vec<(Range<usize>, Severity, String, u8)> = Vec::new();

    let a = engine.analyze(text, opts);
    for s in &a.spans {
        found.push((sentence_of(s.range.start), s.severity, s.why.clone(), 0));
    }
    for p in &a.paragraphs {
        if let Some(sig) = p.signals.first() {
            let first = sentence_of(p.range.start);
            found.push((first, Severity::Low, style_hint(&sig.why), 1));
        }
    }

    let mut whole = None;
    let mut p_whole = None;
    // Parts of the draft the model reads like AI writing.
    let mut hot: Vec<Range<usize>> = Vec::new();
    if let Some(m) = model.filter(|_| words >= MODEL_MIN_WORDS) {
        let th = threshold(m, opts.sensitivity);
        let what = if m.kind() == "message" { "messages" } else { "slides" };
        // Judged exactly as underlining judges a text box: cut into the
        // pieces the model was trained on, word-weighted mean log-odds.
        let view: Vec<(&str, bool)> = text
            .split('\n')
            .enumerate()
            .map(|(k, l)| (l, k == 0 || passage::is_bullet(l)))
            .collect();
        let mut mem = passage::Memory::default();
        let id = mem.observe(&view);
        let mut scored: Vec<(String, Range<usize>, f32)> = Vec::new();
        let mut at = 0;
        for c in mem.chunks(id) {
            let Some(mg) = cache.margin(m, &c) else { continue };
            let first = c.lines().next().unwrap_or("");
            let start = text[at..].find(first).map_or(at, |i| at + i);
            let last = c.lines().last().unwrap_or("");
            let end = text[start..]
                .find(last)
                .map_or(text.len(), |i| start + i + last.len());
            at = end;
            scored.push((c, start..end, mg));
        }
        let (mut sum, mut weight) = (0.0f64, 0usize);
        for (c, _, mg) in &scored {
            let w = c.split_whitespace().count();
            sum += *mg as f64 * w as f64;
            weight += w;
        }
        let p = (weight > 0).then(|| sigmoid((sum / weight as f64) as f32));
        p_whole = p;
        let whole_sev = p.filter(|&p| p >= th).map(|p| {
            whole = Some(odds_line(m, p, what));
            grade_severity(m.grade(p))
        });
        if whole_sev.is_some() {
            hot.push(0..text.len());
        }
        let best = scored
            .iter()
            .enumerate()
            .max_by(|a, b| a.1 .2.total_cmp(&b.1 .2))
            .map(|(i, _)| i);
        for (i, (c, range, mg)) in scored.iter().enumerate() {
            let pc = sigmoid(*mg);
            // Pieces that read as AI on their own; when the draft as a whole
            // does and no piece does, the strongest piece.
            let sev = if pc >= th {
                grade_severity(m.grade(pc))
            } else if whole_sev.is_some() && Some(i) == best && !scored.iter().any(|s| sigmoid(s.2) >= th) {
                whole_sev.unwrap_or(Severity::Low)
            } else {
                continue;
            };
            hot.push(range.clone());
            let keys = cache.key_lines(m, c);
            for (r, _) in &keys {
                let Some(sub) = c.get(r.clone()) else { continue };
                if let Some(j) = text[range.start..].find(sub.lines().next().unwrap_or(sub)) {
                    found.push((sentence_of(range.start + j), sev, MODEL_HINT.into(), 2));
                }
            }
            if keys.is_empty() {
                // No sentence stands out: point at the piece's opening.
                let first_words = c.lines().find(|l| l.split_whitespace().count() >= 3);
                if let Some(j) = first_words.and_then(|l| text[range.start..].find(l)) {
                    found.push((sentence_of(range.start + j), sev, PARA_HINT.into(), 2));
                }
            }
        }
    }
    // Inside text the model flags, name the phrases a sharper sensitivity
    // would catch too: they are the easiest things to change.
    if !hot.is_empty() {
        let sharp = engine.analyze(
            text,
            Options {
                sensitivity: Sensitivity::High,
                ..Default::default()
            },
        );
        for sp in sharp.spans {
            if hot.iter().any(|h| h.contains(&sp.range.start))
                && !a.spans.iter().any(|x| x.range == sp.range)
            {
                found.push((sentence_of(sp.range.start), sp.severity, sp.why.clone(), 0));
            }
        }
    }

    // One entry per sentence: the strongest severity, the first hint by
    // priority (a named phrase beats the general model hint).
    found.sort_by_key(|f| (f.0.start, f.3));
    let mut lines: Vec<Line> = Vec::new();
    for (r, sev, hint, _) in found {
        if r.is_empty() {
            continue;
        }
        if let Some(l) = lines.iter_mut().find(|l| l.range == r) {
            l.severity = l.severity.max(sev);
            continue;
        }
        lines.push(Line {
            quote: quote(&text[r.clone()]),
            range: r,
            hint,
            severity: sev,
        });
    }
    // Keep the strongest when there are many, then show them in text order.
    if lines.len() > MAX_LINES {
        lines.sort_by_key(|l| std::cmp::Reverse(l.severity));
        lines.truncate(MAX_LINES);
        lines.sort_by_key(|l| l.range.start);
    }
    let level = lines.iter().map(|l| l.severity).max().or_else(|| {
        // Flagged as a whole with no single line to blame.
        whole.as_ref().map(|_| Severity::Low)
    });
    Some(Draft {
        words,
        level,
        lines,
        whole,
        p: p_whole,
    })
}

const MODEL_HINT: &str =
    "Reads like AI writing on its own. Say it the way you would out loud, with one specific detail.";
const PARA_HINT: &str =
    "This paragraph reads like AI writing as a whole. Cut it down to what the reader needs.";

fn style_hint(why: &str) -> String {
    format!("{} Vary it so it sounds like you.", why.trim_end_matches('.'))
        .replace("..", ".")
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn odds_line(m: &SlideModel, p: f32, what: &str) -> String {
    let s = slop_model::odds_phrase(m.human_percentile(p));
    let mut c = s.chars();
    let s = c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str());
    format!("{s} human {what} we tested score this high.")
}

/// `s` cut to at most `max` bytes on a char boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut e = max;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    &s[..e]
}

/// Opening words of a sentence, cut at a word.
fn quote(s: &str) -> String {
    // No list bullet in front of the words.
    let s = s.trim_start_matches(|c: char| "\u{2022}\u{25e6}\u{25aa}\u{2023}\u{00b7}\u{2043}\u{25cf}\u{25a0}".contains(c) || c.is_whitespace());
    let s = s.trim();
    if s.chars().count() <= QUOTE_CHARS {
        return s.to_string();
    }
    let head: String = s.chars().take(QUOTE_CHARS).collect();
    let head = match head.rfind(' ') {
        Some(i) if i > QUOTE_CHARS / 2 => &head[..i],
        _ => head.as_str(),
    };
    format!("{}…", head.trim_end_matches([',', ';', ':', ' ']))
}

/// Sentence ranges (trimmed): split after ".", "!" or "?" followed by
/// whitespace, and at line breaks.
pub fn sentence_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut start = 0;
    let push = |a: usize, z: usize, out: &mut Vec<Range<usize>>| {
        let t = &text[a..z];
        let lead = t.len() - t.trim_start().len();
        let trail = t.len() - t.trim_end().len();
        if z - trail > a + lead {
            out.push(a + lead..z - trail);
        }
    };
    for i in 0..b.len() {
        let end_mark = matches!(b[i], b'.' | b'!' | b'?')
            && b.get(i + 1).is_some_and(|c| c.is_ascii_whitespace());
        if end_mark {
            push(start, i + 1, &mut out);
            start = i + 1;
        } else if b[i] == b'\n' {
            push(start, i, &mut out);
            start = i + 1;
        }
    }
    push(start, b.len(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_drafts_are_not_judged() {
        let e = Engine::with_default_rules();
        let mut c = Cache::default();
        assert!(check(&e, None, "Lunch at noon?", Options::default(), MIN_WORDS, &mut c).is_none());
    }

    #[test]
    fn a_flagged_phrase_names_its_sentence_and_hint() {
        let e = Engine::with_default_rules();
        let mut c = Cache::default();
        let text = "Hi Dana,\n\nCertainly! Here is a polished version of your email. \
                    I'll send the revised timeline Monday. Call me if the Feb date doesn't work.";
        let d = check(&e, None, text, Options::default(), MIN_WORDS, &mut c).unwrap();
        assert!(!d.lines.is_empty(), "{d:?}");
        let l = &d.lines[0];
        assert!(text[l.range.clone()].starts_with("Certainly"), "{l:?}");
        assert!(!l.hint.is_empty());
        assert!(d.level.is_some());
        assert!(d.label().contains("read"));
    }

    #[test]
    fn a_plain_draft_reads_clean() {
        let e = Engine::with_default_rules();
        let mut c = Cache::default();
        let text = "I'll send the revised timeline Monday. Call me if the Feb date doesn't work for your team.";
        let d = check(&e, None, text, Options::default(), MIN_WORDS, &mut c).unwrap();
        assert!(d.lines.is_empty(), "{d:?}");
        assert_eq!(d.label(), "Reads as yours");
        assert_eq!(d.level, None);
    }

    /// With the installed models: `cargo test -p tells draft -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn with_installed_model() {
        let root = slop_model::registry::root().unwrap();
        let l = slop_model::registry::load(&root);
        let m = l.message.or(l.slide);
        let e = Engine::with_default_rules();
        let mut c = Cache::default();
        for t in [
            "Hi Dana,\n\nThank you for your thoughtful feedback; it's truly invaluable as we navigate this journey together. Moving forward, we'll streamline the intake so your team gets answers within a day.\n\nI'll send the revised timeline Monday. Call me if the Feb date doesn't work.\n\nSam",
            "Hi Dana,\n\nI will send the revised timeline Monday. Call me if the Feb date does not work, and we can move the review to the week after.\n\nSam",
            "ok so the build broke again on the arm runner, I think it's the cache key. can you rerun it with the cache off and tell me if it goes green?",
        ] {
            println!("{:#?}", check(&e, m.as_ref(), t, Options::default(), MIN_WORDS, &mut c));
        }
    }

    #[test]
    fn code_is_not_a_draft() {
        let e = Engine::with_default_rules();
        let mut c = Cache::default();
        let code = "fn main() {\n    let x = foo(bar, baz);\n    println!(\"{x}\");\n    return_value(x).unwrap();\n}";
        assert!(check(&e, None, code, Options::default(), MIN_WORDS, &mut c).is_none());
    }

    #[test]
    fn sentences_split_on_marks_and_lines() {
        let t = "One two. Three four!\nFive six";
        let r: Vec<&str> = sentence_ranges(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(r, ["One two.", "Three four!", "Five six"]);
    }

    #[test]
    fn quotes_cut_at_a_word() {
        let q = quote(&"word ".repeat(30));
        assert!(q.ends_with('…') && q.chars().count() <= QUOTE_CHARS + 1, "{q}");
    }
}
