//! Tier 2: style signals.
//!
//! Bland generated prose often avoids every tell-tale phrase and still has
//! a recognizable shape: sentences of nearly equal length, lists of three,
//! ", ensuring ..." tails, "Additionally," openers, a closing "Overall,",
//! a register of safe filler words, and nothing concrete in it. Each of
//! these is weak alone. A paragraph is flagged when the weighted sum of the
//! signals that fired (plus a share of its phrase-rule points) passes the
//! sensitivity threshold.
//!
//! Everything here is plain counting over one paragraph: no model, no
//! allocation that outlives the call, no text kept. Weights, thresholds and
//! word lists live in the `[style]` section of the rules file.

use std::ops::Range;

use regex::Regex;
use serde::Deserialize;

use crate::rules::{build, phrase_to_regex};
use crate::Sensitivity;

/// Points per signal at full strength. See `rules/default.toml` for what
/// each one means and how the numbers were chosen.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Weights {
    pub rhythm: f32,
    pub sentence_length: f32,
    pub triads: f32,
    pub em_dashes: f32,
    pub connectors: f32,
    pub closer: f32,
    pub participles: f32,
    pub filler: f32,
    pub abstract_nouns: f32,
    pub long_words: f32,
    pub gerunds: f32,
    pub pairs: f32,
    pub no_specifics: f32,
    pub polish: f32,
    pub shape: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            rhythm: 1.0,
            sentence_length: 1.0,
            triads: 1.0,
            em_dashes: 1.0,
            connectors: 1.0,
            closer: 1.0,
            participles: 1.0,
            filler: 1.0,
            abstract_nouns: 1.0,
            long_words: 1.0,
            gerunds: 1.0,
            pairs: 1.0,
            no_specifics: 1.0,
            polish: 1.0,
            shape: 1.0,
        }
    }
}

/// The `[style]` section of the rules file.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleConfig {
    pub enabled: bool,
    /// Paragraphs shorter than this (in words) are never style-flagged:
    /// there is too little to measure.
    pub min_words: usize,
    /// Score a paragraph must reach to be flagged, per sensitivity.
    pub threshold_low: f32,
    pub threshold_normal: f32,
    pub threshold_high: f32,
    /// Phrase-rule points (low 1, medium 2, high 4) times this are added to
    /// the style score, up to `phrase_cap`.
    pub phrase_weight: f32,
    pub phrase_cap: f32,
    pub weights: Weights,
    /// Generic register: words and phrases that pad without saying anything.
    pub filler: Vec<String>,
    /// Same, as regexes.
    pub filler_patterns: Vec<String>,
    /// Sentence openers that count when followed by a comma.
    pub connectors: Vec<String>,
    /// Openers of a summing-up sentence.
    pub closers: Vec<String>,
    /// Verbs that count in a ", verb-ing ..." tail.
    pub participles: Vec<String>,
    /// Everyday words people use when they just talk ("a lot", "maybe").
    /// A paragraph with none of them, and no contractions or asides, is
    /// polished in the way generated text is.
    pub informal: Vec<String>,
}

impl Default for StyleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_words: 40,
            threshold_low: 6.7,
            threshold_normal: 5.9,
            threshold_high: 5.2,
            phrase_weight: 0.15,
            phrase_cap: 0.9,
            weights: Weights::default(),
            filler: Vec::new(),
            filler_patterns: Vec::new(),
            connectors: Vec::new(),
            closers: Vec::new(),
            participles: Vec::new(),
            informal: Vec::new(),
        }
    }
}

impl StyleConfig {
    pub fn threshold(&self, s: Sensitivity) -> f32 {
        match s {
            Sensitivity::Low => self.threshold_low,
            Sensitivity::Normal => self.threshold_normal,
            Sensitivity::High => self.threshold_high,
        }
    }
}

/// One signal that fired in a paragraph.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    /// Stable id (`rhythm`, `triads`, ...), same as its weight's name.
    pub id: &'static str,
    /// Points it added to the paragraph's score.
    pub points: f32,
    /// Short plain-language reason for the tooltip. Holds counts only,
    /// never words from the text.
    pub why: String,
    /// Byte ranges, relative to the paragraph, that show the signal.
    pub evidence: Vec<Range<usize>>,
}

/// Raw measurements of one paragraph. Counts only; no text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub words: usize,
    pub sentences: usize,
    pub sent_mean: f32,
    /// Coefficient of variation of sentence lengths (0 = all equal).
    pub sent_cv: f32,
    pub sent_min: usize,
    pub sent_max: usize,
    pub triads: usize,
    pub em_dashes: usize,
    pub connector_starts: usize,
    pub closer: bool,
    pub participle_tails: usize,
    pub filler_hits: usize,
    pub abstract_nouns: usize,
    pub pairs: usize,
    /// Words holding a digit.
    pub numbers: usize,
    /// Capitalized words that don't start a sentence.
    pub proper: usize,
    pub quotes: usize,
    pub contractions: usize,
    pub first_person: usize,
    pub questions: usize,
    pub exclaims: usize,
    pub parens: usize,
    pub semicolons: usize,
    pub colons: usize,
    pub ellipses: usize,
    pub casual_dashes: usize,
    pub informal_words: usize,
    /// Words of nine letters or more.
    pub long_words: usize,
    /// "-ing" forms.
    pub ing_words: usize,
    pub ands: usize,
}

impl Stats {
    /// Name/value pairs, for the calibration dump of `slop stats`.
    pub fn fields(&self) -> Vec<(&'static str, f32)> {
        vec![
            ("words", self.words as f32),
            ("sentences", self.sentences as f32),
            ("sent_mean", self.sent_mean),
            ("sent_cv", self.sent_cv),
            ("sent_min", self.sent_min as f32),
            ("sent_max", self.sent_max as f32),
            ("triads", self.triads as f32),
            ("em_dashes", self.em_dashes as f32),
            ("connector_starts", self.connector_starts as f32),
            ("closer", self.closer as u8 as f32),
            ("participle_tails", self.participle_tails as f32),
            ("filler_hits", self.filler_hits as f32),
            ("abstract_nouns", self.abstract_nouns as f32),
            ("pairs", self.pairs as f32),
            ("numbers", self.numbers as f32),
            ("proper", self.proper as f32),
            ("quotes", self.quotes as f32),
            ("contractions", self.contractions as f32),
            ("first_person", self.first_person as f32),
            ("questions", self.questions as f32),
            ("exclaims", self.exclaims as f32),
            ("parens", self.parens as f32),
            ("semicolons", self.semicolons as f32),
            ("colons", self.colons as f32),
            ("ellipses", self.ellipses as f32),
            ("casual_dashes", self.casual_dashes as f32),
            ("informal_words", self.informal_words as f32),
            ("long_words", self.long_words as f32),
            ("ing_words", self.ing_words as f32),
            ("ands", self.ands as f32),
        ]
    }
}

/// Evidence ranges found while measuring, relative to the paragraph.
#[derive(Debug, Default)]
struct Evidence {
    triads: Vec<Range<usize>>,
    em_dashes: Vec<Range<usize>>,
    connectors: Vec<Range<usize>>,
    closer: Vec<Range<usize>>,
    participles: Vec<Range<usize>>,
    filler: Vec<Range<usize>>,
}

/// Compiled style detector, built once per rule set.
#[derive(Debug)]
pub struct Style {
    pub cfg: StyleConfig,
    triad_oxford: Regex,
    triad_plain: Regex,
    filler: Option<Regex>,
    connectors: Option<Regex>,
    closers: Option<Regex>,
    participles: Option<Regex>,
    informal: Option<Regex>,
}

fn alternation(phrases: &[String], patterns: &[String]) -> Option<String> {
    let mut alts: Vec<String> = phrases.iter().map(|p| phrase_to_regex(p)).collect();
    alts.extend(patterns.iter().map(|p| format!("(?:{p})")));
    (!alts.is_empty()).then(|| alts.join("|"))
}

impl Style {
    pub fn new(cfg: StyleConfig) -> Result<Self, regex::Error> {
        const W: &str = r"[\p{L}\p{N}'’-]+";
        let filler = alternation(&cfg.filler, &cfg.filler_patterns)
            .map(|s| build(&s))
            .transpose()?;
        let connectors = alternation(&cfg.connectors, &[])
            .map(|s| build(&format!(r"^(?:{s})\s*,")))
            .transpose()?;
        let closers = alternation(&cfg.closers, &[])
            .map(|s| build(&format!(r"^(?:{s})")))
            .transpose()?;
        let participles = alternation(&cfg.participles, &[])
            .map(|s| build(&format!(r",\s+(?P<hit>(?:(?:thus|thereby|further|ultimately|while|in\s+turn)\s+)?(?:{s}))")))
            .transpose()?;
        Ok(Self {
            // "saves time, cuts costs, and improves morale"
            triad_oxford: build(&format!(
                r"(?:{W}\s+){{0,3}}{W},\s+(?:{W}\s+){{0,3}}{W},\s+(?:and|or)\s+{W}"
            ))?,
            // "fast, simple and powerful": single words only without the
            // serial comma, or every "X, the cats and dogs" would count.
            triad_plain: build(&format!(r"{W},\s+{W}\s+(?:and|or)\s+{W}"))?,
            filler,
            connectors,
            closers,
            participles,
            informal: alternation(&cfg.informal, &[])
                .map(|s| build(&s))
                .transpose()?,
            cfg,
        })
    }

    /// Measure a paragraph. `None` when it is too short to judge.
    pub fn stats(&self, para: &str) -> Option<Stats> {
        self.measure(para).map(|(s, _)| s)
    }

    fn measure(&self, para: &str) -> Option<(Stats, Evidence)> {
        let words = words(para);
        if words.len() < self.cfg.min_words {
            return None;
        }
        let sents = sentences(para);
        let mut st = Stats {
            words: words.len(),
            sentences: sents.len(),
            ..Default::default()
        };
        let mut ev = Evidence::default();

        // Sentence lengths and first words.
        let mut lens: Vec<usize> = Vec::with_capacity(sents.len());
        let mut wi = 0;
        for s in &sents {
            let from = wi;
            while wi < words.len() && words[wi].start < s.end {
                wi += 1;
            }
            lens.push(wi - from);
            if wi > from {
                // Names and acronyms: capitalized words past the first.
                for w in &words[from + 1..wi] {
                    let t = &para[w.clone()];
                    let mut cs = t.chars();
                    let first = cs.next().expect("word is not empty");
                    if first.is_uppercase() && !is_pronoun_i(t) {
                        st.proper += 1;
                    }
                }
            }
        }
        let n = lens.len().max(1) as f32;
        st.sent_mean = lens.iter().sum::<usize>() as f32 / n;
        let var = lens
            .iter()
            .map(|&l| (l as f32 - st.sent_mean).powi(2))
            .sum::<f32>()
            / n;
        st.sent_cv = var.sqrt() / st.sent_mean.max(1.0);
        st.sent_min = lens.iter().copied().min().unwrap_or(0);
        st.sent_max = lens.iter().copied().max().unwrap_or(0);

        // Per-sentence patterns.
        for (i, s) in sents.iter().enumerate() {
            let text = &para[s.clone()];
            if let Some(m) = self.connectors.as_ref().and_then(|r| r.find(text)) {
                st.connector_starts += 1;
                ev.connectors
                    .push(s.start + m.start()..s.start + m.end() - 1);
            }
            // A summing-up sentence: last of several, or the paragraph's first.
            if (i == 0 || (i + 1 == sents.len() && sents.len() >= 3)) && !st.closer {
                if let Some(m) = self.closers.as_ref().and_then(|r| r.find(text)) {
                    st.closer = true;
                    ev.closer.push(s.start + m.start()..s.start + m.end());
                }
            }
            for m in self.triad_oxford.find_iter(text) {
                // Skip lists of four or more: "a, b, c, and d".
                if !text[..m.start()].trim_end().ends_with(',') {
                    ev.triads.push(s.start + m.start()..s.start + m.end());
                }
            }
            for m in self.triad_plain.find_iter(text) {
                let r = s.start + m.start()..s.start + m.end();
                let before = text[..m.start()].trim_end();
                // Not "However, cats and dogs", not part of a longer list.
                if !before.is_empty()
                    && !before.ends_with(',')
                    && !ev.triads.iter().any(|t| t.start < r.end && r.start < t.end)
                {
                    ev.triads.push(r);
                }
            }
            if let Some(re) = &self.participles {
                for c in re.captures_iter(text) {
                    let m = c.name("hit").expect("pattern has a hit group");
                    // A tail, not an opener: some sentence before the comma.
                    if text[..m.start()].split_whitespace().count() >= 4 {
                        ev.participles.push(s.start + m.start()..s.start + m.end());
                    }
                }
            }
        }
        st.triads = ev.triads.len();
        st.participle_tails = ev.participles.len();

        if let Some(re) = &self.filler {
            ev.filler = re.find_iter(para).map(|m| m.range()).collect();
            st.filler_hits = ev.filler.len();
        }

        if let Some(re) = &self.informal {
            st.informal_words = re.find_iter(para).count();
        }

        // Word-level counts.
        for (i, w) in words.iter().enumerate() {
            let t = &para[w.clone()];
            if t.chars().any(|c| c.is_ascii_digit()) {
                st.numbers += 1;
            }
            let lower = t.to_lowercase();
            let lower = lower.replace('’', "'");
            if is_contraction(&lower) {
                st.contractions += 1;
            }
            if matches!(lower.as_str(), "i" | "my" | "me" | "myself" | "mine")
                || lower.starts_with("i'")
            {
                st.first_person += 1;
            }
            if is_abstract(&lower) {
                st.abstract_nouns += 1;
            }
            let letters = lower.chars().filter(|c| c.is_alphabetic()).count();
            if letters >= 9 {
                st.long_words += 1;
            }
            if letters > 5 && lower.ends_with("ing") {
                st.ing_words += 1;
            }
            if lower == "and" {
                st.ands += 1;
            }
            if lower == "and" && i > 0 && i + 1 < words.len() {
                let (a, b) = (&para[words[i - 1].clone()], &para[words[i + 1].clone()]);
                let plain = |x: &str| x.len() >= 5 && x.chars().all(|c| c.is_lowercase());
                // Adjacent on both sides: "growth and development".
                if plain(a)
                    && plain(b)
                    && para[words[i - 1].end..w.start].trim().is_empty()
                    && para[w.end..words[i + 1].start].trim().is_empty()
                {
                    st.pairs += 1;
                }
            }
        }

        // Punctuation.
        let bytes = para.as_bytes();
        for (i, ch) in para.char_indices() {
            match ch {
                '—' => ev.em_dashes.push(i..i + ch.len_utf8()),
                '"' | '“' | '”' => st.quotes += 1,
                '?' => st.questions += 1,
                '!' => st.exclaims += 1,
                '(' => st.parens += 1,
                ';' => st.semicolons += 1,
                ':' => st.colons += 1,
                '…' => st.ellipses += 1,
                '.' if bytes.get(i + 1) == Some(&b'.') && bytes.get(i + 2) == Some(&b'.') => {
                    st.ellipses += 1
                }
                // " - " and "--": dashes typed by hand.
                '-' if (bytes.get(i + 1) == Some(&b'-') && (i == 0 || bytes[i - 1] != b'-'))
                    || (i > 0 && bytes[i - 1] == b' ' && bytes.get(i + 1) == Some(&b' ')) =>
                {
                    st.casual_dashes += 1
                }
                _ => {}
            }
        }
        st.em_dashes = ev.em_dashes.len();
        Some((st, ev))
    }

    /// The signals that fire in one paragraph, with their points. Empty when
    /// the paragraph is too short or style signals are off. Does not include
    /// the document-level `shape` signal; see [`Style::shape_signal`].
    pub fn analyze(&self, para: &str) -> Vec<Signal> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        let Some((st, ev)) = self.measure(para) else {
            return Vec::new();
        };
        let w = &self.cfg.weights;
        let per100 = |n: usize| n as f32 * 100.0 / st.words as f32;
        let mut out = Vec::new();
        let mut push = |id: &'static str,
                        weight: f32,
                        strength: f32,
                        why: String,
                        evidence: Vec<Range<usize>>| {
            let points = weight * strength.clamp(0.0, 1.0);
            if points > 0.0 {
                out.push(Signal {
                    id,
                    points,
                    why,
                    evidence,
                });
            }
        };

        // Even rhythm: several sentences of nearly the same length.
        if st.sentences >= 3 && st.sent_mean >= 12.0 {
            push(
                "rhythm",
                w.rhythm,
                ramp(st.sent_cv, 0.45, 0.15),
                format!(
                    "{} sentences, all {}–{} words long",
                    st.sentences, st.sent_min, st.sent_max
                ),
                Vec::new(),
            );
        }

        // Sentences that sit in the comfortable middle: people also write
        // very short and very long ones.
        if st.sentences >= 2 {
            push(
                "sentence_length",
                w.sentence_length,
                ramp(st.sent_mean, 10.0, 16.0).min(ramp(st.sent_mean, 34.0, 25.0)),
                format!("sentences average {:.0} words", st.sent_mean),
                Vec::new(),
            );
        }

        push(
            "triads",
            w.triads,
            st.triads as f32 / 2.0,
            if st.triads == 1 {
                "a list of three".into()
            } else {
                format!("{} lists of three", st.triads)
            },
            ev.triads,
        );

        push(
            "em_dashes",
            w.em_dashes,
            st.em_dashes as f32 / 2.0,
            if st.em_dashes == 1 {
                "an em dash".into()
            } else {
                format!("{} em dashes", st.em_dashes)
            },
            ev.em_dashes,
        );

        push(
            "connectors",
            w.connectors,
            st.connector_starts as f32 / 2.0,
            if st.connector_starts == 1 {
                "a sentence opens with a stock connector".into()
            } else {
                format!(
                    "{} sentences open with stock connectors",
                    st.connector_starts
                )
            },
            ev.connectors,
        );

        push(
            "closer",
            w.closer,
            st.closer as u8 as f32,
            "a summing-up sentence".into(),
            ev.closer,
        );

        push(
            "participles",
            w.participles,
            st.participle_tails as f32 / 2.0,
            if st.participle_tails == 1 {
                "a trailing \"-ing\" clause".into()
            } else {
                format!("{} trailing \"-ing\" clauses", st.participle_tails)
            },
            ev.participles,
        );

        // Filler register: density, so long paragraphs aren't penalized.
        push(
            "filler",
            w.filler,
            ramp(per100(st.filler_hits), 1.0, 7.0),
            if st.filler_hits == 1 {
                "a generic filler word".into()
            } else {
                format!("{} generic filler words", st.filler_hits)
            },
            ev.filler,
        );

        push(
            "abstract_nouns",
            w.abstract_nouns,
            ramp(per100(st.abstract_nouns), 3.0, 10.0),
            format!("{} abstract nouns (-tion, -ment, -ity)", st.abstract_nouns),
            Vec::new(),
        );

        push(
            "long_words",
            w.long_words,
            ramp(per100(st.long_words), 12.0, 26.0),
            format!("{} long words (9+ letters)", st.long_words),
            Vec::new(),
        );

        push(
            "gerunds",
            w.gerunds,
            ramp(per100(st.ing_words), 2.0, 7.0),
            format!("{} \"-ing\" forms", st.ing_words),
            Vec::new(),
        );

        push(
            "pairs",
            w.pairs,
            ramp(per100(st.pairs), 0.8, 4.0),
            if st.pairs == 1 {
                "a \"this and that\" pair".into()
            } else {
                format!("{} \"this and that\" pairs", st.pairs)
            },
            Vec::new(),
        );

        if st.numbers == 0 {
            push(
                "no_specifics",
                w.no_specifics,
                1.0,
                "no numbers or figures".into(),
                Vec::new(),
            );
        }

        // Nothing a person just typing would leave behind.
        let informal = st.contractions
            + st.first_person
            + st.questions
            + st.exclaims
            + st.parens
            + st.ellipses
            + st.casual_dashes
            + st.informal_words;
        push(
            "polish",
            w.polish,
            ramp(per100(informal), 3.0, 0.0),
            if informal == 0 {
                "no contractions, asides, questions or everyday words".into()
            } else {
                "almost no contractions, asides or everyday words".into()
            },
            Vec::new(),
        );
        out
    }

    /// Document-level signal for a paragraph whose neighbors on both sides
    /// have nearly the same size, given `(words, sentences)` of the three.
    pub fn shape_signal(
        &self,
        prev: (usize, usize),
        this: (usize, usize),
        next: (usize, usize),
    ) -> Option<Signal> {
        let w = self.cfg.weights.shape;
        let min = self.cfg.min_words;
        if !self.cfg.enabled || w <= 0.0 || [prev, this, next].iter().any(|p| p.0 < min || p.1 < 3)
        {
            return None;
        }
        let ws = [prev.0 as f32, this.0 as f32, next.0 as f32];
        let (lo, hi) = ws
            .iter()
            .fold((f32::MAX, 0f32), |(a, b), &x| (a.min(x), b.max(x)));
        let ss = [prev.1, this.1, next.1];
        let same_count = ss.iter().max().expect("three") - ss.iter().min().expect("three") <= 1;
        (hi / lo <= 1.25 && same_count).then(|| Signal {
            id: "shape",
            points: w,
            why: "neighboring paragraphs have the same size and shape".into(),
            evidence: Vec::new(),
        })
    }
}

/// 0 at `zero`, 1 at `full`, linear between; works in either direction.
fn ramp(x: f32, zero: f32, full: f32) -> f32 {
    ((x - zero) / (full - zero)).clamp(0.0, 1.0)
}

fn is_pronoun_i(w: &str) -> bool {
    w == "I" || w.starts_with("I'") || w.starts_with("I’")
}

/// `lower` is lowercase with straight apostrophes.
fn is_contraction(lower: &str) -> bool {
    let Some((head, tail)) = lower.rsplit_once('\'') else {
        return false;
    };
    match tail {
        "t" => head.ends_with('n'),
        "re" | "ve" | "ll" | "d" | "m" => !head.is_empty(),
        "s" => matches!(
            head,
            "it" | "that"
                | "there"
                | "he"
                | "she"
                | "what"
                | "let"
                | "here"
                | "who"
                | "how"
                | "where"
        ),
        _ => false,
    }
}

fn is_abstract(lower: &str) -> bool {
    lower.len() >= 7
        && [
            "tion", "tions", "sion", "sions", "ment", "ments", "ity", "ities", "ness", "ance",
            "ence", "ances", "ences", "ship", "ism",
        ]
        .iter()
        .any(|s| lower.ends_with(s))
}

/// Byte ranges of words: letters and digits, with inner apostrophes,
/// hyphens and (between digits) dots and commas.
pub(crate) fn words(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut it = text.char_indices().peekable();
    let mut prev: Option<char> = None;
    while let Some((i, c)) = it.next() {
        let next = it.peek().map(|&(_, n)| n);
        let inner = match c {
            '\'' | '’' | '-' => {
                prev.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric)
            }
            '.' | ',' => {
                prev.is_some_and(|p| p.is_ascii_digit()) && next.is_some_and(|n| n.is_ascii_digit())
            }
            _ => false,
        };
        if c.is_alphanumeric() || (inner && start.is_some()) {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            out.push(s..i);
        }
        prev = Some(c);
    }
    if let Some(s) = start {
        out.push(s..text.len());
    }
    out
}

const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "vs", "etc", "e.g", "i.e", "inc", "ltd",
    "co", "corp", "no", "fig", "eq", "al", "approx", "dept", "est", "gen", "gov", "rep", "sen",
    "rev", "u.s", "u.k", "a.m", "p.m", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep",
    "sept", "oct", "nov", "dec",
];

/// Byte ranges of sentences, without surrounding whitespace.
pub(crate) fn sentences(para: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let chars: Vec<(usize, char)> = para.char_indices().collect();
    let mut k = 0;
    while k < chars.len() {
        let (i, c) = chars[k];
        if !matches!(c, '.' | '!' | '?' | '…') {
            k += 1;
            continue;
        }
        // Take the whole run of end marks and any closing quotes/brackets.
        let mut j = k + 1;
        while j < chars.len()
            && matches!(
                chars[j].1,
                '.' | '!' | '?' | '…' | '"' | '\'' | '”' | '’' | ')' | ']'
            )
        {
            j += 1;
        }
        let end = chars.get(j).map_or(para.len(), |&(b, _)| b);
        // Must be followed by whitespace and then something that can start
        // a sentence (not a lowercase letter), or by the end of the text.
        let mut n = j;
        while n < chars.len() && chars[n].1.is_whitespace() {
            n += 1;
        }
        let at_end = n == chars.len();
        let boundary = at_end || (n > j && !chars[n].1.is_lowercase());
        let abbreviation = c == '.' && j == k + 1 && !at_end && {
            let token = para[..i]
                .rsplit(|ch: char| ch.is_whitespace() || ch == '(')
                .next()
                .unwrap_or("");
            let lower = token.to_lowercase();
            ABBREVIATIONS.contains(&lower.as_str())
                || (token.chars().count() == 1 && token.chars().all(char::is_uppercase))
        };
        if boundary && !abbreviation {
            push_trimmed(para, start..end, &mut out);
            start = end;
        }
        k = j;
    }
    push_trimmed(para, start..para.len(), &mut out);
    out
}

fn push_trimmed(para: &str, r: Range<usize>, out: &mut Vec<Range<usize>>) {
    let s = &para[r.clone()];
    let t = s.trim();
    if t.chars().any(char::is_alphanumeric) {
        let lead = s.len() - s.trim_start().len();
        out.push(r.start + lead..r.start + lead + t.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style() -> Style {
        let cfg = StyleConfig {
            filler: [
                "a variety of",
                "a sense of",
                "various",
                "valuable",
                "benefits",
                "resources",
            ]
            .map(String::from)
            .into(),
            connectors: ["additionally", "furthermore", "however", "overall"]
                .map(String::from)
                .into(),
            closers: ["overall", "in conclusion", "ultimately"]
                .map(String::from)
                .into(),
            participles: ["ensuring", "highlighting", "making"]
                .map(String::from)
                .into(),
            ..Default::default()
        };
        Style::new(cfg).unwrap()
    }

    fn ids(p: &str) -> Vec<&'static str> {
        style().analyze(p).into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn splits_sentences() {
        let p = "One two. Three four! Five? \"Six.\" Seven";
        let got: Vec<&str> = sentences(p).into_iter().map(|r| &p[r]).collect();
        assert_eq!(
            got,
            ["One two.", "Three four!", "Five?", "\"Six.\"", "Seven"]
        );
    }

    #[test]
    fn abbreviations_decimals_and_initials_do_not_split() {
        let p = "Dr. Ruiz paid $3.50 to J. Smith, e.g. for parking. \"Why?\" he asked. It rose 4.2 percent in the U.S. market.";
        let got: Vec<&str> = sentences(p).into_iter().map(|r| &p[r]).collect();
        assert_eq!(got.len(), 3, "{got:?}");
    }

    #[test]
    fn words_keep_contractions_hyphens_and_numbers_whole() {
        let p = "It’s a well-known 3,500.75 fix — don't 'quote' me.";
        let got: Vec<&str> = words(p).into_iter().map(|r| &p[r]).collect();
        assert_eq!(
            got,
            [
                "It’s",
                "a",
                "well-known",
                "3,500.75",
                "fix",
                "don't",
                "quote",
                "me"
            ]
        );
    }

    const BLAND: &str =
        "The program offers a variety of benefits to students across many different fields. \
        It helps them build skills that are useful in a wide range of future careers. \
        Additionally, it gives them a sense of community and shared purpose in their studies. \
        Students can use these valuable resources to grow in various meaningful ways. \
        Overall, the program is a valuable part of the modern learning experience.";

    #[test]
    fn bland_generic_prose_fires_many_signals() {
        let got = ids(BLAND);
        for want in [
            "rhythm",
            "sentence_length",
            "closer",
            "filler",
            "no_specifics",
            "polish",
            "connectors",
        ] {
            assert!(got.contains(&want), "missing {want} in {got:?}");
        }
    }

    #[test]
    fn varied_specific_prose_scores_far_lower() {
        let p = "We closed the Elm Street bridge on Tuesday. The inspector, Dana Ruiz, found a crack \
                 roughly 40 cm long in the north pier after the March floods, and the county wants a \
                 second opinion before anyone drives on it again (I don't blame them). Detours are posted. Expect delays.";
        let total = |p: &str| style().analyze(p).iter().map(|s| s.points).sum::<f32>();
        assert!(total(p) < 1.0, "{:?}", style().analyze(p));
        assert!(total(BLAND) > 5.0, "{:?}", style().analyze(BLAND));
    }

    #[test]
    fn short_paragraphs_are_not_judged() {
        assert!(style()
            .stats("Overall, this is a valuable program with various benefits.")
            .is_none());
    }

    #[test]
    fn triads_with_and_without_serial_comma() {
        let s = style();
        let p = "The tool is fast, simple, and powerful for teams of every size that want to adopt it quickly. \
                 It connects people, ideas and outcomes across the whole organization so that work keeps moving. \
                 However, managers and staff still need training, and red, green, blue, and yellow labels are not a list of three.";
        let st = s.stats(p).unwrap();
        assert_eq!(st.triads, 2, "{st:?}");
    }

    #[test]
    fn participle_tails_need_a_clause_before_them() {
        let s = style();
        let p = "Making tea, she hummed along to the radio while the kettle boiled on the old stove in the corner. \
                 The update streamlines the whole review process for every team, ensuring that changes ship on time. \
                 It also adds clearer logs for the people on call, thereby making failures easier to trace afterwards.";
        let st = s.stats(p).unwrap();
        assert_eq!(st.participle_tails, 2, "{st:?}");
    }

    #[test]
    fn evidence_ranges_point_at_the_text() {
        let s = style();
        let sigs = s.analyze(BLAND);
        let filler = sigs.iter().find(|x| x.id == "filler").unwrap();
        let got: Vec<&str> = filler.evidence.iter().map(|r| &BLAND[r.clone()]).collect();
        assert!(
            got.contains(&"a variety of") && got.contains(&"various"),
            "{got:?}"
        );
        let closer = sigs.iter().find(|x| x.id == "closer").unwrap();
        assert_eq!(&BLAND[closer.evidence[0].clone()], "Overall");
    }

    #[test]
    fn shape_needs_three_similar_paragraphs() {
        let s = style();
        assert!(s.shape_signal((80, 4), (85, 4), (78, 5)).is_some());
        assert!(s.shape_signal((80, 4), (140, 4), (78, 5)).is_none());
        assert!(s.shape_signal((20, 4), (22, 4), (21, 4)).is_none());
    }

    #[test]
    fn disabled_style_fires_nothing() {
        let s = Style::new(StyleConfig {
            enabled: false,
            ..style().cfg
        })
        .unwrap();
        assert!(s.analyze(BLAND).is_empty());
    }
}
