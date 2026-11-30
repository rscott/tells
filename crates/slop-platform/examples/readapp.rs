//! Dev tool: read an app's front window the way Tells does, without it
//! being frontmost. `readapp <bundle id> [passes]` prints each paragraph
//! read (to stdout only) and the web deck key.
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
        if i + 1 == passes {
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
#[cfg(not(target_os = "macos"))]
fn main() {}
