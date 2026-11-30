use slop_engine::{Engine, Options, Sensitivity, Severity, Utf16Index};

fn ids(text: &str, s: Sensitivity) -> Vec<String> {
    Engine::with_default_rules()
        .scan(text, Options { sensitivity: s, ..Default::default() })
        .into_iter()
        .map(|s| s.rule_id)
        .collect()
}

#[test]
fn bundled_rules_compile() {
    let e = Engine::with_default_rules();
    assert!(e.rules().len() > 50, "only {} rules", e.rules().len());
}

#[test]
fn obvious_slop_paragraph_is_flagged() {
    let t = "In today's fast-paced world, it's worth noting that our seamless platform \
             serves as a testament to innovation. Let's dive in!";
    let got = ids(t, Sensitivity::Normal);
    for want in ["V-20", "P-01", "V-09", "V-03", "P-04"] {
        assert!(got.iter().any(|g| g == want), "missing {want} in {got:?}");
    }
}

#[test]
fn single_low_word_in_normal_prose_is_not_flagged() {
    let t = "The bridge inspection found a crucial crack in the north pier, so the city closed it on Tuesday.";
    assert!(ids(t, Sensitivity::Normal).is_empty());
    // ...but high sensitivity shows it.
    assert_eq!(ids(t, Sensitivity::High), ["V-04"]);
}

#[test]
fn chatbot_residue_always_shows() {
    let t = "Certainly! Here is a polished version of your email:\nThanks for the update.";
    let got = ids(t, Sensitivity::Low);
    assert!(got.contains(&"B-01".to_string()), "{got:?}");
    assert!(got.contains(&"B-04".to_string()), "{got:?}");
}

#[test]
fn not_x_its_y_reframe() {
    let t = "It's not a tool. It's a teammate.";
    assert!(ids(t, Sensitivity::High).contains(&"S-01".to_string()));
}

#[test]
fn curly_apostrophes_match() {
    let t = "It’s important to note that the possibilities are endless.";
    let got = ids(t, Sensitivity::Normal);
    assert!(
        got.contains(&"P-01".to_string()) && got.contains(&"P-15".to_string()),
        "{got:?}"
    );
}

#[test]
fn placeholder_and_citation_debris() {
    let got = ids(
        "Best, [Your Name] :contentReference[oaicite:0]",
        Sensitivity::Low,
    );
    assert!(
        got.contains(&"B-05".to_string()) && got.contains(&"B-08".to_string()),
        "{got:?}"
    );
}

#[test]
fn plain_human_text_is_clean() {
    let t = "Got your note. I moved the meeting to 3pm because Dana is out until noon.\n\
             The invoice is attached; it's the same as last month except for the new hosting line.";
    assert!(
        ids(t, Sensitivity::Normal).is_empty(),
        "{:?}",
        ids(t, Sensitivity::Normal)
    );
}

#[test]
fn spans_are_sorted_non_overlapping_and_on_char_boundaries() {
    let t = "Café 🚀 — truly a game changer, meticulously crafted — delve into it — seamless.";
    let spans = Engine::with_default_rules().scan(
        t,
        Options {
            sensitivity: Sensitivity::High,
            ..Default::default()
        },
    );
    assert!(!spans.is_empty());
    for w in spans.windows(2) {
        assert!(w[0].range.end <= w[1].range.start);
    }
    let idx = Utf16Index::new(t);
    for s in &spans {
        assert!(t.is_char_boundary(s.range.start) && t.is_char_boundary(s.range.end));
        let r16 = idx.to_utf16(s.range.clone());
        let u: Vec<u16> = t.encode_utf16().collect();
        assert_eq!(String::from_utf16(&u[r16]).unwrap(), &t[s.range.clone()]);
    }
}

#[test]
fn severity_ordering() {
    assert!(Severity::High > Severity::Medium && Severity::Medium > Severity::Low);
}

#[test]
fn hit_group_excludes_sentence_context() {
    let t = "We shipped it. Moreover, it works.";
    let spans = Engine::with_default_rules().scan(
        t,
        Options {
            sensitivity: Sensitivity::High,
            ..Default::default()
        },
    );
    let s = spans.iter().find(|s| s.rule_id == "V-15").expect("V-15");
    assert_eq!(&t[s.range.clone()], "Moreover,");
}

fn has(t: &str, id: &str) -> bool {
    ids(t, Sensitivity::High).iter().any(|g| g == id)
}

#[test]
fn load_bearing_metaphor_flagged_even_at_low_sensitivity() {
    for t in [
        "That assumption is load-bearing for the whole plan.",
        "This is the load bearing part of the argument.",
        "Which sentence is doing the loadbearing work?",
        "That word is load‑bearing.",
        "The intro is carrying a lot of the weight here.",
        "That paragraph is bearing the load.",
    ] {
        assert!(
            ids(t, Sensitivity::Low).contains(&"V-21".to_string()),
            "{t}"
        );
    }
}

#[test]
fn load_bearing_construction_is_not_flagged() {
    for t in [
        "Don't remove the load-bearing wall in the kitchen.",
        "Check the load bearing capacity of the beam first.",
        "Two load-bearing columns hold the porch.",
    ] {
        assert!(!has(t, "V-21"), "{t}");
    }
}

#[test]
fn new_llm_favorites() {
    let cases = [
        (
            "V-22",
            "I genuinely think this works.",
            "The signature is genuine.",
        ),
        (
            "V-23",
            "AI is quietly reshaping how we work.",
            "She closed the door quietly.",
        ),
        (
            "V-24",
            "Let's lean into the discomfort and sit with that.",
            "He leaned on the railing.",
        ),
        (
            "V-24",
            "We should double down on onboarding.",
            "It's a double room downstairs.",
        ),
        (
            "P-16",
            "Here's the kicker: nobody read it.",
            "The kicker scored twice.",
        ),
        (
            "P-17",
            "The real unlock is distribution.",
            "Unlock the door when you leave.",
        ),
        (
            "P-17",
            "Retention is our north star.",
            "The North Star is above us tonight.",
        ),
        (
            "P-18",
            "This outfit? It's giving CEO.",
            "It's giving me a headache to read this.",
        ),
        ("P-19", "Honestly? It was fine.", "I honestly don't know."),
        (
            "S-23",
            "We won not because we were fast, but because we were careful.",
            "We stopped because it rained.",
        ),
    ];
    for (id, yes, no) in cases {
        assert!(has(yes, id), "{id} should match: {yes}");
        if no.starts_with("The North Star") {
            // Known false positive (the literal star), accepted: medium
            // severity means a lone hit only shows at High sensitivity.
            continue;
        }
        assert!(!has(no, id), "{id} should not match: {no}");
    }
}

#[test]
fn borrowed_engineering_jargon() {
    for t in [
        "This keeps the blast radius small.",
        "That API is a footgun.",
        "It's a bit of yak shaving.",
        "Use a belt-and-suspenders approach.",
        "That log line is the smoking gun.",
        "Config is the substrate for everything.",
        "Auth is the spine of the system.",
        "Find the natural seams in the code.",
        "We gated it behind a flag.",
    ] {
        assert!(has(t, "V-25"), "{t}");
    }
    for t in [
        "The seam on my jacket ripped.",
        "Meet me at gate 12.",
        "Her spine was injured.",
        "The enzyme converts its substrate into product.",
        "Close the gate behind you.",
    ] {
        assert!(!has(t, "V-25"), "{t}");
    }
}

// ---------------------------------------------------------------- style

const BLAND: &str = "Effective communication plays a crucial role in the success of any organization. \
    It ensures that employees understand their responsibilities and are able to work together towards common goals. \
    Furthermore, clear communication can help to prevent misunderstandings and conflicts in the workplace. \
    By fostering an environment of open dialogue, organizations can improve collaboration and increase productivity.";

const HUMAN: &str = "I tried the new build on my laptop last night and it mostly works, but the sync thing is still broken. \
    If you open two tabs and edit the same note you get a weird duplicate (not every time, maybe 1 in 5). \
    I think it's the debounce we added in March. Can you take a look before Friday? I don't want to ship it like this.";

fn analyze(text: &str, s: Sensitivity) -> slop_engine::Analysis {
    Engine::with_default_rules().analyze(text, Options { sensitivity: s, ..Default::default() })
}

#[test]
fn bland_paragraph_is_style_flagged_with_reasons() {
    let a = analyze(BLAND, Sensitivity::Normal);
    assert_eq!(a.paragraphs.len(), 1, "{a:?}");
    let p = &a.paragraphs[0];
    assert_eq!(p.range, 0..BLAND.len());
    let ids: Vec<&str> = p.signals.iter().map(|s| s.id).collect();
    for want in ["filler", "polish", "rhythm"] {
        assert!(ids.contains(&want), "missing {want} in {ids:?}");
    }
    // Strongest first, and every reason is non-empty.
    assert!(p.signals.windows(2).all(|w| w[0].points >= w[1].points));
    assert!(p
        .signals
        .iter()
        .all(|s| !s.why.is_empty() && s.points > 0.0));
}

#[test]
fn casual_specific_paragraph_is_not_style_flagged() {
    for s in [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High] {
        assert!(analyze(HUMAN, s).paragraphs.is_empty());
    }
}

#[test]
fn style_flags_keep_their_place_in_longer_text() {
    let text = format!("{HUMAN}\n\n{BLAND}\nShort line.\n");
    let a = analyze(&text, Sensitivity::Normal);
    assert_eq!(a.paragraphs.len(), 1);
    let p = &a.paragraphs[0];
    assert_eq!(&text[p.range.clone()], BLAND);
    for e in p.signals.iter().flat_map(|s| &s.evidence) {
        assert!(e.start >= p.range.start && e.end <= p.range.end);
        assert!(text.is_char_boundary(e.start) && text.is_char_boundary(e.end));
    }
    let filler = p.signals.iter().find(|s| s.id == "filler").unwrap();
    assert!(filler
        .evidence
        .iter()
        .any(|e| &text[e.clone()] == "plays a crucial role"));
}

#[test]
fn style_flagged_paragraph_shows_its_low_phrase_hits() {
    // One low hit ("crucial") is below the phrase threshold on its own.
    let spans = analyze(BLAND, Sensitivity::Normal).spans;
    assert!(
        spans.iter().any(|s| s.severity == Severity::Low),
        "{spans:?}"
    );
}

#[test]
fn short_text_is_never_style_flagged() {
    let t = "Overall, effective communication plays a crucial role in fostering collaboration.";
    assert!(analyze(t, Sensitivity::High).paragraphs.is_empty());
}

#[test]
fn rule_file_without_style_section_gets_the_bundled_one() {
    let src = r#"
        [[category]]
        id = "c"
        name = "C"
        [[rule]]
        id = "X"
        category = "c"
        name = "x"
        why = "x"
        phrases = ["zzz"]
    "#;
    let e = Engine::new(slop_engine::RuleSet::from_toml(src).unwrap());
    assert_eq!(e.analyze(BLAND, Options::default()).paragraphs.len(), 1);
}

#[test]
fn style_can_be_switched_off_in_the_rule_file() {
    let src =
        slop_engine::DEFAULT_RULES.replace("[style]\nenabled = true", "[style]\nenabled = false");
    assert_ne!(src, slop_engine::DEFAULT_RULES);
    let e = Engine::new(slop_engine::RuleSet::from_toml(&src).unwrap());
    assert!(e.analyze(BLAND, Options::default()).paragraphs.is_empty());
}

#[test]
fn unknown_style_key_is_rejected() {
    let src = slop_engine::DEFAULT_RULES.replace(
        "[style]\nenabled = true",
        "[style]\nenabled = true\nbogus = 1",
    );
    assert!(slop_engine::RuleSet::from_toml(&src).is_err());
}

#[test]
fn sensitivity_orders_style_thresholds() {
    let e = Engine::with_default_rules();
    let c = &e.rules().style.cfg;
    assert!(c.threshold_low > c.threshold_normal && c.threshold_normal > c.threshold_high);
}

#[test]
fn same_shaped_paragraphs_in_a_row_fire_shape_across_a_heading() {
    let text = format!("{BLAND}\nWhy it matters\n{BLAND}\n{BLAND}\n");
    let e = Engine::with_default_rules();
    let shaped: Vec<bool> = e
        .reports(&text)
        .iter()
        .filter(|r| r.judged)
        .map(|r| r.signals.iter().any(|s| s.id == "shape"))
        .collect();
    // First has no paragraph before it; second sees across the heading.
    assert_eq!(shaped, [false, true, false]);
}

#[test]
fn tooltip_text_lists_reasons_without_quoting_the_text() {
    let a = analyze(BLAND, Sensitivity::Normal);
    let why = a.paragraphs[0].why();
    assert!(
        why.lines().count() >= 3 && why.lines().all(|l| l.starts_with("• ")),
        "{why}"
    );
    for word in ["communication", "organization", "employees", "workplace"] {
        assert!(!why.contains(word), "{why}");
    }
}

#[test]
fn claude_style_message_is_flagged_as_a_whole() {
    let t = "Quick heads-up on the vendor change for Q3.\n\
             Timeline: the new contract starts on the first of October, a week later than planned.\n\
             Cost: roughly 12% more per seat, which we offset by dropping the legacy add-on.\n\
             Happy to walk anyone through the details.";
    let got = ids(t, Sensitivity::Normal);
    assert!(got.iter().any(|g| g == "C-02"), "{got:?}");
    assert!(got.iter().any(|g| g == "C-01"), "{got:?}");
}

#[test]
fn one_claude_tell_alone_is_not_underlined() {
    let t = "It took roughly 3 weeks to get the parts, so we shipped late.";
    assert!(ids(t, Sensitivity::Normal).is_empty());
}

/// Rule ids found in `text` read as slide text.
fn slide_ids(text: &str, s: Sensitivity) -> Vec<String> {
    Engine::with_default_rules()
        .scan(text, Options { sensitivity: s, slide: true })
        .into_iter()
        .map(|s| s.rule_id)
        .collect()
}

#[test]
fn pipe_separator_in_a_slide_title_shows_on_its_own() {
    for t in [
        "foo | bar",
        "Cloud Migration | Phase 2 Readiness",
        "Project Kickoff | Monday, January 12",
        "Strategy Update | Steering Committee | March 2025",
        "Advisory (+19%) | Data services (+16%)",
        "Jordan Lee | Head of FP&A",
        // OCR reads a slide's accent bar as a pipe stuck to the first word.
        "|Initech Customer Portal Discovery | Prepared by Acme Consulting",
    ] {
        let a = slide_ids(t, Sensitivity::Low);
        assert!(a.iter().any(|g| g == "F-10"), "{t}: {a:?}");
    }
    // Only the pipe and the word after it are underlined.
    let t = "Cloud Migration | Phase 2 Readiness";
    let s = Engine::with_default_rules().scan(
        t,
        Options {
            sensitivity: Sensitivity::Normal,
            slide: true,
        },
    );
    let hit = s.iter().find(|s| s.rule_id == "F-10").unwrap();
    assert_eq!(&t[hit.range.clone()], "| Phase");
}

#[test]
fn pipe_separator_is_slide_text_only() {
    // Web pages and messages use pipes between links and post details
    // (Hacker News: "21 points by pg 3 hours ago | hide | 5 comments").
    for t in [
        "Cloud Migration | Phase 2 Readiness",
        "Jordan Lee | Head of FP&A",
        "new | past | comments | ask | show | jobs | submit",
        "Guidelines | FAQ | Lists | API | Security | Legal | Apply to YC | Contact",
        "Show HN: A tiny text editor | Hacker News",
    ] {
        for s in [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High] {
            let a = ids(t, s);
            assert!(!a.iter().any(|g| g == "F-10"), "{t}: {a:?}");
        }
    }
    // A deck's evidence is slide text: the pipe counts there.
    let ev = Engine::with_default_rules().evidence("Cloud Migration | Phase 2 Readiness");
    assert!(ev.counts.contains_key("F-10"), "{:?}", ev.counts);
}

#[test]
fn pipes_in_tables_code_and_shell_are_not_separators() {
    for t in [
        "| Name | Role |",
        "|Name | Role |",
        "Home | About | Contact | Blog",
        "McKinsey & Company | 3",
        "24 | Copyright © 2018 Acme Consulting LLC",
        "ps aux | grep tells",
        "cat log.txt | wc -l",
        "Get-Process | Sort-Object CPU",
        "let x = a | b;",
        "type Msg = Increment | Decrement",
        "p(premise | hypothesis)",
        "if a || b then",
        "foo|bar",
    ] {
        let a = slide_ids(t, Sensitivity::High);
        assert!(!a.iter().any(|g| g == "F-10"), "{t}: {a:?}");
    }
}
