//! Dev tool (Windows): how much do Tells' accessibility reads hold up the
//! app being read? `uiabench <title substring> [seconds]` pings the window's
//! UI thread (WM_NULL) every few milliseconds, first while idle, then while
//! reading the window the way a Tells scan does (paragraphs, then the line
//! rects of each one), and prints the reply delays of each phase. A key
//! press waits behind the same thread, so a slow reply is typing lag.
#[cfg(windows)]
fn main() {
    use slop_platform::windows::{win, WinTextSource};
    use slop_platform::TextSource;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, IsWindowVisible, SendMessageTimeoutW, SMTO_NORMAL, WM_NULL,
    };

    let mut a = std::env::args().skip(1);
    let want = a.next().expect("title substring");
    let secs: u64 = a.next().and_then(|s| s.parse().ok()).unwrap_or(8);
    let rects = std::env::var_os("NO_RECTS").is_none();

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

    // 0 idle, 1 reading, 2 stop.
    let phase = Arc::new(AtomicU8::new(0));
    let samples: Arc<Mutex<[Vec<f64>; 2]>> = Arc::new(Mutex::new([Vec::new(), Vec::new()]));
    let done = Arc::new(AtomicBool::new(false));
    let pinger = {
        let (phase, samples, done) = (phase.clone(), samples.clone(), done.clone());
        std::thread::spawn(move || {
            let h = win::hwnd_from_id(id);
            while !done.load(Ordering::SeqCst) {
                let p = phase.load(Ordering::SeqCst) as usize;
                let t = Instant::now();
                let mut r = 0usize;
                unsafe {
                    SendMessageTimeoutW(
                        h,
                        WM_NULL,
                        WPARAM(0),
                        LPARAM(0),
                        SMTO_NORMAL,
                        2000,
                        Some(&mut r),
                    );
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if p < 2 {
                    samples.lock().unwrap()[p].push(ms);
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        })
    };

    std::thread::sleep(Duration::from_secs(secs));
    if std::env::var_os("PING_ONLY").is_some() {
        // Only watch (e.g. while Tells itself reads the window in front).
        done.store(true, Ordering::SeqCst);
        let _ = pinger.join();
        let mut v = std::mem::take(&mut samples.lock().unwrap()[0]);
        let stalled: f64 = v.iter().filter(|&&x| x > 16.0).sum();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "watch stalled={:.1}% of {secs}s pings={} max={:.1}ms >16ms={}",
            stalled / (secs as f64 * 10.0),
            v.len(),
            v.last().copied().unwrap_or(0.0),
            v.iter().filter(|&&x| x > 16.0).count()
        );
        return;
    }
    phase.store(1, Ordering::SeqCst);
    let mut src = WinTextSource::new();
    src.pin_window(id);
    let start = Instant::now();
    let mut scans = 0;
    let mut paras = 0;
    let mut read_ms = Vec::new();
    while start.elapsed() < Duration::from_secs(secs) {
        let t = Instant::now();
        let snaps = src.snapshots();
        if rects {
            for s in &snaps {
                let text = s.text.expose();
                let _ = src.rects_for(s.target, 0..text.encode_utf16().count(), text);
            }
        }
        read_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        paras = snaps.len();
        scans += 1;
    }
    phase.store(2, Ordering::SeqCst);
    done.store(true, Ordering::SeqCst);
    let _ = pinger.join();

    let pct = |v: &mut Vec<f64>, q: f64| -> f64 {
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[((v.len() - 1) as f64 * q) as usize]
    };
    let [mut idle, mut busy] = std::mem::take(&mut *samples.lock().unwrap());
    let mut rm = read_ms.clone();
    println!(
        "reads: {scans} of {paras} paragraphs, median {:.0} ms, stats {:?}",
        pct(&mut rm, 0.5),
        src.stats
    );
    for (name, v) in [("idle", &mut idle), ("reading", &mut busy)] {
        let over = |t: f64| v.iter().filter(|&&x| x > t).count();
        let (o16, o50) = (over(16.0), over(50.0));
        // Share of the phase the UI thread spent unable to answer for more
        // than a frame: time a key press would have waited.
        let stalled: f64 = v.iter().filter(|&&x| x > 16.0).sum();
        println!(
            "{name:8} stalled={:4.1}% of {secs}s pings={:5} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.1}ms >16ms={} >50ms={}",
            stalled / (secs as f64 * 10.0),
            v.len(),
            pct(v, 0.5),
            pct(v, 0.95),
            pct(v, 0.99),
            pct(v, 1.0),
            o16,
            o50
        );
    }
}

#[cfg(not(windows))]
fn main() {}
