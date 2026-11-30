//! Dev tool (Windows): read a window the way Tells does, without it being
//! in front. `readwin <title substring> [shot]` prints each paragraph read
//! (to stdout only), its word count, and the line rects of its first word.
//! `shot` reads it by screenshot + OCR instead (the window must be visible).
#[cfg(windows)]
fn main() {
    use slop_platform::windows::{win, WinTextSource};
    use slop_platform::TextSource;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

    let mut a = std::env::args().skip(1);
    let want = a.next().expect("title substring");
    let shot = a.next().as_deref() == Some("shot");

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
    if shot {
        src.set_forced(Some(true));
    }
    let t = std::time::Instant::now();
    let snaps = src.snapshots();
    println!(
        "{} paragraphs in {:.0} ms, stats {:?}",
        snaps.len(),
        t.elapsed().as_secs_f64() * 1000.0,
        src.stats
    );
    for s in &snaps {
        let text = s.text.expose();
        let words = text.split_whitespace().count();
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

#[cfg(not(windows))]
fn main() {}
