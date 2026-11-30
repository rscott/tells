use slop_engine::{Engine, Options, RuleSet, Sensitivity};

const RULES: &str = r#"
[[category]]
id = "c"
name = "C"

[[rule]]
id = "A"
category = "c"
name = "a"
why = "a"
block_only = true
phrases = ["roughly"]

[[rule]]
id = "B"
category = "c"
name = "b"
why = "b"
block_only = true
phrases = ["heads up"]

[block]
reach = 2
style_weight = 0.0
threshold_low = 5.0
threshold_normal = 2.0
threshold_high = 1.0
weights = { "A" = 1.5, "B" = 1.5 }
"#;

fn spans(text: &str, s: Sensitivity) -> Vec<String> {
    let e = Engine::new(RuleSet::from_toml(RULES).unwrap());
    e.analyze(text, Options { sensitivity: s, ..Default::default() })
        .spans
        .into_iter()
        .map(|h| h.rule_id)
        .collect()
}

#[test]
fn one_weak_tell_alone_shows_nothing_at_normal() {
    assert!(spans("It took roughly a week.", Sensitivity::Normal).is_empty());
    // 1.5 * ln 2 = 1.04 passes the high threshold.
    assert_eq!(spans("It took roughly a week.", Sensitivity::High), ["A"]);
}

#[test]
fn tells_on_nearby_lines_add_up() {
    let text = "Heads up on the launch.\nIt slipped roughly a week.\n";
    assert_eq!(spans(text, Sensitivity::Normal), ["B", "A"]);
    assert!(spans(text, Sensitivity::Low).is_empty());
}

#[test]
fn lines_out_of_reach_do_not_add_up() {
    let text = "Heads up on the launch.\nx\ny\nz\nIt slipped roughly a week.\n";
    assert!(spans(text, Sensitivity::Normal).is_empty());
}

#[test]
fn block_only_hits_add_no_line_points() {
    let e = Engine::new(RuleSet::from_toml(RULES).unwrap());
    let r = e.reports("Heads up, roughly done.");
    assert_eq!(r[0].phrase_points, 0);
    assert!((r[0].block_score - 3.0 * 2f32.ln()).abs() < 1e-4);
}

const DECK_RULES: &str = r#"
[[category]]
id = "c"
name = "C"

[[rule]]
id = "A"
category = "c"
name = "a"
why = "a"
block_only = true
phrases = ["untested"]

[deck]
style_weight = 0.0
threshold_low = 3.0
threshold_normal = 1.9
threshold_high = 1.0
weights = { "A" = 1.0 }
"#;

#[test]
fn deck_evidence_adds_up_across_slides() {
    let e = Engine::new(RuleSet::from_toml(DECK_RULES).unwrap());
    let mut ev = e.evidence("This is untested.");
    assert!(e.deck_score(&ev).unwrap() < 1.9);
    for slide in ["Still untested.", "Untested as well.", "Also untested."] {
        ev.merge(&e.evidence(slide));
    }
    // Six hits across five slides: ln(1 + 6) = 1.95 passes normal (1.9).
    ev.merge(&e.evidence("Untested again, and untested."));
    let score = e.deck_score(&ev).unwrap();
    assert!(
        score >= e.deck_threshold(Sensitivity::Normal).unwrap(),
        "{score}"
    );
    let opts = Options {
        sensitivity: Sensitivity::Normal,
        ..Default::default()
    };
    assert!(e.analyze("This is untested.", opts).spans.is_empty());
    assert_eq!(e.analyze_in("This is untested.", opts, true).spans.len(), 1);
}

#[test]
fn slide_scores_on_its_own() {
    let src = r#"
[[category]]
id = "c"
name = "C"

[[rule]]
id = "D-03"
category = "c"
name = "Provenance hedge"
block_only = true
why = "w"
patterns = ['\buntested\b']

[slide]
threshold_low = 1.5
threshold_normal = 1.0
threshold_high = 0.5
weights = { "D-03" = 1.0 }
"#;
    let e = Engine::new(RuleSet::from_toml(src).unwrap());
    assert!(e.deck_score(&e.evidence("untested")).is_none());
    // Two hits on one slide: ln 3 = 1.10 passes normal, not low.
    let slide = "The new login flow is untested, and the vendor connector is untested as well for now.";
    let s = e.slide_score(&e.evidence(slide)).unwrap();
    assert!(s >= e.slide_threshold(Sensitivity::Normal).unwrap(), "{s}");
    assert!(s < e.slide_threshold(Sensitivity::Low).unwrap(), "{s}");
}

#[test]
fn shape_features_of_a_slide() {
    use slop_engine::shape_features;
    let s = "Rollout plan: what changes in Q3\nOwner: Dana\nDate: 12 May\nRisk: vendor delay";
    let f = shape_features(s);
    assert!(f.contains(&"SH-04"), "{f:?}");
    assert!(f.contains(&"SH-01"), "{f:?}");
    assert!(f.contains(&"SH-03"), "{f:?}");
    assert!(!f.contains(&"SH-05"), "{f:?}");
    assert!(shape_features("Just a title").is_empty());
}

#[test]
fn short_slides_never_score() {
    let e = Engine::new(RuleSet::from_toml(slop_engine::DEFAULT_RULES).unwrap());
    let ev = e.evidence("Roughly 40% untested.");
    assert_eq!(e.slide_score(&ev), Some(0.0));
}
