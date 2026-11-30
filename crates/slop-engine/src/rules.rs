//! Rule file format and compilation.
//!
//! Rules live in a user-editable TOML file. Each rule has plain `phrases`
//! (matched case-insensitively on word boundaries, with `'` also matching
//! a curly apostrophe) and/or raw `patterns` (Rust regex syntax).

use regex::{Regex, RegexBuilder};
use serde::Deserialize;

use crate::signals::{Style, StyleConfig};
use crate::Severity;

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("rule file is not valid TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("rule {id}: {source}")]
    Regex { id: String, source: regex::Error },
    #[error("rule {0} has no phrases or patterns")]
    Empty(String),
    #[error("rule {id} references unknown category {category}")]
    UnknownCategory { id: String, category: String },
    #[error("duplicate rule id {0}")]
    Duplicate(String),
    #[error("[style]: {0}")]
    Style(regex::Error),
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuleFile {
    #[serde(default)]
    pub meta: Meta,
    #[serde(rename = "category", default)]
    pub categories: Vec<CategoryDef>,
    #[serde(rename = "rule", default)]
    pub rules: Vec<RuleDef>,
    /// Tier 2 style signals. A file without this section (one written
    /// before style signals existed) gets the bundled section.
    #[serde(default)]
    pub style: Option<StyleConfig>,
    /// Whole-message scoring. A file without this section gets the bundled
    /// section.
    #[serde(default)]
    pub block: Option<BlockConfig>,
    /// Whole-deck scoring: the same form as `[block]`, applied to all the
    /// slides of a deck together (`reach` is ignored).
    #[serde(default)]
    pub deck: Option<BlockConfig>,
    /// One-slide scoring: the same form, applied to the slide on screen
    /// alone, so a slide can be flagged without paging the deck.
    #[serde(default)]
    pub slide: Option<BlockConfig>,
}

/// Whole-message scoring: each line is judged together with the lines
/// around it, so several weak tells in one message add up. Weights are
/// learned (scripts/eval/fit_rules.py); a rule without a weight adds nothing.
#[derive(Debug, Clone, Deserialize)]
pub struct BlockConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Lines on each side of a line that count as its message.
    #[serde(default = "default_reach")]
    pub reach: usize,
    /// Points per point of the best paragraph style score in the window.
    #[serde(default)]
    pub style_weight: f32,
    pub threshold_low: f32,
    pub threshold_normal: f32,
    pub threshold_high: f32,
    /// Points per log(1 + hits), by rule id.
    #[serde(default)]
    pub weights: std::collections::HashMap<String, f32>,
}

fn default_reach() -> usize {
    5
}

impl BlockConfig {
    pub fn threshold(&self, s: crate::Sensitivity) -> f32 {
        match s {
            crate::Sensitivity::Low => self.threshold_low,
            crate::Sensitivity::Normal => self.threshold_normal,
            crate::Sensitivity::High => self.threshold_high,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Meta {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub attribution: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CategoryDef {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct RuleDef {
    pub id: String,
    pub category: String,
    pub name: String,
    /// Short explanation shown in the hover tooltip.
    pub why: String,
    #[serde(default)]
    pub severity: Severity,
    #[serde(default)]
    pub phrases: Vec<String>,
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Regexes checked against the hit plus the next few words; a match
    /// drops the hit (e.g. "load-bearing wall" is literal, not slop).
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Counts only toward the whole-message score: its hits never add to a
    /// line's points and show only when the message as a whole is flagged.
    #[serde(default)]
    pub block_only: bool,
    /// Applies only to slide text (the text on a deck's slides, read with
    /// [`Options::slide`](crate::Options::slide) set); everywhere else the
    /// rule is skipped. For layout habits of decks that are ordinary on web
    /// pages, such as a pipe between menu links.
    #[serde(default)]
    pub slides_only: bool,
}

/// A rule after its phrases and patterns are compiled into one regex.
#[derive(Debug)]
pub struct CompiledRule {
    pub id: String,
    pub category: String,
    pub name: String,
    pub why: String,
    pub severity: Severity,
    pub regex: Regex,
    /// The regex has a capture group named `hit`: underline only that.
    pub has_hit_group: bool,
    /// Drops hits whose text plus following context matches.
    pub exclude: Option<Regex>,
    pub block_only: bool,
    /// Skipped unless the text is slide text.
    pub slides_only: bool,
    /// Whole-message points per log(1 + hits).
    pub weight: f32,
}

#[derive(Debug)]
pub struct RuleSet {
    pub(crate) rules: Vec<CompiledRule>,
    pub categories: Vec<CategoryDef>,
    pub attribution: Vec<String>,
    pub style: Style,
    pub block: Option<BlockConfig>,
    pub deck: Option<BlockConfig>,
    pub slide: Option<BlockConfig>,
}

/// The `[slide]` section of the bundled rules.
fn bundled_slide() -> Option<BlockConfig> {
    toml::from_str::<RuleFile>(crate::DEFAULT_RULES)
        .ok()
        .and_then(|f| f.slide)
}

/// The `[deck]` section of the bundled rules.
fn bundled_deck() -> Option<BlockConfig> {
    toml::from_str::<RuleFile>(crate::DEFAULT_RULES)
        .ok()
        .and_then(|f| f.deck)
}

/// The `[block]` section of the bundled rules.
fn bundled_block() -> Option<BlockConfig> {
    toml::from_str::<RuleFile>(crate::DEFAULT_RULES)
        .ok()
        .and_then(|f| f.block)
}

/// The `[style]` section of the bundled rules.
fn bundled_style() -> StyleConfig {
    toml::from_str::<RuleFile>(crate::DEFAULT_RULES)
        .ok()
        .and_then(|f| f.style)
        .unwrap_or_default()
}

impl RuleSet {
    pub fn from_toml(src: &str) -> Result<Self, RuleError> {
        let file: RuleFile = toml::from_str(src)?;
        Self::compile(file)
    }

    pub fn compile(file: RuleFile) -> Result<Self, RuleError> {
        let block = match file.block {
            Some(b) => Some(b),
            // Only the bundled file's own rules have bundled weights.
            None if file.rules.iter().any(|r| r.id == "C-01") => bundled_block(),
            None => None,
        }
        .filter(|b| b.enabled);
        let deck = match file.deck {
            Some(b) => Some(b),
            None if file.rules.iter().any(|r| r.id == "D-01") => bundled_deck(),
            None => None,
        }
        .filter(|b| b.enabled);
        let slide = match file.slide {
            Some(b) => Some(b),
            None if file.rules.iter().any(|r| r.id == "D-01") => bundled_slide(),
            None => None,
        }
        .filter(|b| b.enabled);
        let mut seen = std::collections::HashSet::new();
        let mut rules = Vec::new();
        for def in file.rules {
            if !seen.insert(def.id.clone()) {
                return Err(RuleError::Duplicate(def.id));
            }
            let cat = file.categories.iter().find(|c| c.id == def.category);
            let Some(cat) = cat else {
                return Err(RuleError::UnknownCategory {
                    id: def.id,
                    category: def.category,
                });
            };
            if !def.enabled || !cat.enabled {
                continue;
            }
            let src = rule_source(&def)?;
            let regex = build(&src).map_err(|source| RuleError::Regex {
                id: def.id.clone(),
                source,
            })?;
            let exclude = if def.exclude.is_empty() {
                None
            } else {
                let alts: Vec<String> = def.exclude.iter().map(|p| format!("(?:{p})")).collect();
                Some(build(&alts.join("|")).map_err(|source| RuleError::Regex {
                    id: def.id.clone(),
                    source,
                })?)
            };
            let weight = block
                .as_ref()
                .and_then(|b| b.weights.get(&def.id).copied())
                .unwrap_or(0.0);
            rules.push(CompiledRule {
                id: def.id,
                category: def.category,
                name: def.name,
                why: def.why,
                severity: def.severity,
                has_hit_group: regex.capture_names().any(|n| n == Some("hit")),
                exclude,
                block_only: def.block_only,
                slides_only: def.slides_only,
                weight,
                regex,
            });
        }
        let style =
            Style::new(file.style.unwrap_or_else(bundled_style)).map_err(RuleError::Style)?;
        Ok(Self {
            rules,
            categories: file.categories,
            attribution: file.meta.attribution,
            style,
            block,
            deck,
            slide,
        })
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn rules(&self) -> &[CompiledRule] {
        &self.rules
    }
}

pub(crate) fn build(src: &str) -> Result<Regex, regex::Error> {
    // Each regex keeps a lazy-DFA cache that grows with use (2 MB by
    // default, times ~70 rules); 256 KB keeps a resident app small.
    RegexBuilder::new(src)
        .case_insensitive(true)
        .size_limit(16 << 20)
        .dfa_size_limit(256 << 10)
        .build()
}

fn rule_source(def: &RuleDef) -> Result<String, RuleError> {
    let mut alts: Vec<String> = def.phrases.iter().map(|p| phrase_to_regex(p)).collect();
    alts.extend(def.patterns.iter().map(|p| format!("(?:{p})")));
    if alts.is_empty() {
        return Err(RuleError::Empty(def.id.clone()));
    }
    Ok(alts.join("|"))
}

/// Escape a phrase and anchor it on word boundaries. Whitespace matches any
/// run of whitespace; a straight apostrophe also matches a curly one.
pub(crate) fn phrase_to_regex(phrase: &str) -> String {
    let mut out = String::new();
    let words: Vec<&str> = phrase.split_whitespace().collect();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            out.push_str(r"\s+");
        }
        for ch in w.chars() {
            match ch {
                '\'' | '’' => out.push_str("['’]"),
                '-' => out.push_str(r"[-‐‑]"),
                c => out.push_str(&regex::escape(&c.to_string())),
            }
        }
    }
    let first_word = phrase
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric());
    let last_word = phrase
        .trim_end()
        .chars()
        .last()
        .is_some_and(|c| c.is_alphanumeric());
    format!(
        "(?:{}{}{})",
        if first_word { r"\b" } else { "" },
        out,
        if last_word { r"\b" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_matches_curly_apostrophe_and_spacing() {
        let r = build(&phrase_to_regex("it's worth noting")).unwrap();
        assert!(r.is_match("It’s  worth noting that"));
        assert!(r.is_match("it's worth\nnoting"));
        assert!(!r.is_match("its worth noting"));
    }

    #[test]
    fn phrase_respects_word_boundaries() {
        let r = build(&phrase_to_regex("delve")).unwrap();
        assert!(r.is_match("we delve into"));
        assert!(!r.is_match("delved"));
    }

    #[test]
    fn unknown_category_is_an_error() {
        let src = r#"
            [[rule]]
            id = "X"
            category = "nope"
            name = "x"
            why = "x"
            phrases = ["x"]
        "#;
        assert!(matches!(
            RuleSet::from_toml(src),
            Err(RuleError::UnknownCategory { .. })
        ));
    }

    #[test]
    fn disabled_category_drops_its_rules() {
        let src = r#"
            [[category]]
            id = "c"
            name = "C"
            enabled = false
            [[rule]]
            id = "X"
            category = "c"
            name = "x"
            why = "x"
            phrases = ["x"]
        "#;
        assert!(RuleSet::from_toml(src).unwrap().is_empty());
    }
}
