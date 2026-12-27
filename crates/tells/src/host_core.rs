//! The request handling shared by the Chrome host (`tells-host`) and the
//! iPhone app's library: page texts in, flagged phrases, paragraph
//! flags and hover cards out; or a draft in, the draft chip out. Callers own
//! where rules, models and settings come from.

use serde::Deserialize;
use serde_json::{json, Value};
use slop_engine::{Engine, Options, Sensitivity, Severity, Utf16Index};

use crate::{draft, why};

/// What the app and the browser extension say to each other. Every reply
/// carries it, and the extension carries its own (PROTOCOL in
/// extensions/chrome/background.js): raise both together whenever the
/// messages change in a way an older copy of the other side can't follow.
/// A store-installed extension that sees a newer app asks Chrome for its
/// update; one that sees an older app asks for the app to be updated.
pub const PROTOCOL: u32 = 1;
/// The app's version, for the extension's messages about updates.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Value,
    #[serde(default)]
    pub texts: Vec<String>,
    /// A draft to check instead of page texts.
    #[serde(default)]
    pub draft: Option<String>,
}


/// The user's settings, as the caller reads them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Settings {
    pub sensitivity: Sensitivity,
    pub paused: bool,
    /// "Check my drafts".
    pub drafts: bool,
    /// The draft chip appears from this many words.
    pub draft_min_words: usize,
    /// Show the chip on a draft that reads clean.
    pub draft_show_clean: bool,
    /// The marks' color, picked in the Tells settings (`None`: the
    /// purple), and whether the model's flag is a bar left of the paragraph
    /// instead of a line under it.
    pub mark_color: Option<[u8; 3]>,
    pub left_bar: bool,
    /// The "why" card opens on hover (else only on a click on the mark).
    pub hover_cards: bool,
    /// Experimental: name the AI family on flagged texts' cards.
    pub family_names: bool,
}

impl Settings {
    /// How the extension draws its marks: {"color": "#rrggbb" | null,
    /// "style": "underline" | "bar", "hover": bool}.
    pub fn look(&self) -> Value {
        let color = self.mark_color.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
        json!({"color": color, "style": if self.left_bar { "bar" } else { "underline" }, "hover": self.hover_cards})
    }
}

#[allow(dead_code)] // the mtimes are the Chrome host's
pub struct Host {
    pub engine: Engine,
    pub rules_mtime: Option<std::time::SystemTime>,
    /// The model picked in the Tells menu for apps other than decks
    /// (see `slop_model::registry`), if any.
    pub model: Option<slop_model::SlideModel>,
    /// `models.json` time when `model` was loaded, to follow the menu.
    pub models_mtime: Option<std::time::SystemTime>,
    /// Scores of texts seen before, by hash: pages rescan often.
    scores: std::collections::HashMap<u64, f32>,
    /// Model scores of draft pieces, kept while the user types.
    drafts: draft::Cache,
    /// Name of the model version in use, for the hover card.
    pub model_name: String,
    /// The model's key sentences of flagged texts, by hash.
    explained: std::collections::HashMap<u64, Vec<(String, f32)>>,
    /// Leave-one-out scores of flagged phrases.
    drops: why::DropCache,
    /// Experimental family naming (only while the setting is on).
    family: why::FamilyNamer,
}


/// Texts the model scores per request (about 10 ms each); the rest wait
/// for the next scan.
const MODEL_NEW_PER_REQUEST: usize = 24;
const MODEL_CACHE: usize = 8000;
/// Shorter texts are never judged by the model.
const MODEL_MIN_WORDS: usize = 15;


impl Host {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            rules_mtime: None,
            model: None,
            models_mtime: None,
            scores: Default::default(),
            drafts: Default::default(),
            model_name: String::new(),
            explained: Default::default(),
            drops: Default::default(),
            family: Default::default(),
        }
    }

    /// Use this model (or none) from now on, forgetting old scores.
    pub fn set_model(&mut self, model: Option<slop_model::SlideModel>, name: String) {
        self.model = model;
        self.model_name = name;
        self.scores.clear();
        self.drafts.clear();
        self.explained.clear();
        self.drops.clear();
        self.family.reload();
    }

    /// Answer one request.
    pub fn handle(&mut self, req: Request, st: Settings) -> Value {
        let opts = Options { sensitivity: st.sensitivity, ..Default::default() };
        if let Some(text) = req.draft {
            let on = st.drafts && !st.paused;
            let d = if on {
                draft::check(&self.engine, self.model.as_ref(), &text, opts, st.draft_min_words, &mut self.drafts)
                    .filter(|d| st.draft_show_clean || d.level.is_some() || d.whole.is_some())
                    .map(|d| draft_json(&text, &d))
            } else {
                None
            };
            // The draft's text is dropped here.
            return json!({"id": req.id, "paused": st.paused, "drafts": on, "draft": d, "look": st.look(),
                          "protocol": PROTOCOL, "app": APP_VERSION});
        }
        let (results, paragraphs, cards) = if st.paused {
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            let (results, mut paragraphs, bits) = scan_bits(&self.engine, &req.texts, opts);
            let flagged = model_flags(self, &req.texts, opts.sensitivity, &mut paragraphs);
            let cards = cards(self, &req.texts, bits, &flagged, opts.sensitivity, st.family_names);
            (results, paragraphs, cards)
        };
        json!({"id": req.id, "paused": st.paused, "results": results,
               "paragraphs": paragraphs, "cards": cards, "look": st.look(),
               "protocol": PROTOCOL, "app": APP_VERSION})
    }
}

fn sev(s: Severity) -> &'static str {
    match s {
        Severity::Low => "low",
        Severity::Medium => "medium",
        Severity::High => "high",
    }
}

/// Per text, for the hover card: flagged phrases (byte range, severity,
/// rule name)
/// and style signals (reason, points).
type Bits = Vec<(Vec<(std::ops::Range<usize>, Severity, String)>, Vec<(String, f32)>)>;

#[cfg(test)]
pub fn scan(engine: &Engine, texts: &[String], opts: Options) -> (Vec<Value>, Vec<Value>) {
    let (r, p, _) = scan_bits(engine, texts, opts);
    (r, p)
}

fn scan_bits(engine: &Engine, texts: &[String], opts: Options) -> (Vec<Value>, Vec<Value>, Bits) {
    let mut joined = String::with_capacity(texts.iter().map(|t| t.len() + 1).sum());
    let mut starts = Vec::with_capacity(texts.len());
    for t in texts {
        starts.push(joined.len());
        joined.push_str(t);
        joined.push('\n');
    }
    let found = engine.analyze(&joined, opts);
    // The block a byte offset falls in. Spans and paragraphs never cross
    // the newline between blocks.
    let block_of = |at: usize| starts.partition_point(|&s| s <= at) - 1;
    let indexes: Vec<Utf16Index> = texts.iter().map(|t| Utf16Index::new(t)).collect();
    let mut results = vec![Vec::new(); texts.len()];
    let paragraphs: Vec<Vec<Value>> = vec![Vec::new(); texts.len()];
    let mut bits: Bits = vec![(Vec::new(), Vec::new()); texts.len()];
    for s in found.spans {
        let b = block_of(s.range.start);
        bits[b].0.push((s.range.start - starts[b]..s.range.end - starts[b], s.severity, s.name.clone()));
        let u = indexes[b].to_utf16(s.range.start - starts[b]..s.range.end - starts[b]);
        results[b].push(
            json!({"start": u.start, "end": u.end, "rule": s.rule_id, "name": s.name,
                               "why": s.why, "severity": sev(s.severity)}),
        );
    }
    // Style signals are reasons on a flagged text's card, never a mark of
    // their own (no "paragraphs" entry).
    for p in found.paragraphs {
        let b = block_of(p.range.start);
        for sig in &p.signals {
            bits[b].1.push((sig.why.clone(), sig.points));
        }
    }
    (
        results.into_iter().map(Value::Array).collect(),
        paragraphs.into_iter().map(Value::Array).collect(),
        bits,
    )
}

/// The model's verdict on one text: the score, and whether only a part of
/// it flags (the text as a whole doesn't).
#[derive(Clone, Copy)]
struct Flag {
    p: f32,
    part: bool,
}

/// Add a model flag to each text the model reads like AI writing. A text
/// is judged the way the Tells app judges a message
/// (`slop_engine::passage::pieces`): cut into paragraphs, the pieces'
/// log-odds averaged by words; when the whole doesn't flag, a paragraph
/// that does on its own gets its own mark. So a page block, a shared
/// paragraph and the same words in the Mac or Windows app get the same
/// verdict.
fn model_flags(
    host: &mut Host,
    texts: &[String],
    sensitivity: Sensitivity,
    paragraphs: &mut [Value],
) -> Vec<Option<Flag>> {
    let mut flagged = vec![None; texts.len()];
    let Some(m) = &host.model else { return flagged };
    let th = match sensitivity {
        Sensitivity::Low => m.thresholds.low,
        Sensitivity::Normal => m.thresholds.normal,
        Sensitivity::High => m.thresholds.high,
    };
    let mut fresh = 0;
    'texts: for (i, (t, out)) in texts.iter().zip(paragraphs.iter_mut()).enumerate() {
        let pieces = slop_engine::passage::pieces(t, false);
        let whole = pieces
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if whole.split_whitespace().count() < MODEL_MIN_WORDS || !slop_model::is_prose(&whole) {
            continue;
        }
        // Each piece's log-odds, scored once per text seen.
        let mut margins = Vec::with_capacity(pieces.len());
        for pc in &pieces {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            pc.text.hash(&mut h);
            let k = h.finish();
            let mg = match host.scores.get(&k) {
                Some(&v) => v,
                None => {
                    if fresh >= MODEL_NEW_PER_REQUEST {
                        // The rest wait for the next scan.
                        continue 'texts;
                    }
                    fresh += 1;
                    let Ok(v) = m.margin(&pc.text) else {
                        continue 'texts;
                    };
                    if host.scores.len() >= MODEL_CACHE {
                        host.scores.clear();
                    }
                    host.scores.insert(k, v);
                    v
                }
            };
            margins.push(mg);
        }
        let sigmoid = |x: f64| (1.0 / (1.0 + (-x).exp())) as f32;
        let (mut sum, mut weight) = (0.0f64, 0usize);
        for (pc, &mg) in pieces.iter().zip(&margins) {
            let w = pc.text.split_whitespace().count();
            sum += mg as f64 * w as f64;
            weight += w;
        }
        let p = sigmoid(sum / weight.max(1) as f64);
        let Value::Array(a) = out else { continue };
        let what = if m.kind() == "message" {
            "message"
        } else {
            "text"
        };
        let mark = |range: std::ops::Range<usize>, p: f32, why: String| {
            let g = m.grade(p);
            let s = why::severity_of(g);
            let u16_at = |b: usize| t.get(..b).map_or(0, |s| s.encode_utf16().count());
            json!({"start": u16_at(range.start), "end": u16_at(range.end),
                   "name": slop_model::grade_title(g),
                   "severity": sev(s),
                   "line": slop_platform::LineStyle::of(s).key(),
                   "why": why,
                   "kind": "model"})
        };
        if p >= th {
            flagged[i] = Some(Flag { p, part: false });
            a.push(mark(0..t.len(), p, m.why(p, what)));
            continue;
        }
        // The text as a whole doesn't read as AI-written, but a paragraph
        // in it might: mark just that part.
        for (pc, &mg) in pieces.iter().zip(&margins) {
            let pp = sigmoid(mg as f64);
            if pp >= th {
                let top = flagged[i].map_or(pp, |f: Flag| f.p.max(pp));
                flagged[i] = Some(Flag { p: top, part: true });
                let mut why = m.why(pp, "paragraph");
                why.push_str(&format!(" {}", part_note(what)));
                a.push(mark(pc.range.clone(), pp, why));
            }
        }
    }
    flagged
}

/// Said of a part flagged when the whole text isn't (as in the Tells app).
fn part_note(what: &str) -> String {
    format!("This part reads like AI writing on its own; the {what} as a whole doesn't.")
}

/// Texts explained per request (the model's key sentences, about 10 ms
/// per sentence tried); the rest get their card on a later scan.
const EXPLAIN_PER_REQUEST: usize = 2;
const EXPLAIN_UNITS: usize = 12;

/// The hover card for each text with anything flagged.
fn cards(
    host: &mut Host,
    texts: &[String],
    bits: Bits,
    flagged: &[Option<Flag>],
    sensitivity: Sensitivity,
    family_names: bool,
) -> Vec<Value> {
    let mut explained = 0;
    let mut out = Vec::with_capacity(texts.len());
    for ((t, (phrases, styles)), p) in texts.iter().zip(bits).zip(flagged) {
        let mut verdict = None;
        let mut sentences = Vec::new();
        let mut drops = vec![None; phrases.len()];
        let mut family = None;
        let mut note = None;
        if let (Some(f), Some(m)) = (p, &host.model) {
            let p = &f.p;
            let what = if m.kind() == "message" { "message" } else { "paragraph" };
            if f.part {
                note = Some(part_note(if m.kind() == "message" { "message" } else { "text" }));
            }
            family = host.family.line(family_names, t);
            verdict = Some(why::ModelVerdict {
                grade: m.grade(*p),
                q: m.human_percentile(*p),
                what: if f.part { "paragraph" } else { what },
                name: host.model_name.clone(),
            });
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            t.hash(&mut h);
            let k = h.finish();
            // A part's card has no key sentences (as in the Tells app).
            if !f.part && !host.explained.contains_key(&k) && explained < EXPLAIN_PER_REQUEST {
                explained += 1;
                let units = m
                    .explain(&[t.as_str()], EXPLAIN_UNITS)
                    .map(|e| {
                        e.units
                            .iter()
                            .filter_map(|u| Some((why::quote(t.get(u.range.clone())?), u.drop)))
                            .collect()
                    })
                    .unwrap_or_default();
                if host.explained.len() >= MODEL_CACHE {
                    host.explained.clear();
                }
                host.explained.insert(k, units);
            }
            if !f.part {
                sentences = host.explained.get(&k).cloned().unwrap_or_default();
            }
            let ranges: Vec<std::ops::Range<usize>> = phrases.iter().map(|p| p.0.clone()).collect();
            drops = host.drops.drops(m, t, &ranges);
        }
        let card = why::build(why::Inputs {
            model: verdict,
            sentences,
            phrases: phrases
                .iter()
                .zip(drops)
                .map(|((r, s, name), d)| (why::phrase_label(name, &t[r.clone()]), *s, d))
                .collect(),
            styles,
            sensitivity,
            note,
            family,
        });
        out.push(card.map_or(Value::Null, |c| card_json(&c)));
    }
    out
}

fn card_json(c: &slop_platform::WhyCard) -> Value {
    let items: Vec<Value> = c
        .items
        .iter()
        .map(|(l, pct, col)| {
            let color = match col {
                slop_platform::ItemColor::Level(s) => sev(*s),
                slop_platform::ItemColor::Model => "model",
                slop_platform::ItemColor::Style => "style",
            };
            json!({"label": l, "pct": pct, "color": color})
        })
        .collect();
    json!({"title": c.title, "level": sev(c.level),
           "verdict": c.verdict.key(), "verdict_title": c.verdict.title(),
           "line": c.line.map(|l| l.key()), "odds": c.odds,
           "hint": c.line.map(|_| slop_platform::HINT),
           "items": items, "pills": c.pills, "note": c.note,
           "family": c.family})
}

/// A draft verdict for the extension, offsets in UTF-16 units.
fn draft_json(text: &str, d: &draft::Draft) -> Value {
    let u16_at = |b: usize| text.get(..b).map_or(0, |s| s.encode_utf16().count());
    let lines: Vec<Value> = d
        .lines
        .iter()
        .map(|l| {
            json!({"start": u16_at(l.range.start), "end": u16_at(l.range.end),
                   "quote": l.quote, "hint": l.hint, "severity": sev(l.severity)})
        })
        .collect();
    json!({"label": d.label(), "level": d.level.map(sev), "whole": d.whole, "lines": lines})
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reply_says_which_protocol_and_app() {
        let mut host = Host::new(Engine::with_default_rules());
        for raw in [r#"{"id": 1, "texts": ["Hello there."]}"#, r#"{"id": 2, "draft": "Hi"}"#, r#"{"id": 3}"#] {
            let reply = host.handle(serde_json::from_str(raw).unwrap(), Settings::default());
            assert_eq!(reply["protocol"], PROTOCOL);
            assert_eq!(reply["app"], APP_VERSION);
        }
    }
    /// The page leaves the box the chip checks unmarked, so it needs to
    /// know whether the chip is on even when there is no chip to show.
    #[test]
    fn draft_replies_say_whether_drafts_are_checked() {
        let mut host = Host::new(Engine::with_default_rules());
        let ask = |host: &mut Host, drafts: bool, paused: bool| {
            let st = Settings { drafts, paused, ..Settings::default() };
            host.handle(serde_json::from_str(r#"{"id": 1, "draft": ""}"#).unwrap(), st)["drafts"].clone()
        };
        assert_eq!(ask(&mut host, true, false), true);
        assert_eq!(ask(&mut host, false, false), false);
        assert_eq!(ask(&mut host, true, true), false);
    }
}
