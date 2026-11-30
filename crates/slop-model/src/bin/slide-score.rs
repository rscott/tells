//! Score slide text files with the local slide model (probabilities only).
//!
//!     slide-score [--head slide|message] <model-dir> FILE...
//!
//! Without `--head`, a multi-head model's first head ("message") is used,
//! as the parity scripts expect; the app picks the head by kind.
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let head = if args.peek().map(String::as_str) == Some("--head") {
        args.next();
        args.next()
    } else {
        None
    };
    let Some(dir) = args.next() else {
        eprintln!("usage: slide-score [--head slide|message] <model-dir> FILE...");
        std::process::exit(2);
    };
    let t = Instant::now();
    let dir = std::path::Path::new(&dir);
    let loaded = match &head {
        Some(k) => slop_model::SlideModel::load_kind(dir, k),
        None => slop_model::SlideModel::load(dir),
    };
    let m = match loaded {
        Ok(m) => m,
        Err(e) => {
            eprintln!("slide-score: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "loaded {} head in {:.0} ms; thresholds {:?}",
        m.kind(),
        t.elapsed().as_secs_f64() * 1000.0,
        m.thresholds
    );
    for f in args {
        let Ok(text) = std::fs::read_to_string(&f) else {
            eprintln!("skipping unreadable {f}");
            continue;
        };
        let t = Instant::now();
        match m.score(&text) {
            Ok(p) => println!(
                "{f}\t{p:.4}\thuman pct {:.2}\t{:.0}ms",
                100.0 * m.human_percentile(p),
                t.elapsed().as_secs_f64() * 1000.0
            ),
            Err(e) => eprintln!("{f}: {e}"),
        }
    }
}
