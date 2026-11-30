//! OCR helper for Tells, started on demand inside the app bundle.
//!
//! Keeping ScreenCaptureKit and Vision out of the main process means their
//! memory (Vision's text model is ~50 MB) is released when this helper
//! exits after a minute without requests. Requests and replies are lines
//! on stdin/stdout; recognised text only ever travels over that pipe and
//! is never logged or written anywhere.
//!
//! ```text
//! OCR <pid> <x> <y> <w> <h>   ->  OK <capture_ms> <ocr_ms> <n>  +  n x "<bx> <by> <bw> <bh>\t<text>"
//!                                 | ERR <reason>
//! BOX <line> <start> <len>    ->  R <x> <y> <w> <h>  |  NONE
//! ```
//! Boxes are normalised to the captured window, origin bottom-left.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use std::io::BufRead;
    use std::sync::mpsc;

    // ScreenCaptureKit needs a window-server connection, which a bare
    // command-line process doesn't have until AppKit sets one up. No dock
    // icon, no menu bar.
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Prohibited);
    }

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    // ScreenCaptureKit delivers its completion handlers via the main run
    // loop, so requests are served on a worker thread while the main
    // thread runs that loop.
    std::thread::spawn(move || {
        serve(rx);
        std::process::exit(0);
    });
    objc2_core_foundation::CFRunLoop::run();
}

#[cfg(target_os = "macos")]
fn serve(rx: std::sync::mpsc::Receiver<String>) {
    use std::io::Write;
    use std::time::Duration;

    use slop_platform::macos::ocr;
    use slop_platform::Rect;

    const IDLE_EXIT: Duration = Duration::from_secs(60);

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut page: Option<ocr::Page> = None;
    while let Ok(req) = rx.recv_timeout(IDLE_EXIT) {
        let parts: Vec<&str> = req.split_whitespace().collect();
        let reply = match parts.as_slice() {
            ["OCR", pid, x, y, w, h] => {
                let parse = |s: &str| s.parse::<f64>().ok();
                match (
                    pid.parse::<i32>().ok(),
                    parse(x),
                    parse(y),
                    parse(w),
                    parse(h),
                ) {
                    (Some(pid), Some(x), Some(y), Some(w), Some(h)) => {
                        match ocr::read_window(pid, Rect::new(x, y, w, h)) {
                            Ok(p) => {
                                let w = p.window;
                                let mut s = format!(
                                    "OK {:.1} {:.1} {} {} {} {} {}\n",
                                    p.capture_ms,
                                    p.ocr_ms,
                                    p.lines.len(),
                                    w.x,
                                    w.y,
                                    w.w,
                                    w.h
                                );
                                for l in &p.lines {
                                    let b = l.bbox();
                                    s.push_str(&format!(
                                        "{} {} {} {}\t{}\n",
                                        b.x,
                                        b.y,
                                        b.w,
                                        b.h,
                                        escape(&l.string())
                                    ));
                                }
                                page = Some(p);
                                s
                            }
                            Err(e) => {
                                page = None;
                                format!("ERR {e}\n")
                            }
                        }
                    }
                    _ => "ERR bad request\n".into(),
                }
            }
            ["BOX", line, start, len] => {
                let b = match (
                    &page,
                    line.parse::<usize>(),
                    start.parse::<usize>(),
                    len.parse::<usize>(),
                ) {
                    (Some(p), Ok(i), Ok(a), Ok(n)) => {
                        p.lines.get(i).and_then(|l| l.range_box(a, n))
                    }
                    _ => None,
                };
                match b {
                    Some(b) => format!("R {} {} {} {}\n", b.x, b.y, b.w, b.h),
                    None => "NONE\n".into(),
                }
            }
            _ => "ERR bad request\n".into(),
        };
        if out
            .write_all(reply.as_bytes())
            .and_then(|_| out.flush())
            .is_err()
        {
            break;
        }
    }
}

/// Recognised lines never contain newlines, but escape anyway so one line
/// of text is always one line on the pipe.
#[cfg(target_os = "macos")]
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}
