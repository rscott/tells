//! The hover "why" card: the verdict on a flagged paragraph or message,
//! how rare its score is among human writing, and what tipped it, ranked by
//! each item's share.
//!
//! Shared by the app and the Chrome host (`#[path]`), so a card reads the
//! same over a native app and in a web page.
//!
//! Shares: the model's sentences and the flagged phrases are each left out
//! in turn and the text scored again; what the log-odds lose is that item's
//! weight. Style signals count their points at `STYLE_LOGODDS` each. Without
//! a model verdict, phrases weigh their rule points (low 1, medium 2,
//! high 4) and style signals their points.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use slop_engine::{Sensitivity, Severity};
use slop_model::SlideModel;
use slop_platform::{ItemColor, LineStyle, Verdict, WhyCard};

/// Log-odds a style point stands for, to rank style signals beside the
/// model's sentences. A rough match: the style threshold (about 6 points
/// at Normal) is worth a couple of log-odds.
const STYLE_LOGODDS: f32 = 0.3;
/// Least share, in log-odds, of a flagged phrase on a card with a model
/// verdict, so every underline's rule is listed.
const PHRASE_FLOOR: f32 = 0.15;
/// Items listed, at most.
const MAX_ITEMS: usize = 5;
/// Characters of a quoted phrase or sentence.
const QUOTE_CHARS: usize = 44;
/// Phrases left out and rescored per text, at most (about 10 ms each).
pub const MAX_PHRASE_DROPS: usize = 6;

/// The model's verdict on the text.
pub struct ModelVerdict {
    pub grade: u8,
    /// Share of human text that scores lower.
    pub q: f32,
    /// "paragraph", "message", "slide".
    pub what: &'static str,
    /// Model version name, for the pill.
    pub name: String,
}

#[derive(Default)]
pub struct Inputs {
    pub model: Option<ModelVerdict>,
    /// The model's key sentences: (quote, log-odds lost without it).
    pub sentences: Vec<(String, f32)>,
    /// Flagged phrases: (quote, severity, log-odds lost without it).
    pub phrases: Vec<(String, Severity, Option<f32>)>,
    /// Style signals: (plain reason, points).
    pub styles: Vec<(String, f32)>,
    pub sensitivity: Sensitivity,
    pub note: Option<String>,
    /// The family line (see [`WhyCard::family`]); only kept with a model verdict.
    pub family: Option<String>,
}

pub fn sens_word(s: Sensitivity) -> &'static str {
    match s {
        Sensitivity::Low => "Low",
        Sensitivity::Normal => "Normal",
        Sensitivity::High => "High",
    }
}

/// The model's grade as a mark severity: possibly Low, likely Medium (its
/// line is dotted, then solid: [`LineStyle::of`]).
pub fn severity_of(grade: u8) -> Severity {
    match grade {
        0 => Severity::Low,
        _ => Severity::Medium,
    }
}

/// "About 1 in 150 human paragraphs we tested score this high.", or
/// "Fewer than 1 in 200 ..." at [`slop_model::CLAIM_CAP`].
pub fn odds_text(q: f32, what: &str) -> String {
    capitalize(&format!("{} human {what}s we tested score this high.", slop_model::odds_phrase(q)))
}

/// Bullet glyphs a list line may start with.
const BULLETS: &[char] = &['\u{2022}', '\u{25e6}', '\u{25aa}', '\u{2023}', '\u{00b7}', '\u{2043}', '\u{25cf}', '\u{25a0}'];

/// A short quote: the opening words, cut at a word.
pub fn quote(s: &str) -> String {
    quote_n(s, QUOTE_CHARS)
}

/// A flagged phrase on the card: the rule's name, then a short quote
/// ("Pipe separator: \u{201c}| Prepared\u{201d}"), so the card says which
/// tell matched and not only where.
pub fn phrase_label(name: &str, s: &str) -> String {
    let room = QUOTE_CHARS.saturating_sub(name.chars().count() + 2).max(12);
    format!("{name}: {}", quote_n(s, room))
}

fn quote_n(s: &str, max: usize) -> String {
    // No list bullet in front of the words (slides and OCR keep them).
    let s = s.trim_start_matches(|c: char| BULLETS.contains(&c) || c.is_whitespace());
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return format!("\u{201c}{s}\u{201d}");
    }
    let head: String = s.chars().take(max).collect();
    let head = match head.rfind(' ') {
        Some(i) if i > max / 2 => &head[..i],
        _ => head.as_str(),
    };
    format!(
        "\u{201c}{} \u{2026}\u{201d}",
        head.trim_end_matches([',', ';', ':', ' '])
    )
}

/// Build the card. `None` when neither the model nor a phrase rule flagged
/// the text: style signals alone are only reasons, never a flag.
pub fn build(i: Inputs) -> Option<Arc<WhyCard>> {
    if i.model.is_none() && i.phrases.is_empty() {
        return None;
    }
    let with_model = i.model.is_some();
    let mut items: Vec<(String, f32, ItemColor)> = Vec::new();
    for (q, d) in &i.sentences {
        if *d > 0.0 {
            items.push((q.clone(), *d, ItemColor::Model));
        }
    }
    for (q, sev, d) in &i.phrases {
        let w = match (with_model, d) {
            // A phrase the model barely weighs still gets a row: the
            // underline is there, so the card has to say why.
            (true, Some(d)) => d.max(PHRASE_FLOOR),
            // Not rescored (over the budget): its points, in log-odds.
            (true, None) => sev.weight() as f32 * STYLE_LOGODDS,
            (false, _) => sev.weight() as f32,
        };
        if w > 0.0 && !items.iter().any(|it| &it.0 == q) {
            items.push((q.clone(), w, ItemColor::Level(*sev)));
        }
    }
    for (why, pts) in &i.styles {
        let w = if with_model { pts * STYLE_LOGODDS } else { *pts };
        if w > 0.0 {
            items.push((capitalize(why), w, ItemColor::Style));
        }
    }
    items.sort_by(|a, b| b.1.total_cmp(&a.1));
    // Keep the strongest flagged phrase on the card even when the model's
    // sentences fill the list.
    if items.len() > MAX_ITEMS {
        let is_phrase = |l: &String| i.phrases.iter().any(|p| &p.0 == l);
        if !items[..MAX_ITEMS].iter().any(|it| is_phrase(&it.0)) {
            if let Some(k) = items.iter().position(|it| is_phrase(&it.0)) {
                let p = items.remove(k);
                items[MAX_ITEMS - 1] = p;
            }
        }
    }
    let total: f32 = items.iter().take(MAX_ITEMS).map(|it| it.1).sum();
    let items: Vec<(String, u8, ItemColor)> = items
        .into_iter()
        .take(MAX_ITEMS)
        .map(|(l, w, c)| (l, (100.0 * w / total.max(1e-6)).round().clamp(1.0, 100.0) as u8, c))
        .collect();
    let phrase_top = i.phrases.iter().map(|p| p.1).max();
    let (title, level) = match (&i.model, phrase_top) {
        (Some(m), _) => (
            slop_model::grade_title(m.grade).to_string(),
            severity_of(m.grade),
        ),
        (None, Some(s)) => ("AI-typical phrasing".to_string(), s),
        (None, None) => ("Generic AI style".to_string(), Severity::Low),
    };
    let odds = i.model.as_ref().map(|m| odds_text(m.q, m.what));
    let line = i.model.as_ref().map(|m| LineStyle::of(severity_of(m.grade)));
    let verdict = verdict_of(i.model.as_ref());
    let mut pills = Vec::new();
    if let Some(m) = &i.model {
        pills.push(format!("Model: {}", m.name));
    }
    pills.push(format!("Sensitivity: {}", sens_word(i.sensitivity)));
    Some(Arc::new(WhyCard {
        title,
        level,
        verdict,
        line,
        odds,
        items,
        pills,
        family: i.family.filter(|_| with_model),
        note: i.note,
    }))
}

/// Experimental family naming for the why card: loads the newest family
/// model (`<support folder>/family/<name>/`) the first time it's needed
/// while the setting is on, drops it when the setting goes off, and keeps
/// each text's line by hash (pages and apps rescan often). Only ever asked
/// about text the detection model flagged.
#[derive(Default)]
pub struct FamilyNamer {
    model: Option<slop_model::family::FamilyModel>,
    /// A load was tried (found nothing or failed): don't retry every scan.
    tried: bool,
    lines: HashMap<u64, String>,
}

/// What the setting does, under its switch on every surface.
#[allow(dead_code)] // the apps' settings windows
pub const FAMILY_NOTE: &str = "On a flagged paragraph\u{2019}s card, says whether it sounds most like Claude, ChatGPT \
     or Gemini. It names one only when it\u{2019}s fairly sure (right about 9 times in 10 in tests); otherwise \
     the card says the style doesn\u{2019}t point to one model. Uses a second local model, Tells Family, so it \
     takes more memory while on. The browser extensions follow this too.";

/// The installed family model's name ("Tells Family 1"), if one is
/// installed.
#[allow(dead_code)] // the apps' settings windows
pub fn family_model_name() -> Option<String> {
    let dir = slop_model::registry::root().and_then(|r| slop_model::family::FamilyModel::find(&r))?;
    Some(slop_model::family::display_name(&dir))
}

/// What Settings says under the switch about the family model.
#[allow(dead_code)] // the apps' settings windows
pub fn family_status() -> String {
    match family_model_name() {
        Some(n) => format!("Uses {n}."),
        None => "Tells Family isn\u{2019}t installed on this computer yet, so cards won\u{2019}t show it.".into(),
    }
}

/// Family lines kept, at most.
const FAMILY_CACHE: usize = 2000;

impl FamilyNamer {
    /// The card's family line for `text`, or `None` when the setting is
    /// off or no family model is installed.
    pub fn line(&mut self, on: bool, text: &str) -> Option<String> {
        if !on {
            if self.model.is_some() || self.tried {
                *self = Self::default();
            }
            return None;
        }
        if !self.tried {
            self.tried = true;
            let dir = slop_model::registry::root().and_then(|r| slop_model::family::FamilyModel::find(&r));
            self.model = dir.and_then(|d| slop_model::family::FamilyModel::load(&d).ok());
        }
        let m = self.model.as_ref()?;
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let k = h.finish();
        if let Some(l) = self.lines.get(&k) {
            return Some(l.clone());
        }
        let line = m.guess(text).ok()?.line();
        if self.lines.len() >= FAMILY_CACHE {
            self.lines.clear();
        }
        self.lines.insert(k, line.clone());
        Some(line)
    }

    /// Look for a newly installed family model on the next use.
    #[allow(dead_code)]
    pub fn reload(&mut self) {
        *self = Self::default();
    }
}

/// The robot's verdict for a flagged text: Likely AI from the model's
/// "likely" grade, else Some tells (possibly, or phrases and style alone).
pub fn verdict_of(m: Option<&ModelVerdict>) -> Verdict {
    match m {
        Some(m) if m.grade >= 1 => Verdict::Ai,
        _ => Verdict::Tells,
    }
}

/// What a window or page adds up to, for the menu bar: how many texts
/// were flagged, how many of them the model calls likely, and the worst
/// verdict (for the robot).
#[allow(dead_code)] // Not used by the Chrome host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub flagged: usize,
    pub likely: usize,
    pub verdict: Verdict,
}

#[allow(dead_code)]
impl Tally {
    /// One entry per flagged text (each card once).
    pub fn of<'a>(cards: impl Iterator<Item = &'a WhyCard>) -> Self {
        let mut t = Tally::default();
        for c in cards {
            t.flagged += 1;
            t.likely += usize::from(c.line == Some(LineStyle::Solid));
            t.verdict = t.verdict.max(c.verdict);
        }
        t
    }
}

/// The menu's first line, as the iPhone app words it: "Slack: 2 of 15
/// paragraphs flagged, 1 likely". Counts only: no score. `screenshot`:
/// read by OCR.
#[allow(dead_code)]
pub fn status_line(app: &str, paragraphs: usize, screenshot: bool, t: &Tally) -> String {
    let n = paragraphs.max(t.flagged);
    let p = if n == 1 { "paragraph" } else { "paragraphs" };
    let how = if screenshot { " (read by screenshot)" } else { "" };
    if t.flagged == 0 {
        format!("{app}: Reads human. {n} {p} read, none flagged{how}")
    } else {
        let likely = if t.likely > 0 { format!(", {} likely", t.likely) } else { String::new() };
        format!("{app}: {} of {n} {p} flagged{likely}{how}", t.flagged)
    }
}

fn capitalize(s: &str) -> String {
    let s = s.trim().trim_start_matches('\u{2022}').trim();
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Log-odds lost when each range is left out of `text`, with the model.
/// Remembered by text and range, so a page rescanned on every scroll
/// doesn't score it again.
#[derive(Default)]
pub struct DropCache {
    map: HashMap<u64, f32>,
}

const DROP_CACHE: usize = 4000;

impl DropCache {
    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn drops(&mut self, m: &SlideModel, text: &str, ranges: &[Range<usize>]) -> Vec<Option<f32>> {
        use std::hash::{Hash, Hasher};
        let key = |extra: Option<&Range<usize>>| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut h);
            extra.map(|r| (r.start, r.end)).hash(&mut h);
            h.finish()
        };
        if self.map.len() >= DROP_CACHE {
            self.map.clear();
        }
        let base_k = key(None);
        let base = match self.map.get(&base_k) {
            Some(&b) => Some(b),
            None => m.margin(text).ok().inspect(|&b| {
                self.map.insert(base_k, b);
            }),
        };
        let Some(base) = base else {
            return vec![None; ranges.len()];
        };
        ranges
            .iter()
            .enumerate()
            .map(|(n, r)| {
                let k = key(Some(r));
                if let Some(&d) = self.map.get(&k) {
                    return Some(d);
                }
                if n >= MAX_PHRASE_DROPS || text.get(r.clone()).is_none() {
                    return None;
                }
                let mut rest = String::with_capacity(text.len());
                rest.push_str(&text[..r.start]);
                rest.push_str(&text[r.end..]);
                let d = base - m.margin(&rest).ok()?;
                self.map.insert(k, d);
                Some(d)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odds_are_capped() {
        assert_eq!(odds_text(0.99, "paragraph"), "About 1 in 100 human paragraphs we tested score this high.");
        assert_eq!(odds_text(0.9995, "message"), "Fewer than 1 in 200 human messages we tested score this high.");
    }

    #[test]
    fn shares_rank_and_add_up() {
        let c = build(Inputs {
            model: Some(ModelVerdict { grade: 1, q: 0.996, what: "paragraph", name: "work2".into() }),
            sentences: vec![("\u{201c}By leveraging\u{201d}".into(), 2.0)],
            phrases: vec![("\u{201c}pivotal\u{201d}".into(), Severity::Low, Some(0.5))],
            styles: vec![("even sentence lengths".into(), 1.0)],
            sensitivity: Sensitivity::Normal,
            note: None,
            family: Some("Sounds most like Claude.".into()),
        })
        .unwrap();
        assert_eq!(c.family.as_deref(), Some("Sounds most like Claude."));
        assert_eq!(c.title, "Likely AI");
        assert_eq!(c.line, Some(LineStyle::Solid));
        assert_eq!(c.items[0].2, ItemColor::Model);
        assert_eq!(c.items[0].0, "\u{201c}By leveraging\u{201d}");
        assert_eq!(c.items[2].0, "Even sentence lengths");
        let sum: u32 = c.items.iter().map(|i| i.1 as u32).sum();
        assert!((98..=102).contains(&sum), "{sum}");
        assert_eq!(c.pills, ["Model: work2", "Sensitivity: Normal"]);
        assert_eq!(c.verdict, Verdict::Ai);
    }

    #[test]
    fn phrases_alone() {
        let c = build(Inputs {
            phrases: vec![("\u{201c}Let's dive in!\u{201d}".into(), Severity::High, None)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(c.title, "AI-typical phrasing");
        assert_eq!(c.items[0].1, 100);
        assert!(c.odds.is_none() && c.line.is_none());
        assert_eq!(c.verdict, Verdict::Tells);
        assert!(build(Inputs::default()).is_none());
    }

    #[test]
    fn phrase_the_model_ignores_is_still_listed() {
        let c = build(Inputs {
            model: Some(ModelVerdict { grade: 1, q: 0.9995, what: "slide", name: "m".into() }),
            sentences: (0..6).map(|n| (format!("\u{201c}line {n}\u{201d}"), 3.0 - n as f32 * 0.1)).collect(),
            phrases: vec![(phrase_label("Pipe separator", "| Prepared"), Severity::High, Some(-0.4))],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(c.items.len(), MAX_ITEMS);
        assert!(c.items.iter().any(|it| it.0.starts_with("Pipe separator: ")), "{:?}", c.items);
    }

    #[test]
    fn phrase_labels_name_the_rule() {
        assert_eq!(phrase_label("Pipe separator", "| Prepared"), "Pipe separator: \u{201c}| Prepared\u{201d}");
        let l = phrase_label("Delve and friends", "delve into the many ways our proven framework helps");
        assert!(l.starts_with("Delve and friends: \u{201c}") && l.chars().count() <= QUOTE_CHARS + 4, "{l}");
    }

    #[test]
    fn tally_and_line() {
        let a = build(Inputs {
            phrases: vec![("\u{201c}delve\u{201d}".into(), Severity::Medium, None)],
            ..Default::default()
        })
        .unwrap();
        let b = build(Inputs {
            model: Some(ModelVerdict { grade: 1, q: 0.999, what: "paragraph", name: "work2".into() }),
            ..Default::default()
        })
        .unwrap();
        let t = Tally::of([a.as_ref(), b.as_ref()].into_iter());
        assert_eq!(t, Tally { flagged: 2, likely: 1, verdict: Verdict::Ai });
        assert_eq!(status_line("Slack", 15, false, &t), "Slack: 2 of 15 paragraphs flagged, 1 likely");
        let only_phrases = Tally::of([a.as_ref()].into_iter());
        assert_eq!(status_line("Chrome", 15, false, &only_phrases), "Chrome: 1 of 15 paragraphs flagged");
        assert_eq!(
            status_line("Slack", 1, true, &Tally::default()),
            "Slack: Reads human. 1 paragraph read, none flagged (read by screenshot)"
        );
    }

    #[test]
    fn quotes_drop_bullets() {
        assert_eq!(quote("\u{2022} Check our assumptions"), "\u{201c}Check our assumptions\u{201d}");
        assert_eq!(quote("\u{25e6} Check"), "\u{201c}Check\u{201d}");
    }

    #[test]
    fn quotes_are_short() {
        let q = quote("By leveraging our proven delivery framework, we can ensure a seamless transition");
        assert!(q.ends_with("\u{2026}\u{201d}") && q.chars().count() <= QUOTE_CHARS + 4, "{q}");
    }
}
