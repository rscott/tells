//! Dev tool: `linerects <bundle id>` prints the line rects Tells would
//! underline for each paragraph of an app's front window (geometry only),
//! flagging rects that overlap on the same line.
#[cfg(target_os = "macos")]
fn main() {
    use slop_platform::TextSource;
    let bid = std::env::args().nth(1).expect("bundle id");
    let out = std::process::Command::new("pgrep").args(["-n", "-f", &bid]).output().unwrap();
    let pid: i32 = match std::env::var("PID") {
        Ok(p) => p.parse().unwrap(),
        Err(_) => String::from_utf8_lossy(&out.stdout).trim().parse().expect("pid"),
    };
    let mut src = slop_platform::macos::capture::MacTextSource::new();
    src.set_app(pid, &bid);
    let _ = src.snapshots();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let snaps = src.snapshots();
    for s in &snaps {
        let t = s.text.expose();
        let region = &t[s.visible.clone()];
        let base = t[..s.visible.start].encode_utf16().count();
        let n = region.encode_utf16().count();
        let rs = src.rects_for(s.target, base..base + n, region);
        let mut dup = false;
        for (i, a) in rs.iter().enumerate() {
            for b in &rs[i + 1..] {
                let ov_v = a.0.max_y().min(b.0.max_y()) - a.0.y.max(b.0.y);
                let ov_h = a.0.max_x().min(b.0.max_x()) - a.0.x.max(b.0.x);
                if ov_v > 0.0 && ov_h > -1.0 {
                    dup = true;
                }
            }
        }
        println!("[{}] words={} lines={}{}", s.target, region.split_whitespace().count(), rs.len(), if dup { " OVERLAP" } else { "" });
        for (r, _) in &rs {
            println!("    {:.1},{:.1} {:.1}x{:.1}", r.x, r.y, r.w, r.h);
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn main() {}
