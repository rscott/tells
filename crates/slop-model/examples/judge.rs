//! Dev tool: judge paragraphs the way the app judges text read through
//! accessibility (each paragraph on its own: cut into chunks, chunk scores
//! averaged by words, part marks when the whole doesn't flag), to compare
//! what two machines read.
//!
//!     judge <model-dir> [low|normal|high] < paragraphs.jsonl
//!
//! Input: one JSON string per line (a paragraph's text, lines split by
//! "\n"). Output, one line per input: index, words, p, verdict
//! (whole / part:N / none / skip), a hash of the text, and the text's
//! first words.
use std::io::BufRead;

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().expect("usage: judge <model-dir> [low|normal|high]");
    let sens = a.next().unwrap_or_else(|| "normal".into());
    let m = slop_model::SlideModel::load_kind(std::path::Path::new(&dir), "message")
        .or_else(|_| slop_model::SlideModel::load(std::path::Path::new(&dir)))
        .expect("model");
    let th = match sens.as_str() {
        "low" => m.thresholds.low,
        "high" => m.thresholds.high,
        _ => m.thresholds.normal,
    };
    eprintln!("head {} threshold {th}", m.kind());
    for (i, line) in std::io::stdin().lock().lines().enumerate() {
        let Ok(line) = line else { break };
        let Ok(text) = serde_json::from_str::<String>(&line) else {
            continue;
        };
        let view: Vec<(&str, bool)> = text.split('\n').map(|l| (l, true)).collect();
        let mut one = slop_engine::passage::Memory::default();
        let id = one.observe(&view);
        let whole = one.text(id);
        let n = whole.split_whitespace().count();
        let hash = slop_engine::passage::fingerprint(&whole);
        let head: String = whole.split_whitespace().take(8).collect::<Vec<_>>().join(" ");
        if n < slop_engine::SLIDE_MIN_WORDS as usize || !slop_model::is_prose(&whole) {
            println!("{i}\t{n}\t-\tskip\t{hash:016x}\t{head}");
            continue;
        }
        let (mut sum, mut w, mut hot) = (0.0f64, 0usize, 0usize);
        for c in one.chunks(id) {
            let Ok(mg) = m.margin(&c) else { continue };
            let cw = c.split_whitespace().count();
            sum += mg as f64 * cw as f64;
            w += cw;
            if 1.0 / (1.0 + (-mg).exp()) >= th {
                hot += 1;
            }
        }
        let p = (1.0 / (1.0 + (-sum / w.max(1) as f64).exp())) as f32;
        let v = if p >= th {
            "whole".to_string()
        } else if hot > 0 {
            format!("part:{hot}")
        } else {
            "none".into()
        };
        println!("{i}\t{n}\t{p:.4}\t{v}\t{hash:016x}\t{head}");
    }
}
