//! `slop [--sensitivity low|normal|high] [--rules FILE] [FILE]`
//! Reads FILE (or stdin), prints each flagged span and each paragraph
//! flagged for its style. For tuning rules.
//!
//! `slop stats [--rules FILE] FILE...` prints one tab-separated row of
//! measurements per judged paragraph (numbers only, no text), for
//! calibrating the `[style]` weights. See scripts/calibrate.
//!
//! `slop hits [--rules FILE] FILE...` prints one tab-separated row per
//! paragraph: word count, style score, phrase points, the ids of every rule
//! that matched, and whether the paragraph shows any mark (an underline or
//! a style bar) at low, normal and high sensitivity, and the whole-message
//! score of the lines around it, and the whole-file deck score (`[deck]`;
//! the same on every row of a file, 0 without that section). No text. For
//! scripts/eval.

use slop_engine::{Engine, Options, RuleSet, Sensitivity};
use std::io::Read;

fn main() {
    let mut args = std::env::args().skip(1);
    let mut opts = Options::default();
    let mut rules_path = None;
    let mut inputs: Vec<String> = Vec::new();
    let mut stats = false;
    let mut hits = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "stats" if inputs.is_empty() && !stats && !hits => stats = true,
            "hits" if inputs.is_empty() && !stats && !hits => hits = true,
            "--sensitivity" | "-s" => {
                opts.sensitivity = match args.next().as_deref() {
                    Some("low") => Sensitivity::Low,
                    Some("high") => Sensitivity::High,
                    _ => Sensitivity::Normal,
                }
            }
            "--rules" | "-r" => rules_path = args.next(),
            // Read the text as slide text (slides-only rules run).
            "--slide" => opts.slide = true,
            "-h" | "--help" => {
                eprintln!("usage: slop [--sensitivity low|normal|high] [--slide] [--rules FILE] [FILE]");
                return;
            }
            _ => inputs.push(a),
        }
    }

    let engine = match rules_path {
        Some(p) => {
            let src = std::fs::read_to_string(&p).unwrap_or_else(|e| die(&format!("{p}: {e}")));
            Engine::new(RuleSet::from_toml(&src).unwrap_or_else(|e| die(&e.to_string())))
        }
        None => Engine::with_default_rules(),
    };

    if stats {
        dump_stats(&engine, &inputs);
        return;
    }
    if hits {
        dump_hits(&engine, &inputs, opts.slide);
        return;
    }

    let text = match inputs.first() {
        Some(p) => std::fs::read_to_string(p).unwrap_or_else(|e| die(&format!("{p}: {e}"))),
        None => {
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .unwrap_or_else(|e| die(&e.to_string()));
            s
        }
    };

    let analysis = engine.analyze(&text, opts);
    let spans = &analysis.spans;
    for s in spans {
        let line = text[..s.range.start].matches('\n').count() + 1;
        println!(
            "{line:>4}  {:<6} {:?}  \"{}\"  [{}] {}",
            s.rule_id,
            s.severity,
            &text[s.range.clone()],
            s.name,
            s.why
        );
    }
    for p in &analysis.paragraphs {
        let line = text[..p.range.start].matches('\n').count() + 1;
        let why: Vec<String> = p
            .signals
            .iter()
            .map(|s| format!("{} (+{:.1})", s.why, s.points))
            .collect();
        println!("{line:>4}  STYLE  score {:.1}: {}", p.score, why.join("; "));
    }
    eprintln!(
        "{} spans, {} style-flagged paragraphs, {} rules loaded",
        spans.len(),
        analysis.paragraphs.len(),
        engine.rules().len()
    );
}

/// One row per paragraph long enough to judge: file, paragraph number,
/// phrase points, raw measurements, each signal's points, total score.
fn dump_stats(engine: &Engine, inputs: &[String]) {
    const SIGNALS: &[&str] = &[
        "rhythm",
        "sentence_length",
        "triads",
        "em_dashes",
        "connectors",
        "closer",
        "participles",
        "filler",
        "abstract_nouns",
        "long_words",
        "gerunds",
        "pairs",
        "no_specifics",
        "polish",
        "shape",
        "phrases",
    ];
    let mut header = false;
    for path in inputs {
        let Ok(text) = std::fs::read_to_string(path) else {
            eprintln!("slop: skipping unreadable {path}");
            continue;
        };
        for (i, r) in engine.reports(&text).iter().enumerate() {
            let Some(st) = &r.stats else { continue };
            let fields = st.fields();
            if !header {
                header = true;
                let mut cols = vec!["file".to_string(), "para".into(), "phrase_points".into()];
                cols.extend(fields.iter().map(|(n, _)| n.to_string()));
                cols.extend(SIGNALS.iter().map(|s| format!("sig_{s}")));
                cols.push("score".into());
                println!("{}", cols.join("\t"));
            }
            let mut row = vec![path.clone(), i.to_string(), r.phrase_points.to_string()];
            row.extend(fields.iter().map(|(_, v)| format!("{v:.3}")));
            for id in SIGNALS {
                let pts: f32 = r
                    .signals
                    .iter()
                    .filter(|s| s.id == *id)
                    .map(|s| s.points)
                    .sum();
                row.push(format!("{pts:.3}"));
            }
            row.push(format!("{:.3}", r.score));
            println!("{}", row.join("\t"));
        }
    }
}

/// One row per non-blank paragraph: what matched and whether the app
/// would mark it at each sensitivity.
fn dump_hits(engine: &Engine, inputs: &[String], slide: bool) {
    println!("file\tpara\twords\tjudged\tscore\tphrase_points\trules\tmarked_low\tmarked_normal\tmarked_high\tblock_score\tdeck_score\tslide_score\tshapes");
    let levels = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High];
    for path in inputs {
        let Ok(text) = std::fs::read_to_string(path) else {
            eprintln!("slop: skipping unreadable {path}");
            continue;
        };
        let analyses: Vec<_> = levels
            .iter()
            .map(|&s| engine.analyze(&text, Options { sensitivity: s, slide }))
            .collect();
        let ev = engine.evidence(&text);
        let deck = engine.deck_score(&ev).unwrap_or(0.0);
        let slide = engine.slide_score(&ev).unwrap_or(0.0);
        // Whole-file shape features, on the first row only (fit_rules adds
        // them per file for [deck] and [slide]).
        let shapes = slop_engine::shape_features(&text).join(",");
        let shapes = if shapes.is_empty() {
            "-".to_string()
        } else {
            shapes
        };
        for (i, r) in engine.reports(&text).iter().enumerate() {
            let inside =
                |a: &std::ops::Range<usize>| a.start >= r.range.start && a.end <= r.range.end;
            let marked: Vec<&str> = analyses
                .iter()
                .map(|a| {
                    let m = a.spans.iter().any(|s| inside(&s.range))
                        || a.paragraphs.iter().any(|p| p.range == r.range);
                    if m {
                        "1"
                    } else {
                        "0"
                    }
                })
                .collect();
            let words = text[r.range.clone()].split_whitespace().count();
            let rules: Vec<&str> = r.hits.iter().map(|h| h.rule_id.as_str()).collect();
            println!(
                "{path}\t{i}\t{words}\t{}\t{:.3}\t{}\t{}\t{}\t{:.3}\t{deck:.3}\t{slide:.3}\t{}",
                r.judged as u8,
                r.score,
                r.phrase_points,
                if rules.is_empty() {
                    "-".to_string()
                } else {
                    rules.join(",")
                },
                marked.join("\t"),
                r.block_score,
                if i == 0 { shapes.as_str() } else { "-" }
            );
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("slop: {msg}");
    std::process::exit(2)
}
