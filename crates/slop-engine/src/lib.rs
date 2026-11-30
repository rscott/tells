//! Platform-agnostic AI-slop detector.
//!
//! Give it text, get back [`Span`]s: byte ranges with a category, a severity
//! and a short explanation. The engine never stores or logs the text it is
//! given; callers keep text in memory only and drop it after each scan.

mod classifier;
mod offsets;
pub mod passage;
mod privacy;
mod rules;
mod signals;

pub use classifier::{Classifier, ParagraphScore};
pub use offsets::Utf16Index;
pub use privacy::Redacted;
pub use rules::{BlockConfig, CategoryDef, CompiledRule, RuleDef, RuleError, RuleFile, RuleSet};
pub use signals::{Signal, Stats, Style, StyleConfig, Weights};

use serde::Deserialize;
use std::ops::Range;

/// The rules shipped with the app, used when the user has no rule file.
pub const DEFAULT_RULES: &str = include_str!("../../../rules/default.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    #[default]
    Medium,
    High,
}

impl Severity {
    /// Contribution to a paragraph's score.
    pub fn weight(self) -> u32 {
        match self {
            Severity::Low => 1,
            Severity::Medium => 2,
            Severity::High => 4,
        }
    }
}

/// How eager the detector is. Controls the per-paragraph score a paragraph
/// must reach before its low and medium hits are shown. High-severity hits
/// (chatbot residue and the like) are always shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sensitivity {
    Low,
    #[default]
    Normal,
    High,
}

impl Sensitivity {
    pub fn threshold(self) -> u32 {
        match self {
            Sensitivity::Low => 5,
            Sensitivity::Normal => 3,
            Sensitivity::High => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// Byte range into the scanned text.
    pub range: Range<usize>,
    pub rule_id: String,
    pub category: String,
    pub name: String,
    pub severity: Severity,
    pub why: String,
    /// Shown only when the whole message is flagged; adds no line points.
    pub block_only: bool,
    /// Whole-message points per log(1 + hits).
    pub weight: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub sensitivity: Sensitivity,
    /// The text is on a slide: the deck signal that also sends it to the
    /// slide model (a deck app, or a web deck such as Google Slides).
    /// Rules marked `slides_only` run only then.
    pub slide: bool,
}

/// A paragraph whose overall style reads as machine written.
#[derive(Debug, Clone, PartialEq)]
pub struct ParagraphFlag {
    /// Byte range of the paragraph in the scanned text.
    pub range: Range<usize>,
    pub score: f32,
    /// What fired, strongest first. Evidence ranges index the scanned text.
    pub signals: Vec<Signal>,
}

/// Longest line (in bytes) that still counts as a heading between two
/// paragraphs when looking for a run of same-shaped paragraphs.
const HEADING_BYTES: usize = 120;

impl ParagraphFlag {
    /// Tooltip title for a style-flagged paragraph.
    pub const NAME: &'static str = "Generic AI style";

    /// Tooltip body: the strongest reasons, one per line. Counts only,
    /// never words from the text.
    pub fn why(&self) -> String {
        const MAX: usize = 6;
        let mut lines: Vec<String> = self
            .signals
            .iter()
            .take(MAX)
            .map(|s| format!("• {}", s.why))
            .collect();
        if self.signals.len() > MAX {
            lines.push(format!("• and {} more", self.signals.len() - MAX));
        }
        lines.join("\n")
    }
}

/// Result of [`Engine::analyze`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Analysis {
    /// Tier 1: flagged phrases, non-overlapping, sorted by start.
    pub spans: Vec<Span>,
    /// Tier 2: flagged paragraphs, in text order.
    pub paragraphs: Vec<ParagraphFlag>,
}

/// Rule hit counts and the best paragraph style score of some text, kept
/// without the text so evidence can be added up across texts (the slides of
/// a deck the user pages through).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Evidence {
    pub counts: std::collections::HashMap<String, u32>,
    pub style_best: f32,
    /// Words of text the evidence came from.
    pub words: u32,
}

impl Evidence {
    pub fn merge(&mut self, o: &Evidence) {
        for (k, v) in &o.counts {
            *self.counts.entry(k.clone()).or_default() += v;
        }
        self.style_best = self.style_best.max(o.style_best);
        self.words += o.words;
    }
}

/// A slide with fewer words than this is never flagged on its own: too
/// little to judge.
pub const SLIDE_MIN_WORDS: u32 = 15;

/// Shape features of one text box (a slide's text), as pseudo-rule ids that
/// `[slide]` and `[deck]` weights can use. The first line is taken as the
/// title, the rest as body lines; bullet markers are ignored.
pub fn shape_features(text: &str) -> Vec<&'static str> {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['-', '*', '•', '–', '▪', '◦', '·'])
                .trim()
        })
        .filter(|l| !l.is_empty())
        .collect();
    let mut out = Vec::new();
    let Some((title, body)) = lines.split_first() else {
        return out;
    };
    let words = |l: &str| l.split_whitespace().count() as f64;
    // SH-04: a title split into two parts ("Topic: what we found").
    let halves = |sep: &str| {
        title
            .split_once(sep)
            .is_some_and(|(a, b)| words(a) >= 1.0 && words(b) >= 2.0)
    };
    if [": ", " — ", " – ", " | ", " - "].iter().any(|s| halves(s)) {
        out.push("SH-04");
    }
    if body.len() < 3 {
        return out;
    }
    if body.len() == 3 {
        out.push("SH-01"); // exactly three body lines
    }
    let w: Vec<f64> = body.iter().map(|l| words(l)).collect();
    let mean = w.iter().sum::<f64>() / w.len() as f64;
    let sd = (w.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / w.len() as f64).sqrt();
    if mean >= 4.0 && sd / mean < 0.2 {
        out.push("SH-02"); // body lines of nearly equal length
    }
    let label = |l: &&str| {
        l.split_once(": ").is_some_and(|(a, b)| {
            a.chars().next().is_some_and(char::is_uppercase)
                && a.len() <= 32
                && !a.contains(['.', '!', '?'])
                && !b.trim().is_empty()
        })
    };
    if body.iter().filter(|l| label(l)).count() * 5 >= body.len() * 3 {
        out.push("SH-03"); // most body lines are "Label: value"
    }
    if body.iter().all(|l| l.ends_with('.')) {
        out.push("SH-05"); // every body line is a full sentence
    }
    out
}

/// One paragraph's measurements, before thresholds.
#[derive(Debug, Clone)]
pub struct ParagraphReport {
    pub range: Range<usize>,
    /// All phrase hits, whatever their severity.
    pub hits: Vec<Span>,
    pub phrase_points: u32,
    /// Long enough for style signals to mean anything.
    pub judged: bool,
    pub stats: Option<Stats>,
    pub signals: Vec<Signal>,
    /// Sum of the signals' points.
    pub score: f32,
    /// Whole-message score of the lines around this one (see [`BlockConfig`]).
    pub block_score: f32,
}

pub struct Engine {
    rules: RuleSet,
    classifier: Option<Box<dyn Classifier>>,
}

impl Engine {
    pub fn new(rules: RuleSet) -> Self {
        Self {
            rules,
            classifier: None,
        }
    }

    pub fn with_default_rules() -> Self {
        Self::new(RuleSet::from_toml(DEFAULT_RULES).expect("bundled rules are valid"))
    }

    /// Hook for an optional local model. Not used by the scoring yet.
    pub fn set_classifier(&mut self, c: Box<dyn Classifier>) {
        self.classifier = Some(c);
    }

    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    /// Scan text and return non-overlapping spans sorted by start offset.
    pub fn scan(&self, text: &str, opts: Options) -> Vec<Span> {
        self.analyze(text, opts).spans
    }

    /// Scan text for both tiers: phrase spans, and the paragraphs whose
    /// overall style passes the sensitivity threshold.
    pub fn analyze(&self, text: &str, opts: Options) -> Analysis {
        self.analyze_in(text, opts, false)
    }

    /// Like [`analyze`](Self::analyze), but `flagged_context` says the text
    /// belongs to something already flagged as a whole (a deck whose
    /// [`deck_score`](Self::deck_score) passed): every paragraph then shows
    /// all its phrase hits.
    pub fn analyze_in(&self, text: &str, opts: Options, flagged_context: bool) -> Analysis {
        let phrase_threshold = opts.sensitivity.threshold();
        let style_threshold = self.rules.style.cfg.threshold(opts.sensitivity);
        let block_threshold = self
            .rules
            .block
            .as_ref()
            .map_or(f32::INFINITY, |b| b.threshold(opts.sensitivity));
        let mut out = Analysis::default();
        for mut p in self.reports_in(text, opts.slide) {
            let flagged = p.judged && p.score >= style_threshold;
            let slice = &text[p.range.clone()];
            let model_boost = !p.hits.is_empty()
                && self
                    .classifier
                    .as_ref()
                    .map(|c| c.score(slice))
                    .is_some_and(|s| s.probability_ai >= 0.9);
            // A paragraph flagged for its style, or in a flagged message,
            // shows all its phrase hits.
            let in_block = flagged_context || p.block_score >= block_threshold;
            if !in_block && !flagged {
                p.hits.retain(|s| !s.block_only);
                if p.phrase_points < phrase_threshold && !model_boost {
                    p.hits.retain(|s| s.severity == Severity::High);
                }
            }
            out.spans.extend(p.hits);
            if flagged {
                p.signals.sort_by(|a, b| b.points.total_cmp(&a.points));
                out.paragraphs.push(ParagraphFlag {
                    range: p.range,
                    score: p.score,
                    signals: p.signals,
                });
            }
        }
        out
    }

    /// Every paragraph with its measurements and score, before any
    /// threshold. `analyze` is built on this; the CLI uses it for tuning.
    pub fn reports(&self, text: &str) -> Vec<ParagraphReport> {
        self.reports_in(text, false)
    }

    /// Like [`reports`](Self::reports); `slide` says the text is slide text,
    /// so `slides_only` rules run too.
    pub fn reports_in(&self, text: &str, slide: bool) -> Vec<ParagraphReport> {
        let style = &self.rules.style;
        let cfg = &style.cfg;
        let mut reports: Vec<ParagraphReport> = paragraphs(text)
            .map(|range| {
                let slice = &text[range.clone()];
                let hits = self.paragraph_hits(slice, range.start, slide);
                let phrase_points = hits
                    .iter()
                    .filter(|s| !s.block_only)
                    .map(|s| s.severity.weight())
                    .sum();
                let stats = if cfg.enabled {
                    style.stats(slice)
                } else {
                    None
                };
                let mut signals = if stats.is_some() {
                    style.analyze(slice)
                } else {
                    Vec::new()
                };
                for e in signals.iter_mut().flat_map(|s| s.evidence.iter_mut()) {
                    *e = e.start + range.start..e.end + range.start;
                }
                ParagraphReport {
                    range,
                    hits,
                    phrase_points,
                    judged: stats.is_some(),
                    stats,
                    signals,
                    score: 0.0,
                    block_score: 0.0,
                }
            })
            .collect();

        // Paragraphs of the same size and shape in a row. A short line in
        // between (a heading) doesn't break the row.
        let dims: Vec<Option<(usize, usize)>> = reports
            .iter()
            .map(|r| r.stats.as_ref().map(|s| (s.words, s.sentences)))
            .collect();
        let short: Vec<bool> = reports
            .iter()
            .map(|r| r.range.len() <= HEADING_BYTES)
            .collect();
        let heading = |j: usize| dims[j].is_none() && short[j];
        for i in 0..reports.len() {
            let Some(this) = dims[i] else { continue };
            let prev = match i {
                0 => None,
                1 => dims[0],
                _ => dims[i - 1].or_else(|| heading(i - 1).then(|| dims[i - 2]).flatten()),
            };
            let next = match reports.len() - 1 - i {
                0 => None,
                1 => dims[i + 1],
                _ => dims[i + 1].or_else(|| heading(i + 1).then(|| dims[i + 2]).flatten()),
            };
            if let (Some(a), Some(c)) = (prev, next) {
                let shape = style.shape_signal(a, this, c);
                reports[i].signals.extend(shape);
            }
        }

        for r in &mut reports {
            if !r.judged {
                continue;
            }
            let phrases = (r.phrase_points as f32 * cfg.phrase_weight).min(cfg.phrase_cap);
            if phrases > 0.0 {
                let n = r.hits.len();
                r.signals.push(Signal {
                    id: "phrases",
                    points: phrases,
                    why: if n == 1 {
                        "a flagged phrase".into()
                    } else {
                        format!("{n} flagged phrases")
                    },
                    evidence: Vec::new(),
                });
            }
            r.score = r.signals.iter().map(|s| s.points).sum();
        }

        if let Some(b) = &self.rules.block {
            let n = reports.len();
            let mut scores = vec![0.0f32; n];
            for (i, score) in scores.iter_mut().enumerate() {
                let window = &reports[i.saturating_sub(b.reach)..(i + b.reach + 1).min(n)];
                let mut counts: std::collections::HashMap<&str, (u32, f32)> =
                    std::collections::HashMap::new();
                let mut style_best = 0.0f32;
                for r in window {
                    for h in &r.hits {
                        counts.entry(h.rule_id.as_str()).or_insert((0, h.weight)).0 += 1;
                    }
                    if r.judged {
                        style_best = style_best.max(r.score);
                    }
                }
                *score = counts
                    .values()
                    .map(|&(c, w)| w * (c as f32).ln_1p())
                    .sum::<f32>()
                    + b.style_weight * style_best;
            }
            for (r, s) in reports.iter_mut().zip(scores) {
                r.block_score = s;
            }
        }

        reports
    }

    /// Rule hits and best style score of `text`, for [`deck_score`](Self::deck_score).
    /// The text is taken as slide text (`slides_only` rules count).
    pub fn evidence(&self, text: &str) -> Evidence {
        let mut ev = Evidence {
            words: text.split_whitespace().count() as u32,
            ..Evidence::default()
        };
        for f in shape_features(text) {
            *ev.counts.entry(f.to_string()).or_default() += 1;
        }
        for r in self.reports_in(text, true) {
            for h in &r.hits {
                *ev.counts.entry(h.rule_id.clone()).or_default() += 1;
            }
            if r.judged {
                ev.style_best = ev.style_best.max(r.score);
            }
        }
        ev
    }

    /// Whole-deck score of the evidence from a deck's slides, or `None`
    /// when the rules have no `[deck]` section.
    pub fn deck_score(&self, ev: &Evidence) -> Option<f32> {
        self.rules.deck.as_ref().map(|d| evidence_score(d, ev))
    }

    /// The `[deck]` threshold at a sensitivity, if the rules have one.
    pub fn deck_threshold(&self, s: Sensitivity) -> Option<f32> {
        self.rules.deck.as_ref().map(|d| d.threshold(s))
    }

    /// Score of one slide's evidence on its own, or `None` when the rules
    /// have no `[slide]` section.
    pub fn slide_score(&self, ev: &Evidence) -> Option<f32> {
        let d = self.rules.slide.as_ref()?;
        Some(if ev.words < SLIDE_MIN_WORDS {
            0.0
        } else {
            evidence_score(d, ev)
        })
    }

    /// The `[slide]` threshold at a sensitivity, if the rules have one.
    pub fn slide_threshold(&self, s: Sensitivity) -> Option<f32> {
        self.rules.slide.as_ref().map(|d| d.threshold(s))
    }

    fn paragraph_hits(&self, para: &str, base: usize, slide: bool) -> Vec<Span> {
        let mut hits: Vec<Span> = Vec::new();
        // Each rule's regex has its own literal prefilter, so trying all of
        // them is cheap; a combined RegexSet doubled the engine's memory.
        for rule in self.rules.rules.iter().filter(|r| slide || !r.slides_only) {
            let matches: Vec<Range<usize>> = if rule.has_hit_group {
                rule.regex
                    .captures_iter(para)
                    .filter_map(|c| c.name("hit").or_else(|| c.get(0)))
                    .map(|m| m.range())
                    .collect()
            } else {
                rule.regex.find_iter(para).map(|m| m.range()).collect()
            };
            for m in matches {
                if m.is_empty() {
                    continue;
                }
                if let Some(x) = &rule.exclude {
                    // The hit and up to ~60 bytes after it, on a char boundary.
                    let mut end = (m.end + 60).min(para.len());
                    while !para.is_char_boundary(end) {
                        end -= 1;
                    }
                    if x.is_match(&para[m.start..end]) {
                        continue;
                    }
                }
                hits.push(Span {
                    range: base + m.start..base + m.end,
                    rule_id: rule.id.clone(),
                    category: rule.category.clone(),
                    name: rule.name.clone(),
                    severity: rule.severity,
                    why: rule.why.clone(),
                    block_only: rule.block_only,
                    weight: rule.weight,
                });
            }
        }
        dedupe(hits)
    }
}

/// `weight × ln(1 + hits)` per rule plus the style weight on the best style
/// score, as for `[deck]` and `[slide]`.
fn evidence_score(d: &BlockConfig, ev: &Evidence) -> f32 {
    let rules: f32 = ev
        .counts
        .iter()
        .map(|(id, &n)| d.weights.get(id).copied().unwrap_or(0.0) * (n as f32).ln_1p())
        .sum();
    rules + d.style_weight * ev.style_best
}

/// Sort by start and drop overlaps. A visible span always beats a
/// block-only one, so a block-only rule can never hide an underline.
/// Visible spans then compare by severity; block-only spans by the
/// whole-message points they are worth. Ties go to the longer span.
fn rank(s: &Span) -> (bool, Severity, f32, Severity, usize) {
    let visible = !s.block_only;
    let first = if visible { s.severity } else { Severity::Low };
    (visible, first, s.weight, s.severity, s.range.len())
}

fn dedupe(mut hits: Vec<Span>) -> Vec<Span> {
    hits.sort_by(|a, b| {
        a.range
            .start
            .cmp(&b.range.start)
            .then(b.severity.cmp(&a.severity))
            .then(b.range.end.cmp(&a.range.end))
    });
    let mut out: Vec<Span> = Vec::with_capacity(hits.len());
    for h in hits {
        match out.last_mut() {
            Some(last) if h.range.start < last.range.end => {
                if rank(&h) > rank(last) {
                    *last = h;
                }
            }
            _ => out.push(h),
        }
    }
    out
}

/// Byte ranges of paragraphs: runs of text separated by newlines.
/// Text fields usually hold one paragraph per line, so a single newline splits.
fn paragraphs(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let r = start..start + line.trim_end_matches(['\n', '\r']).len();
        start += line.len();
        (!text[r.clone()].trim().is_empty()).then_some(r)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_split_on_newlines_and_skip_blank() {
        let t = "one\n\ntwo\r\nthree";
        let ps: Vec<&str> = paragraphs(t).map(|r| &t[r]).collect();
        assert_eq!(ps, ["one", "two", "three"]);
    }

    #[test]
    fn dedupe_keeps_more_severe_overlap() {
        let mk = |r: Range<usize>, s| Span {
            range: r,
            rule_id: String::new(),
            category: String::new(),
            name: String::new(),
            severity: s,
            why: String::new(),
            block_only: false,
            weight: 0.0,
        };
        let out = dedupe(vec![
            mk(0..10, Severity::Low),
            mk(5..8, Severity::High),
            mk(12..14, Severity::Low),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].severity, Severity::High);
    }
}
