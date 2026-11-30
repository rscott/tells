//! Notices the text under the marks moving, whatever moved it: arrow keys,
//! Page Up/Down, Home/End, space, a wheel, a scroll bar, the app itself.
//!
//! For a short while after any input (the system's last-input time, so no
//! keyboard hook and nothing about which key), a few strips of screen
//! pixels under the marks are compared each frame with how they looked
//! when the marks were drawn. The marks' own overlay is excluded from
//! screen capture, so only the app's text is seen. Nothing is asked of the
//! app, so this costs it nothing, and works the same for apps read by
//! screenshot.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use slop_platform::Rect;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

/// Strips compared per frame.
const SAMPLES: usize = 8;
/// Widest and tallest strip (px).
const MAX_W: i32 = 320;
const MAX_H: i32 = 32;
/// Keep comparing this long after the last input (smooth scrolling and
/// apps that move text a little after the key).
const AFTER_INPUT_MS: u32 = 700;
const FRAME: Duration = Duration::from_millis(16);
/// A pixel changed: gray level moved by more than this.
const PIXEL_DIFF: i32 = 48;
/// A strip moved: this share of its pixels changed.
const STRIP_CHANGED: f64 = 0.12;

struct Watch {
    /// Bumped by every `watch`/`clear`, so a stale baseline is never used.
    generation: u64,
    strips: Vec<Rect>,
    baseline: Option<Vec<Vec<u8>>>,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch {
    generation: 0,
    strips: Vec::new(),
    baseline: None,
});
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Marks were drawn at these line rects: watch the text under them.
pub fn watch(rects: impl Iterator<Item = Rect>) {
    let mut all: Vec<Rect> = rects.filter(|r| r.w >= 8.0 && r.h >= 6.0).collect();
    all.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    all.dedup_by(|a, b| (a.y - b.y).abs() < 2.0 && (a.x - b.x).abs() < 2.0);
    // Spread over the marks, top to bottom.
    let n = all.len();
    let strips: Vec<Rect> = (0..n.min(SAMPLES))
        .map(|i| all[i * n / n.min(SAMPLES).max(1)])
        .map(|r| {
            let w = r.w.min(MAX_W as f64);
            let h = r.h.min(MAX_H as f64);
            Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h)
        })
        .collect();
    let g = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if let Ok(mut w) = WATCH.lock() {
        *w = Watch {
            generation: g,
            strips,
            baseline: None,
        };
    }
}

/// The marks are gone: nothing to watch.
pub fn clear() {
    watch(std::iter::empty());
}

/// Gray pixels of a screen rect, or None.
fn grab(r: &Rect) -> Option<Vec<u8>> {
    let (x, y) = (r.x.round() as i32, r.y.round() as i32);
    let (w, h) = ((r.w.round() as i32).max(1), (r.h.round() as i32).max(1));
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp.into());
        let ok = BitBlt(dc, 0, 0, w, h, Some(screen), x, y, SRCCOPY).is_ok();
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        let got = ok
            && GetDIBits(
                dc,
                bmp,
                0,
                h as u32,
                Some(px.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            ) == h;
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        got.then(|| {
            px.chunks_exact(4)
                .map(|p| ((p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4) as u8)
                .collect()
        })
    }
}

fn moved(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() || a.is_empty() {
        return a.len() != b.len();
    }
    let changed = a
        .iter()
        .zip(b)
        .filter(|(p, q)| (**p as i32 - **q as i32).abs() > PIXEL_DIFF)
        .count();
    changed as f64 / a.len() as f64 > STRIP_CHANGED
}

fn since_input_ms() -> u32 {
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe {
        if !GetLastInputInfo(&mut li).as_bool() {
            return u32::MAX;
        }
        GetTickCount().wrapping_sub(li.dwTime)
    }
}

/// Start watching on a thread of its own; `on_move` runs (on that thread)
/// when text under the marks moved, once per drawing of the marks.
pub fn start(on_move: fn()) {
    let _ = std::thread::Builder::new()
        .name("tells-motion".into())
        .spawn(move || loop {
            std::thread::sleep(FRAME);
            let (g, strips, baseline) = match WATCH.lock() {
                Ok(w) if !w.strips.is_empty() => (w.generation, w.strips.clone(), w.baseline.clone()),
                _ => {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
            };
            match baseline {
                None => {
                    // How the text looks with the marks just drawn.
                    let now: Option<Vec<Vec<u8>>> = strips.iter().map(grab).collect();
                    if let (Some(now), Ok(mut w)) = (now, WATCH.lock()) {
                        if w.generation == g {
                            w.baseline = Some(now);
                        }
                    }
                }
                Some(base) => {
                    if since_input_ms() > AFTER_INPUT_MS {
                        continue;
                    }
                    let hit = strips
                        .iter()
                        .zip(&base)
                        .any(|(r, b)| grab(r).is_some_and(|now| moved(b, &now)));
                    if hit && GENERATION.load(Ordering::SeqCst) == g {
                        clear();
                        on_move();
                    }
                }
            }
        });
}
