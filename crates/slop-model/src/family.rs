//! Experimental: which family of AI models a flagged paragraph sounds
//! most like (Claude, GPT, Gemini), from a small separate model.
//!
//! It is run only on text the detection model already flagged: it was
//! trained on AI text alone, so on human text its answer means nothing.
//! The folder is a model export (`config.json`, `model.safetensors`,
//! `tokenizer.json`) whose weights hold a `head_family` layer, plus
//! `family.json` in place of `tells.json`: `{"kind": "family", "families":
//! ["Claude", "GPT", "Gemini", "Other"], "temperature": 5.36, "normalize":
//! "textnorm-v1"}`. The temperature was fit on held-out AI
//! paragraphs so that softmax(logits / T) is an honest confidence.
//!
//! Folders live under `<Tells support folder>/family/<name>/`, apart from
//! the detection models so they never show in the model picker. As with
//! those, a new version is a new folder; the newest one is used.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use candle_core::DType;
use candle_nn::{Linear, Module};

use crate::{Encoder, ModelError};

/// Least confidence at which a family is named. At 0.7 the model answers
/// about two thirds of the time and is right about 88% of those
/// (reports/bench/2026-11-29-fresh/round2.md).
pub const MIN_CONFIDENCE: f32 = 0.7;

/// The family that is never named: Grok, DeepSeek and the rest, which the
/// model gets right only 32 to 51% of the time.
const OTHER: &str = "Other";

#[derive(Clone)]
pub struct FamilyModel {
    enc: Arc<Encoder>,
    head: Linear,
    families: Vec<String>,
    temperature: f32,
    /// Folder name, for the log.
    pub name: String,
}

/// What the family model says about one text.
#[derive(Debug, Clone, PartialEq)]
pub struct FamilyGuess {
    /// The most likely family and its calibrated probability.
    pub family: String,
    pub confidence: f32,
}

impl FamilyGuess {
    /// The family to name, if the model is sure enough and it is one of
    /// the families it tells apart well.
    pub fn named(&self) -> Option<&str> {
        (self.confidence >= MIN_CONFIDENCE && self.family != OTHER).then_some(self.family.as_str())
    }

    /// The card's line: "Sounds most like Claude." or, when the model
    /// isn't sure (or the text sounds like a family it can't tell apart),
    /// "The style doesn't point to one AI model."
    pub fn line(&self) -> String {
        match self.named() {
            Some(f) => format!("Sounds most like {}.", display(f)),
            None => "The style doesn't point to one AI model.".into(),
        }
    }
}

/// The name people see for the family model in `dir` ("Tells Family 1"):
/// `family.json` `"name"`, else [`crate::PUBLIC_NAMES`], else the folder.
pub fn display_name(dir: &Path) -> String {
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let meta: Option<serde_json::Value> = std::fs::read_to_string(dir.join("family.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let name = meta.as_ref().and_then(|m| m.get("name")).and_then(|v| v.as_str());
    crate::public_name(folder, name).unwrap_or_else(|| folder.to_owned())
}

impl FamilyModel {
    pub fn load(dir: &Path) -> Result<Self, ModelError> {
        let (enc, vb, meta, h) = Encoder::load(dir, "family.json")?;
        let families: Vec<String> = meta
            .get("families")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|f| f.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        if families.len() < 2 {
            return Err(ModelError::Tokenizer("family.json without families".into()));
        }
        let temperature = meta
            .get("temperature")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0)
            .max(1e-3) as f32;
        let head = candle_nn::linear(h, families.len(), vb.pp("head_family"))?;
        Ok(Self {
            enc,
            head,
            families,
            temperature,
            name: display_name(dir),
        })
    }

    /// The newest family model installed under `root` (Tells' support
    /// folder), if any.
    pub fn find(root: &Path) -> Option<PathBuf> {
        let rd = std::fs::read_dir(root.join("family")).ok()?;
        rd.flatten()
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| e.path())
            .filter(|d| d.join("model.safetensors").exists() && d.join("family.json").exists())
            .max_by_key(|d| {
                std::fs::metadata(d.join("model.safetensors"))
                    .and_then(|m| m.modified())
                    .ok()
            })
    }

    /// Calibrated probability of each family, in `families()` order.
    pub fn probs(&self, text: &str) -> Result<Vec<f32>, ModelError> {
        let pooled = self.enc.pooled(text)?;
        let logits = self.head.forward(&pooled)?.squeeze(0)?;
        let l = logits.to_dtype(DType::F32)?.to_vec1::<f32>()?;
        Ok(softmax(&l, self.temperature))
    }

    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// The most likely family of `text` (which the detection model flagged).
    pub fn guess(&self, text: &str) -> Result<FamilyGuess, ModelError> {
        let p = self.probs(text)?;
        let (i, c) = p
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, 0.0));
        Ok(FamilyGuess {
            family: self.families[i].clone(),
            confidence: c,
        })
    }
}

/// A family as people know it: GPT text is what ChatGPT writes.
fn display(family: &str) -> &str {
    match family {
        "GPT" => "ChatGPT",
        f => f,
    }
}

/// softmax(logits / t).
fn softmax(logits: &[f32], t: f32) -> Vec<f32> {
    let m = logits.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
    let e: Vec<f32> = logits.iter().map(|&l| ((l - m) / t).exp()).collect();
    let s: f32 = e.iter().sum();
    e.into_iter().map(|x| x / s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_softens_and_keeps_the_order() {
        let p = softmax(&[10.0, 0.0, 0.0, 0.0], 1.0);
        assert!(p[0] > 0.99);
        let q = softmax(&[10.0, 0.0, 0.0, 0.0], 5.36);
        assert!(q[0] < p[0] && q[0] > q[1]);
        assert!((q.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn names_only_sure_known_families() {
        let g = |f: &str, c: f32| FamilyGuess { family: f.into(), confidence: c };
        assert_eq!(g("Claude", 0.81).line(), "Sounds most like Claude.");
        assert_eq!(g("Claude", 0.69).named(), None);
        assert_eq!(g("GPT", 0.9).line(), "Sounds most like ChatGPT.");
        assert_eq!(g("Other", 0.95).named(), None);
        assert_eq!(g("Gemini", 0.5).line(), "The style doesn't point to one AI model.");
    }
}
