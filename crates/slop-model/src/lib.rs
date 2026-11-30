//! Optional local slide classifier: a fine-tuned MiniLM-L6 (BERT-style,
//! about 22M parameters) that scores one slide's text as Claude-written or
//! human. Trained by `scripts/ml/train_slides.py`; the weights live on the
//! user's machine and are loaded from a folder holding the Hugging Face
//! export (`config.json`, `model.safetensors`, `tokenizer.json`) plus
//! `tells.json` with the decision thresholds.
//!
//! Runs on the CPU in pure Rust (candle). Text is scored in memory and
//! never stored.

use std::path::Path;

pub mod family;
pub mod registry;
pub mod textnorm;

use candle_core::{DType, Device, Tensor};
use candle_nn::{Linear, Module, VarBuilder};
mod bert;
use bert::{BertModel, Config};
use tokenizers::{Tokenizer, TruncationParams};

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("model files: {0}")]
    Io(#[from] std::io::Error),
    #[error("model config: {0}")]
    Json(#[from] serde_json::Error),
    #[error("model: {0}")]
    Candle(#[from] candle_core::Error),
    #[error("tokenizer: {0}")]
    Tokenizer(String),
}

/// Probability thresholds, chosen on held-out human slides
/// (`tells.json`: `{"threshold_low": .., "threshold_normal": .., "threshold_high": ..}`).
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    pub low: f32,
    pub normal: f32,
    pub high: f32,
}

/// The shared part: tokenizer, BERT encoder and pooler. A multi-head
/// model ("kind": "multi") loads it once for all its heads.
pub(crate) struct Encoder {
    bert: BertModel,
    pooler: Linear,
    tokenizer: Tokenizer,
    device: Device,
    /// Apply [`textnorm::norm`] before tokenizing (`"normalize":
    /// "textnorm-v1"`, as the model was trained). Older models: off.
    textnorm: bool,
}

impl Encoder {
    /// The tokenizer, encoder and pooler of the model in `dir`, with the
    /// weights (for its heads), its metadata (`meta`: `tells.json`, or
    /// `family.json` for a family model) and the hidden size.
    pub(crate) fn load(
        dir: &Path,
        meta: &str,
    ) -> Result<(std::sync::Arc<Self>, VarBuilder<'static>, serde_json::Value, usize), ModelError> {
        let device = Device::Cpu;
        let config: Config =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json"))?)?;
        let t: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(meta))?)?;
        let stored_half = t.get("dtype").and_then(|v| v.as_str()) == Some("bf16");
        let dtype = if stored_half || HALF.load(std::sync::atomic::Ordering::Relaxed) {
            DType::BF16
        } else {
            DType::F32
        };
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(&[dir.join("model.safetensors")], dtype, &device)?
        };
        let bert = BertModel::load(vb.clone(), &config)?;
        let h = config.hidden_size;
        let pooler = candle_nn::linear(h, h, vb.pp("bert.pooler.dense"))?;
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| ModelError::Tokenizer(e.to_string()))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: MAX_TOKENS,
                ..Default::default()
            }))
            .map_err(|e| ModelError::Tokenizer(e.to_string()))?;
        tokenizer.with_padding(None);
        let textnorm = match t.get("normalize").and_then(|v| v.as_str()) {
            None => false,
            Some(textnorm::VERSION) => true,
            Some(other) => {
                return Err(ModelError::Tokenizer(format!(
                    "unknown text normalization {other:?}"
                )))
            }
        };
        let enc = std::sync::Arc::new(Encoder {
            bert,
            pooler,
            tokenizer,
            device,
            textnorm,
        });
        Ok((enc, vb, t, h))
    }

    /// The pooled [CLS] vector of `text` (BERT pooler: dense + tanh), as
    /// in training; heads are a linear layer on top.
    fn pooled(&self, text: &str) -> Result<Tensor, ModelError> {
        let unmarked = strip_list_glyphs(text);
        let normed;
        let text = if self.textnorm {
            normed = textnorm::norm(&unmarked);
            normed.as_str()
        } else {
            unmarked.as_ref()
        };
        let tok = self
            .tokenizer
            .encode(text, true)
            .map_err(|err| ModelError::Tokenizer(err.to_string()))?;
        let ids = Tensor::new(tok.get_ids(), &self.device)?.unsqueeze(0)?;
        let types = Tensor::new(tok.get_type_ids(), &self.device)?.unsqueeze(0)?;
        let mask = Tensor::new(tok.get_attention_mask(), &self.device)?.unsqueeze(0)?;
        let hidden = self.bert.forward(&ids, &types, Some(&mask))?;
        let cls = hidden.get_on_dim(1, 0)?;
        Ok(self.pooler.forward(&cls)?.tanh()?)
    }
}

#[derive(Clone)]
pub struct SlideModel {
    enc: std::sync::Arc<Encoder>,
    classifier: Linear,
    pub thresholds: Thresholds,
    /// Human-slide score quantiles, `[p, q]` rows with p rising.
    human_percentiles: Vec<(f32, f32)>,
    /// What the model was trained on: "slide" (default) or "message"
    /// (`tells.json` `"kind"`).
    kind: String,
}

/// Longest input, in tokens, as in training.
const MAX_TOKENS: usize = 256;

/// Lowest probability the High sensitivity flags at.
const HIGH_FLOOR: f32 = 0.98;

/// Quantiles of the score on held-out human slides (run3 test plus SEC-test,
/// 4,548 slides), used when `tells.json` has no `human_percentiles`.
const HUMAN_PERCENTILES: [(f32, f32); 10] = [
    (0.00017, 0.5),
    (0.00026, 0.8),
    (0.00055, 0.9),
    (0.0033, 0.95),
    (0.11858, 0.97),
    (0.90649, 0.98),
    (0.99766, 0.99),
    (0.99948, 0.995),
    (0.9997, 0.998),
    (0.99973, 0.999),
];

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-7, 1.0 - 1e-7);
    (p / (1.0 - p)).ln()
}

impl SlideModel {
    /// Load the exported model from `dir`. For a multi-head model this is
    /// its first head in name order ("message"); the app picks a head by
    /// kind with [`SlideModel::load_kind`] instead.
    pub fn load(dir: &Path) -> Result<Self, ModelError> {
        let mut heads = Self::load_heads(dir)?;
        Ok(heads.remove(0))
    }

    /// The head of the model in `dir` that judges `kind` ("slide" or
    /// "message"): for a multi-head model the head of that name, else its
    /// only head.
    pub fn load_kind(dir: &Path, kind: &str) -> Result<Self, ModelError> {
        Ok(Self::pick_head(Self::load_heads(dir)?, kind))
    }

    /// The head named `kind` among `heads` (from [`SlideModel::load_heads`]),
    /// else the first. `heads` must not be empty.
    pub fn pick_head(mut heads: Vec<Self>, kind: &str) -> Self {
        let i = heads.iter().position(|h| h.kind == kind).unwrap_or(0);
        heads.swap_remove(i)
    }

    /// Every head in `dir`, sharing one encoder: `[("slide", m)]` for a
    /// single model of that kind, or one per entry of `tells.json`
    /// `"heads"` for `"kind": "multi"` (weights `head_<name>.*`).
    pub fn load_heads(dir: &Path) -> Result<Vec<Self>, ModelError> {
        let (enc, vb, t, h) = Encoder::load(dir, "tells.json")?;
        let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or("slide");
        let mut out = Vec::new();
        if kind == "multi" {
            let heads = t
                .get("heads")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            for (name, meta) in heads {
                let classifier = candle_nn::linear(h, 2, vb.pp(format!("head_{name}")))?;
                out.push(Self::head(enc.clone(), classifier, &meta, name));
            }
            if out.is_empty() {
                return Err(ModelError::Tokenizer("multi model without heads".into()));
            }
        } else {
            let classifier = candle_nn::linear(h, 2, vb.pp("classifier"))?;
            out.push(Self::head(enc, classifier, &t, kind.to_string()));
        }
        Ok(out)
    }

    /// One head with its thresholds and percentile table from `meta`.
    fn head(
        enc: std::sync::Arc<Encoder>,
        classifier: Linear,
        meta: &serde_json::Value,
        kind: String,
    ) -> Self {
        let num = |k: &str, d: f64| meta.get(k).and_then(|v| v.as_f64()).unwrap_or(d) as f32;
        let normal = num("threshold_normal", 0.9986);
        let thresholds = Thresholds {
            low: num("threshold_low", 0.9995),
            normal,
            // The 95th percentile on held-out humans came out near 0.1, which
            // flags far too much on real decks: keep High at or above 0.98,
            // but never stricter than Normal.
            high: num("threshold_high", 0.98).max(HIGH_FLOOR).min(normal),
        };
        let human_percentiles = meta
            .get("human_percentiles")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| Some((r.get(0)?.as_f64()? as f32, r.get(1)?.as_f64()? as f32)))
                    .collect::<Vec<_>>()
            })
            .filter(|r| r.len() >= 2)
            .unwrap_or_else(|| HUMAN_PERCENTILES.to_vec());
        Self {
            enc,
            classifier,
            thresholds,
            human_percentiles,
            kind,
        }
    }

    /// Probability that `text` (one slide) was written by Claude.
    pub fn score(&self, text: &str) -> Result<f32, ModelError> {
        Ok(1.0 / (1.0 + (-self.margin(text)?).exp()))
    }

    /// Log-odds that `text` is Claude's (logit of the Claude class minus
    /// the human one). Unlike the probability, it doesn't saturate.
    pub fn margin(&self, text: &str) -> Result<f32, ModelError> {
        let pooled = self.enc.pooled(text)?;
        let logits = self.classifier.forward(&pooled)?.squeeze(0)?;
        let l = logits.to_dtype(DType::F32)?.to_vec1::<f32>()?;
        Ok(l[1] - l[0])
    }

    /// Which lines (or sentences, for one-line text) drive the score: each
    /// is left out in turn and the text scored again. `parts` are the text
    /// boxes, joined with newlines as for `score`. At most `max_units` of
    /// the longest units are tried (about 10 ms each).
    pub fn explain(&self, parts: &[&str], max_units: usize) -> Result<Explanation, ModelError> {
        let full = parts.join("\n");
        let base = self.margin(&full)?;
        let mut units = split_units(parts);
        units.sort_by_key(|u| std::cmp::Reverse(u.range.len()));
        units.truncate(max_units);
        for u in &mut units {
            let mut rest = String::with_capacity(full.len());
            for (i, p) in parts.iter().enumerate() {
                if i > 0 {
                    rest.push('\n');
                }
                if i == u.part {
                    rest.push_str(&p[..u.range.start]);
                    rest.push_str(&p[u.range.end..]);
                } else {
                    rest.push_str(p);
                }
            }
            u.drop = base - self.margin(&rest)?;
        }
        units.retain(|u| u.drop >= KEY_DROP);
        units.sort_by(|a, b| b.drop.total_cmp(&a.drop));
        units.truncate(3);
        Ok(Explanation { units })
    }

    /// The smallest set of lines (tried in order of how much each adds)
    /// whose removal brings the text under `flag_margin` (the log-odds a
    /// flag needs), so fixing the marked lines clears the flag instead of
    /// surfacing new ones. Empty when no line stands out or when it would
    /// take more than half the lines: the text reads this way as a whole.
    pub fn explain_until(
        &self,
        parts: &[&str],
        max_units: usize,
        flag_margin: f32,
    ) -> Result<Explanation, ModelError> {
        let full = parts.join("\n");
        let base = self.margin(&full)?;
        let mut units = split_units(parts);
        let total = units.len();
        units.sort_by_key(|u| std::cmp::Reverse(u.range.len()));
        units.truncate(max_units);
        for u in &mut units {
            u.drop = base - self.margin(&without(parts, std::slice::from_ref(u)))?;
        }
        units.retain(|u| u.drop > 0.0);
        units.sort_by(|a, b| b.drop.total_cmp(&a.drop));
        let most = (total / 2).max(1);
        let mut picked: Vec<Unit> = Vec::new();
        for u in units {
            if picked.len() >= most {
                break;
            }
            picked.push(u);
            if self.margin(&without(parts, &picked))? < flag_margin {
                // Lines that add only a little stay unmarked: they are
                // needed to pass, but say nothing on their own.
                if picked.iter().all(|u| u.drop < KEY_DROP) {
                    break;
                }
                return Ok(Explanation { units: picked });
            }
        }
        Ok(Explanation { units: Vec::new() })
    }

    /// Share of held-out human slides that score below `p`, interpolated
    /// in log-odds between table rows. The raw probability is overconfident
    /// (flagged slides all round to 100%), so this is what to show people.
    pub fn human_percentile(&self, p: f32) -> f32 {
        percentile(&self.human_percentiles, p)
    }

    /// What this model (or head) judges: "slide" or "message".
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// How strong a flag is, from how rare the score is among human text:
    /// 0 possible (about 1 in 100 to 1 in 200), 1 likely (rarer than
    /// 1 in 200, as far as our held-out humans can tell; see [`CLAIM_CAP`]).
    pub fn grade(&self, p: f32) -> u8 {
        grade_of(self.human_percentile(p))
    }

    /// Tooltip for a flag on a "slide", "message" or other "text" scoring `p`.
    pub fn why(&self, p: f32, what: &str) -> String {
        let odds = odds_phrase(self.human_percentile(p));
        let (model, humans, caveat) = if self.kind == "message" {
            (
                "message model",
                "human Slack messages",
                " Experimental: trained on public developer Slack, so it may misread other chat.",
            )
        } else if what == "slide" {
            ("slide model", "human slides", "")
        } else {
            (
                "slide model",
                "human slides",
                " The model was trained on slides, so outside decks treat this as a rough hint.",
            )
        };
        format!(
            "The local {model} says this {what} reads like AI writing: {odds} {humans} we tested \
             score this high. It can be wrong, more often on writing unlike what it was tested on. \
             No single phrase is to blame; Tells phrases are underlined too.{caveat}"
        )
    }
}

/// Load models in half precision (bf16, which keeps f32's range): half the memory, for places with a
/// tight memory limit (iOS extensions). Set before loading.
pub static HALF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A line is called out when leaving it out lowers the log-odds this much;
/// below that the evidence is spread over the whole text.
const KEY_DROP: f32 = 0.3;

/// One line or sentence of the input and how much it adds.
#[derive(Debug, Clone)]
pub struct Unit {
    /// Index into the `parts` given to `explain`.
    pub part: usize,
    /// Byte range within that part.
    pub range: std::ops::Range<usize>,
    /// Log-odds lost when it is left out.
    pub drop: f32,
}

/// The lines that clearly drive a flag, strongest first; empty when no
/// single line does (the style of the whole text does).
#[derive(Debug, Clone, Default)]
pub struct Explanation {
    pub units: Vec<Unit>,
}

impl Explanation {
    /// One tooltip sentence; `parts` as given to `explain`.
    pub fn describe(&self, parts: &[&str], what: &str) -> String {
        let whole = || format!("No single line stands out: the {what} reads this way as a whole.");
        let Some(u) = self.units.first() else {
            return whole();
        };
        // An explanation made for other parts: say nothing wrong, don't panic.
        let Some(line) = parts.get(u.part).and_then(|p| p.get(u.range.clone())) else {
            return whole();
        };
        let line = line.trim();
        let short: String = line.chars().take(70).collect();
        let more = if line.chars().count() > 70 { "…" } else { "" };
        let n = self.units.len();
        format!(
            "Most AI-like {}: \u{201c}{short}{more}\u{201d}{} (underlined).",
            if n > 1 { "lines" } else { "line" },
            if n > 1 {
                format!(" and {} more", n - 1)
            } else {
                String::new()
            }
        )
    }
}

/// `parts` joined with newlines, leaving out `units`.
fn without(parts: &[&str], units: &[Unit]) -> String {
    let mut rest = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            rest.push('\n');
        }
        let mut cut: Vec<&std::ops::Range<usize>> =
            units.iter().filter(|u| u.part == i).map(|u| &u.range).collect();
        cut.sort_by_key(|r| r.start);
        let mut at = 0;
        for r in cut {
            if r.start >= at {
                rest.push_str(&p[at..r.start]);
                at = r.end;
            }
        }
        rest.push_str(&p[at.min(p.len())..]);
    }
    rest
}

/// Lines of each part with at least 3 words; a part that is a single line
/// is split into sentences instead.
fn split_units(parts: &[&str]) -> Vec<Unit> {
    let mut out = Vec::new();
    for (pi, p) in parts.iter().enumerate() {
        let mut lines = Vec::new();
        let mut at = 0;
        for l in p.split_inclusive('\n') {
            lines.push(at..at + l.trim_end_matches('\n').len());
            at += l.len();
        }
        let ranges = if lines.len() > 1 { lines } else { sentences(p) };
        for r in ranges {
            if p[r.clone()].split_whitespace().count() >= 3 {
                out.push(Unit {
                    part: pi,
                    range: r,
                    drop: 0.0,
                });
            }
        }
    }
    out
}

/// Sentence ranges: split after ".", "!" or "?" followed by a space.
fn sentences(p: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = p.as_bytes();
    for i in 0..b.len() {
        if matches!(b[i], b'.' | b'!' | b'?')
            && b.get(i + 1).is_some_and(|c| c.is_ascii_whitespace())
        {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < p.len() {
        out.push(start..p.len());
    }
    out.into_iter()
        .map(|r| {
            let t = &p[r.clone()];
            let lead = t.len() - t.trim_start().len();
            r.start + lead..r.end
        })
        .filter(|r| !r.is_empty())
        .collect()
}

/// 0 below the claim cap, 1 at or above it.
fn grade_of(q: f32) -> u8 {
    if q >= CLAIM_CAP {
        1
    } else {
        0
    }
}

/// The rarest share of human text a flag is said to beat (1 in 200). Val
/// sets hold a few thousand humans, so rarer rows of the percentile table
/// rest on a handful of texts, and on other held-out human sets the
/// 1-in-100 line flags 1-2% of slides and up to 6% of chat-like messages.
pub const CLAIM_CAP: f32 = 0.995;

/// The word for a grade, for tooltips.
pub fn grade_word(g: u8) -> &'static str {
    match g {
        0 => "possible",
        _ => "likely",
    }
}

/// The card title for a grade.
pub fn grade_title(g: u8) -> &'static str {
    match g {
        0 => "Possibly AI",
        _ => "Likely AI",
    }
}

/// "about 1 in 150" for a human percentile, or "fewer than 1 in 200" at
/// the cap: never a rarer claim than the held-out humans support.
pub fn odds_phrase(q: f32) -> String {
    let n = 1.0 / (1.0 - q.min(CLAIM_CAP) as f64);
    let n = fmt_count(n.round().max(1.0) as u64);
    if q >= CLAIM_CAP {
        format!("fewer than 1 in {n}")
    } else {
        format!("about 1 in {n}")
    }
}

/// 1234 -> "1,234".
fn fmt_count(n: u64) -> String {
    let digits = n.to_string().into_bytes();
    let groups: Vec<&str> = digits
        .rchunks(3)
        .rev()
        .map(|g| std::str::from_utf8(g).unwrap_or(""))
        .collect();
    groups.join(",")
}

/// Public names of model versions shipped before `tells.json` had a
/// `"name"`, by folder. Folders keep their old names so existing installs,
/// saved choices and training scripts keep working; only what people see
/// changes. New versions say their name in `tells.json` instead
/// (`"name": "Tells Base 2"`), so this list doesn't grow.
pub const PUBLIC_NAMES: &[(&str, &str)] = &[
    ("student12-mined2", "Tells Base 1"),
    ("student12-mined2-bf16", "Tells Mini 1"),
    // The family model (under family/, never in the picker).
    ("student12-fresh2-family-export", "Tells Family 1"),
];

/// The name people see for the version in `folder`: `tells.json`
/// `"name"` when given, else [`PUBLIC_NAMES`]; `None` for older and
/// experimental versions, which show their folder name.
pub fn public_name(folder: &str, meta_name: Option<&str>) -> Option<String> {
    meta_name
        .filter(|n| !n.trim().is_empty())
        .map(|n| n.trim().to_owned())
        .or_else(|| PUBLIC_NAMES.iter().find(|(f, _)| *f == folder).map(|(_, n)| (*n).to_owned()))
}

/// The name people see for the version in `dir`: its public name, else
/// its folder name.
pub fn display_name(dir: &Path) -> String {
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let meta = read_meta(dir);
    public_name(folder, meta.as_ref().and_then(|m| m.name.as_deref())).unwrap_or_else(|| folder.to_owned())
}

/// What a model version's `tells.json` says, read without loading weights:
/// for the settings window.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub kind: String,
    /// Public name, from `tells.json` `"name"` (see [`public_name`]).
    pub name: Option<String>,
    pub label: Option<String>,
    /// Training sources, if listed.
    pub sources: Vec<String>,
    /// Share of held-out human text flagged at Low, Normal and High
    /// sensitivity (per head for a multi model: the "message" head).
    pub false_alarms: Option<[f32; 3]>,
}

/// Read `dir/tells.json`. `None` when there is none.
pub fn read_meta(dir: &Path) -> Option<Meta> {
    let t: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("tells.json")).ok()?).ok()?;
    let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or("slide").to_string();
    // A multi model keeps per-head settings under "heads".
    let head = t
        .get("heads")
        .and_then(|h| h.get("message").or_else(|| h.as_object().and_then(|o| o.values().next())))
        .unwrap_or(&t);
    let num = |k: &str| head.get(k).and_then(|v| v.as_f64()).map(|v| v as f32);
    let rows: Vec<(f32, f32)> = head
        .get("human_percentiles")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| Some((r.get(0)?.as_f64()? as f32, r.get(1)?.as_f64()? as f32)))
                .collect()
        })
        .unwrap_or_default();
    let false_alarms = match (num("threshold_low"), num("threshold_normal"), num("threshold_high")) {
        (Some(l), Some(n), Some(h)) if rows.len() >= 2 => Some([
            1.0 - percentile(&rows, l),
            1.0 - percentile(&rows, n),
            // As loaded: High is floored at HIGH_FLOOR, never past Normal.
            1.0 - percentile(&rows, h.max(HIGH_FLOOR).min(n)),
        ]),
        _ => None,
    };
    let sources = t
        .get("sources")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    Some(Meta {
        kind,
        name: t.get("name").and_then(|v| v.as_str()).filter(|n| !n.is_empty()).map(str::to_owned),
        label: t.get("label").and_then(|v| v.as_str()).map(str::to_owned),
        sources,
        false_alarms,
    })
}

fn percentile(rows: &[(f32, f32)], p: f32) -> f32 {
    let x = logit(p);
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    if x <= logit(first.0) {
        return first.1.min(0.5);
    }
    if x >= logit(last.0) {
        return last.1;
    }
    for w in rows.windows(2) {
        let (a, b) = (logit(w[0].0), logit(w[1].0));
        if x <= b {
            let f = if b > a { (x - a) / (b - a) } else { 1.0 };
            return w[0].1 + f * (w[1].1 - w[0].1);
        }
    }
    last.1
}

/// Drop a leading bullet glyph ("• ", "◦ ", "▪ ", "‣ ", "· ") from each
/// line. A screenshot read keeps the dot an app draws before a list item,
/// while accessibility reads and the training text don't have it, and the
/// model reads "• …" as human-written. Text markers ("- ", "1.") stay: they
/// are typed text and appear in training data.
pub fn strip_list_glyphs(text: &str) -> std::borrow::Cow<'_, str> {
    const GLYPHS: &[char] = &['•', '◦', '▪', '‣', '·'];
    let marked = |l: &str| {
        let t = l.trim_start();
        let mut cs = t.chars();
        cs.next().is_some_and(|c| GLYPHS.contains(&c)) && cs.next().is_some_and(char::is_whitespace)
    };
    if !text.lines().any(marked) {
        return std::borrow::Cow::Borrowed(text);
    }
    let out: Vec<&str> = text
        .split('\n')
        .map(|l| {
            if marked(l) {
                let t = l.trim_start();
                t[t.chars().next().map_or(0, char::len_utf8)..].trim_start()
            } else {
                l
            }
        })
        .collect();
    std::borrow::Cow::Owned(out.join("\n"))
}

/// Whether `text` reads like prose worth judging, as opposed to interface
/// text such as a sidebar of channel names, a menu, or a list of labels.
/// Prose has most of its words on lines of 6+ words and uses common
/// function words ("the", "to", "we"...); UI lists have neither.
pub fn is_prose(text: &str) -> bool {
    let mut words = 0usize;
    let mut in_long = 0usize;
    let mut common = 0usize;
    for line in text.lines() {
        let n = line.split_whitespace().count();
        words += n;
        // Bullet points are writing too, even when short.
        let bullet = line
            .trim_start()
            .starts_with(['-', '*', '\u{2022}', '\u{25e6}', '\u{2013}']);
        if n >= 6 || (bullet && n >= 4) {
            in_long += n;
        }
        common += line
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase())
            .filter(|w| COMMON_WORDS.contains(&w.as_str()))
            .count();
    }
    words > 0 && in_long * 2 >= words && common * 12 >= words
}

const COMMON_WORDS: [&str; 40] = [
    "the", "a", "an", "and", "or", "but", "to", "of", "in", "on", "for", "with", "at", "by",
    "from", "is", "are", "was", "be", "been", "it", "this", "that", "we", "i", "you", "they",
    "our", "your", "not", "can", "will", "have", "has", "do", "if", "so", "as", "what", "about",
];

#[cfg(test)]
mod tests {
    #[test]
    fn without_cuts_ranges_per_part() {
        let parts = ["one two three\nfour five six", "seven eight nine"];
        let u = |part, range| Unit { part, range, drop: 0.0 };
        assert_eq!(without(&parts, &[u(0, 0..13)]), "\nfour five six\nseven eight nine");
        assert_eq!(
            without(&parts, &[u(0, 14..27), u(0, 0..13), u(1, 0..5)]),
            "one two three\n\n eight nine".replacen("one two three", "", 1)
        );
    }

    use super::*;

    #[test]
    fn percentiles_interpolate_and_cap() {
        let r = &HUMAN_PERCENTILES;
        assert_eq!(percentile(r, 0.99999), 0.999);
        assert!((percentile(r, 0.99766) - 0.99).abs() < 1e-4);
        let mid = percentile(r, 0.9990);
        assert!(mid > 0.99 && mid < 0.995, "{mid}");
        assert!(percentile(r, 0.0) <= 0.5);
    }

    #[test]
    fn describe_survives_mismatched_parts() {
        let e = Explanation {
            units: vec![Unit { part: 2, range: 0..5, drop: 1.0 }],
        };
        assert!(e.describe(&["a b c", "d e f"], "message").starts_with("No single line"));
    }

    #[test]
    fn grades_follow_human_rarity() {
        assert_eq!(grade_of(0.99), 0);
        assert_eq!(grade_of(0.994), 0);
        assert_eq!(grade_of(0.995), 1);
        assert_eq!(grade_of(0.9999), 1);
        assert_eq!(grade_word(1), "likely");
        assert_eq!(odds_phrase(0.99), "about 1 in 100");
        assert_eq!(odds_phrase(0.9995), "fewer than 1 in 200");
    }

    #[test]
    fn prose_vs_ui_text() {
        let sidebar = "d-daily-deal-review\nd-digital-ai-sharing\nd-digital-risk-reporting\nd-digital-ssa\nd-digital-stl\nd-estimate-config-tool\nd-general\nd-notion-hype-squad\nd-on-the-road\nd-performance-feedback\nd-client-solutions-directors\nd-ai-builders\nannouncements\nai-engineering\nd-kkd-social\nkkd-nov2026";
        assert!(!is_prose(sidebar));
        let joined = sidebar.replace('\n', " ");
        assert!(!is_prose(&joined));
        let menu = "File\nEdit\nView\nHistory\nBookmarks\nProfiles\nTab\nWindow\nHelp\nNew Tab\nNew Window\nOpen Location\nClose Window\nSave Page As";
        assert!(!is_prose(menu));
        let msg = "Hey team, quick update on the Initech workshop. We moved it to Thursday so the client can join, and I will send the agenda tonight.";
        assert!(is_prose(msg));
        let bullets = "Here's where we landed on the wallet change:\n- hide Apple Pay for guests\n- show Google Pay on cart only\n\u{2022} keep checkout as is for now\n- revisit after the next release";
        assert!(is_prose(bullets));
        let wrapped = "I think we should push the demo to next week.\nThe data isn't ready and I'd rather not wing it.";
        assert!(is_prose(wrapped));
    }

    #[test]
    fn units_are_lines_or_sentences() {
        let parts = [
            "Title here now\nFirst body line here\nok",
            "One sentence is here. Another one follows here!",
        ];
        let u = split_units(&parts);
        let texts: Vec<&str> = u.iter().map(|u| &parts[u.part][u.range.clone()]).collect();
        assert_eq!(
            texts,
            [
                "Title here now",
                "First body line here",
                "One sentence is here.",
                "Another one follows here!"
            ]
        );
        let e = Explanation::default();
        assert!(e.describe(&parts, "slide").starts_with("No single line"));
    }

    #[test]
    fn list_glyphs_are_dropped() {
        assert_eq!(strip_list_glyphs("Intro\n• First item\n  ◦ Sub item"), "Intro\nFirst item\nSub item");
        assert_eq!(strip_list_glyphs("- typed dash\n1. typed"), "- typed dash\n1. typed");
        assert!(matches!(strip_list_glyphs("plain"), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn counts_get_commas() {
        assert_eq!(fmt_count(7), "7");
        assert_eq!(fmt_count(1000), "1,000");
        assert_eq!(fmt_count(1234567), "1,234,567");
    }
}
