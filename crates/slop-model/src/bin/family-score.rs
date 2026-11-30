//! Print the family model's calibrated probabilities for text files, for
//! parity checks against the training code.
//!
//!     family-score <family-model-dir> FILE...
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next() else {
        eprintln!("usage: family-score <family-model-dir> FILE...");
        std::process::exit(2);
    };
    let t = Instant::now();
    let m = match slop_model::family::FamilyModel::load(std::path::Path::new(&dir)) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("family-score: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("loaded in {:.0} ms; families {:?}", t.elapsed().as_secs_f64() * 1000.0, m.families());
    for f in args {
        let text = match std::fs::read_to_string(&f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{f}: {e}");
                continue;
            }
        };
        let t = Instant::now();
        match (m.probs(&text), m.guess(&text)) {
            (Ok(p), Ok(g)) => {
                let p: Vec<String> = p.iter().map(|x| format!("{x:.4}")).collect();
                println!(
                    "{f}\t{}\t{}\t{:.0} ms",
                    p.join("\t"),
                    g.line(),
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            (Err(e), _) | (_, Err(e)) => eprintln!("{f}: {e}"),
        }
    }
}
