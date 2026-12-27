//! Dev tool: read an app's front window the way Tells does, without it
//! being frontmost. `readapp <bundle id> [passes]` prints each paragraph
//! read (to stdout only) and the web deck key. `READAPP_JSON=1` prints one
//! JSON string per paragraph; `READAPP_OCR=1` reads by screenshot + OCR
//! (copy tells-ocr next to readapp first).
#[cfg(target_os = "macos")]
fn main() {
    use slop_platform::TextSource;
    let mut a = std::env::args().skip(1);
    let bid = a.next().expect("bundle id");
    let passes: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(2);
    let out = std::process::Command::new("pgrep")
        .args(["-n", "-f", &bid])
        .output()
        .unwrap();
    let pid: i32 = match std::env::var("PID") {
        Ok(p) => p.parse().unwrap(),
        Err(_) => String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("pid"),
    };
    let mut src = slop_platform::macos::capture::MacTextSource::new();
    src.set_app(pid, &bid);
    if std::env::var_os("READAPP_OCR").is_some() {
        // Read by screenshot + OCR, as the app does for slow apps (needs
        // tells-ocr next to this binary).
        src.set_forced(Some(true));
    }
    for i in 0..passes {
        let t = std::time::Instant::now();
        let snaps = src.snapshots();
        eprintln!(
            "pass {i}: {} paragraphs in {:?}, deck={:?}, stats={:?}",
            snaps.len(),
            t.elapsed(),
            src.web_deck(),
            src.stats
        );
        if i + 1 == passes && std::env::var_os("READAPP_JSON").is_some() {
            // One JSON string per paragraph, for the `judge` example.
            for s in &snaps {
                let t = &s.text.expose()[s.visible.clone()];
                println!("{}", json_str(t));
            }
        } else if i + 1 == passes {
            for s in &snaps {
                let t = s.text.expose();
                let r = src.rects_for(s.target, 0..t.encode_utf16().count().min(4), "");
                println!(
                    "[{}] @{:?} {}",
                    s.target,
                    r.first().map(|x| (x.0.x as i32, x.0.y as i32)),
                    t.replace('\n', " ⏎ ")
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(800));
    }
}
#[cfg(target_os = "macos")]
fn json_str(t: &str) -> String {
    let mut o = String::from("\"");
    for c in t.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
#[cfg(not(target_os = "macos"))]
fn main() {}
