//! Score a JSONL sample (`{"text", "head", ...}` per line) with one model
//! and print each margin, for comparing a model with its bf16 copy:
//! `bf16check <model dir> <sample.jsonl> > margins.tsv`.
//! A bf16 copy (`"dtype": "bf16"` in tells.json) loads in bf16, as on the
//! iPhone. Timing goes to stderr.
use std::io::BufRead;

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("model dir"));
    let sample = args.next().expect("sample.jsonl");
    let t = std::time::Instant::now();
    let heads = slop_model::SlideModel::load_heads(&dir).unwrap();
    eprintln!("load {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    for h in &heads {
        let th = h.thresholds;
        eprintln!("head {} low {} normal {} high {}", h.kind(), th.low, th.normal, th.high);
    }
    let file = std::io::BufReader::new(std::fs::File::open(sample).unwrap());
    let (mut n, t) = (0, std::time::Instant::now());
    for line in file.lines() {
        let row: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        let text = row["text"].as_str().unwrap_or_default();
        let want = row["head"].as_str().unwrap_or("message");
        let m = heads.iter().find(|h| h.kind() == want).unwrap_or(&heads[0]);
        println!("{n}\t{}", m.margin(text).unwrap());
        n += 1;
    }
    eprintln!("scored {n} in {:.1} s, {:.1} ms each", t.elapsed().as_secs_f64(), t.elapsed().as_secs_f64() * 1000.0 / n as f64);
}
