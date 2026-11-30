//! Dev tool (Windows): read a window the way Tells does, without it being
//! in front. `readwin <title substring> [shot|tree] [times]` prints each
//! paragraph read (to stdout only), its word count, and the line rects of
//! its first word. `shot` reads it by screenshot + OCR instead (the window
//! must be visible); `tree` reads its documents from their element tree
//! from the first read. `times` reads it that many times in a row.
//! TEXT_OUT=<file> writes each paragraph's full text there instead of a
//! preview (for comparing reads across machines); with TEXT_JSON=1, one
//! JSON string per paragraph, the `judge` example's input.
#[cfg(windows)]
fn main() {
    use slop_platform::windows::{win, WinTextSource};
    use slop_platform::TextSource;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

    let mut a = std::env::args().skip(1);
    let want = a.next().expect("title substring");
    let mode = a.next().unwrap_or_default();
    let times: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let text_out = std::env::var_os("TEXT_OUT");
    // One JSON string per paragraph (the `judge` example's input).
    let json = std::env::var_os("TEXT_JSON").is_some();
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

    struct Find {
        want: String,
        found: Option<u32>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        let f = &mut *(lp.0 as *mut Find);
        if IsWindowVisible(h).as_bool() && win::window_title(h).contains(&f.want) {
            f.found = Some(win::hwnd_id(h));
            return false.into();
        }
        true.into()
    }
    let mut f = Find { want, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    let Some(id) = f.found else {
        eprintln!("no window with that title");
        std::process::exit(1);
    };
    let mut src = WinTextSource::new();
    src.pin_window(id);
    match mode.as_str() {
        "shot" => src.set_forced(Some(true)),
        "tree" => src.read_documents_by_tree(),
        _ => {}
    }
    let mut dump = String::new();
    for run in 0..times {
        // Each read walks again, as after a scroll.
        src.invalidate();
        let t = std::time::Instant::now();
        let snaps = src.snapshots();
        let read_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = std::time::Instant::now();
        let mut n_rects = 0;
        for s in &snaps {
            let text = s.text.expose();
            n_rects += src
                .rects_for(s.target, 0..text.encode_utf16().count(), text)
                .len();
        }
        println!(
            "== read {run}: {} paragraphs in {read_ms:.0} ms (+{:.0} ms for {n_rects} line rects), stats {:?}",
            snaps.len(),
            t.elapsed().as_secs_f64() * 1000.0,
            src.stats
        );
        if run + 1 < times {
            continue;
        }
        for s in &snaps {
            let text = s.text.expose();
            let words = text.split_whitespace().count();
            if text_out.is_some() {
                if json {
                    dump.push_str(&json_str(&text[s.visible.clone()]));
                    dump.push('\n');
                } else {
                    dump.push_str(&format!("[{words}w] {text}\n\n"));
                }
                println!("[{words:3}w]");
                continue;
            }
            let first = text.split_whitespace().next().unwrap_or("");
            let start16 = text[..text.find(first).unwrap_or(0)].encode_utf16().count();
            let n16 = first.encode_utf16().count();
            let rects = src.rects_for(s.target, start16..start16 + n16, first);
            let preview: String = text.chars().take(70).collect();
            println!("[{words:3}w] {preview:?}");
            let all = src.rects_for(s.target, 0..text.encode_utf16().count(), text);
            println!("        whole paragraph: {} line rects", all.len());
            for (r, _) in rects {
                println!(
                    "        first word at {:.0},{:.0} {:.0}x{:.0}",
                    r.x, r.y, r.w, r.h
                );
            }
        }
    }
    if let Some(p) = text_out {
        std::fs::write(&p, dump).expect("write TEXT_OUT");
    }
}

#[cfg(not(windows))]
fn main() {}
