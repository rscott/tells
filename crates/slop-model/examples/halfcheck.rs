//! Compare a model's scores in f32 and f16: `halfcheck <model dir>`.
fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("model dir"));
    let texts = [
        "Thank you for your thoughtful feedback; it's truly invaluable as we navigate this journey together. Moving forward, we'll streamline the intake so your team gets answers within a day.",
        "ok so the build broke again on the arm runner, I think it's the cache key. can you rerun it with the cache off and tell me if it goes green?",
        "By leveraging Azure API Management, we can deliver a seamless and secure experience for every customer, ensuring alignment across stakeholders.",
        "We still haven't seen prod, only the dev host. Ed wants 99.9% and I'd rather not promise more until we do.",
    ];
    let only: Option<bool> = std::env::args().nth(2).map(|a| a == "half");
    for half in [false, true] {
        if only.is_some_and(|o| o != half) {
            continue;
        }
        slop_model::HALF.store(half, std::sync::atomic::Ordering::Relaxed);
        let t = std::time::Instant::now();
        let heads = slop_model::SlideModel::load_heads(&dir).unwrap();
        let m = heads.iter().find(|h| h.kind() == "message").unwrap_or(&heads[0]);
        println!("half={half} load {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
        for s in texts {
            let t = std::time::Instant::now();
            let mg = m.margin(s).unwrap();
            println!("  margin {mg:+.3} ({:.0} ms)", t.elapsed().as_secs_f64() * 1000.0);
        }
    }
}
