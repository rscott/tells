//! Score slide text files with the local slide model (probabilities only).
//!
//!     slide-score <model-dir> FILE...
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: slide-score <model-dir> FILE...");
        std::process::exit(2);
    };
    let t = Instant::now();
    let m = match slop_model::SlideModel::load(std::path::Path::new(&dir)) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("slide-score: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "loaded in {:.0} ms; thresholds {:?}",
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
