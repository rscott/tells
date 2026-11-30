//! Notices the text under the marks moving, whatever moved it: arrow keys,
//! Page Up/Down, Home/End, space, a wheel, a scroll bar, the app itself.
//!
//! For a short while after any input (the window server's last-input time,
//! so no event tap and nothing about which key), a few strips of screen
//! pixels under the marks are compared each frame with how they looked
//! when the marks were drawn. The strips are captured from the windows
//! below the overlay, so the marks themselves are never seen. Nothing is
//! asked of the app, so this costs it nothing, and works the same for apps
//! read by screenshot. Same method and numbers as `motion_win.rs`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use slop_platform::Rect;

/// Strips compared per frame.
const SAMPLES: usize = 8;
/// Widest and tallest strip (points; captured at one pixel per point).
const MAX_W: f64 = 320.0;
const MAX_H: f64 = 32.0;
/// Keep comparing this long after the last input (smooth scrolling and
/// apps that move text a little after the key).
const AFTER_INPUT: f64 = 0.7;
const FRAME: Duration = Duration::from_millis(16);
/// A pixel changed: gray level moved by more than this.
const PIXEL_DIFF: i32 = 48;
/// A strip moved: this share of its pixels changed.
const STRIP_CHANGED: f64 = 0.12;

/// One strip: where (AX / CoreGraphics global coordinates, top-left
/// origin) and the overlay window it is captured below.
#[derive(Clone, Copy)]
struct Strip {
    rect: Rect,
    below: u32,
    /// In the box being typed in (see `watch`).
    in_box: bool,
}

struct Watch {
    /// Bumped by every `watch`/`clear`, so a stale baseline is never used.
    generation: u64,
    strips: Vec<Strip>,
    baseline: Option<Vec<Vec<u8>>>,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch {
    generation: 0,
    strips: Vec::new(),
    baseline: None,
});
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Marks were drawn at these line rects (AX coordinates); `panels` are the
/// overlay windows with the screen each covers (AX coordinates). Typing
/// changes the line it's on in `typing_box`, the box being typed in, so
/// there it takes two of its strips changing (the text scrolled or shifted)
/// to count as a move; elsewhere one does.
pub fn watch(rects: impl Iterator<Item = Rect>, typing_box: Option<Rect>, panels: &[(Rect, isize)]) {
    let mut all: Vec<Rect> = rects.filter(|r| r.w >= 8.0 && r.h >= 6.0).collect();
    all.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    all.dedup_by(|a, b| (a.y - b.y).abs() < 2.0 && (a.x - b.x).abs() < 2.0);
    // Spread over the marks, top to bottom.
    let n = all.len();
    let k = n.min(SAMPLES);
    let strips: Vec<Strip> = (0..k)
        .map(|i| all[i * n / k.max(1)])
        .filter_map(|r| {
            let w = r.w.min(MAX_W);
            let h = r.h.min(MAX_H);
            let rect = Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h);
            let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            let below = panels.iter().find(|(f, _)| f.contains(cx, cy))?.1;
            let in_box = typing_box.is_some_and(|b| b.contains(cx, cy));
            Some(Strip { rect, below: below as u32, in_box })
        })
        .collect();
    let g = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    if debug() && n > 0 {
        crate::tlog!("motion watch {} of {} lines, panels {:?}", strips.len(), n, panels);
    }
    if let Ok(mut w) = WATCH.lock() {
        *w = Watch {
            generation: g,
            strips,
            baseline: None,
        };
    }
}

/// TELLS_DEBUG_MOTION=1: log each watch and baseline.
fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TELLS_DEBUG_MOTION").is_some())
}

/// The marks are gone: nothing to watch.
pub fn clear() {
    watch(std::iter::empty(), None, &[]);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    w: f64,
    h: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCreateImage(bounds: CGRect, list: u32, window: u32, image: u32) -> *mut c_void;
    fn CGImageGetWidth(i: *mut c_void) -> usize;
    fn CGImageGetHeight(i: *mut c_void) -> usize;
    fn CGImageGetBytesPerRow(i: *mut c_void) -> usize;
    fn CGImageGetBitsPerPixel(i: *mut c_void) -> usize;
    fn CGImageGetDataProvider(i: *mut c_void) -> *mut c_void;
    fn CGDataProviderCopyData(p: *mut c_void) -> *const c_void;
    fn CGImageRelease(i: *mut c_void);
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDataGetBytePtr(d: *const c_void) -> *const u8;
    fn CFDataGetLength(d: *const c_void) -> isize;
    fn CFRelease(o: *const c_void);
}

const ON_SCREEN_ONLY: u32 = 1 << 0;
const ON_SCREEN_BELOW_WINDOW: u32 = 1 << 2;
const NOMINAL_RESOLUTION: u32 = 1 << 4;
const HID_SYSTEM_STATE: i32 = 1;
/// kCGAnyInputEventType: keys, buttons, wheel and pointer alike.
const ANY_INPUT: u32 = !0;

/// Gray pixels of each strip, from the windows below the overlay, or None.
/// Each capture waits on the window server for about a frame whatever its
/// size, so strips under the same overlay window come from one capture of
/// the area spanning them.
fn grab_all(strips: &[Strip]) -> Option<Vec<Vec<u8>>> {
    let mut out: Vec<Option<Vec<u8>>> = vec![None; strips.len()];
    let mut groups: Vec<u32> = strips.iter().map(|s| s.below).collect();
    groups.sort_unstable();
    groups.dedup();
    for below in groups {
        let idx: Vec<usize> = (0..strips.len()).filter(|i| strips[*i].below == below).collect();
        let r = idx
            .iter()
            .map(|i| strips[*i].rect)
            .reduce(|a, b| {
                let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                Rect::new(x, y, a.max_x().max(b.max_x()) - x, a.max_y().max(b.max_y()) - y)
            })?;
        let (x0, y0) = (r.x.floor(), r.y.floor());
        let img = capture(Rect::new(x0, y0, r.max_x().ceil() - x0, r.max_y().ceil() - y0), below)?;
        for i in idx {
            let s = strips[i].rect;
            out[i] = Some(img.gray((s.x - x0).round() as usize, (s.y - y0).round() as usize, s.w.round() as usize, s.h.round() as usize)?);
        }
    }
    out.into_iter().collect()
}

/// Screen pixels (BGRA or RGBA, one per point).
struct Shot {
    w: usize,
    h: usize,
    row: usize,
    bpp: usize,
    bytes: Vec<u8>,
}

impl Shot {
    fn gray(&self, x: usize, y: usize, w: usize, h: usize) -> Option<Vec<u8>> {
        if w == 0 || h == 0 || x + w > self.w || y + h > self.h {
            return None;
        }
        let mut px = Vec::with_capacity(w * h);
        for yy in y..y + h {
            for xx in x..x + w {
                let p = self.bytes.get(yy * self.row + xx * self.bpp..)?;
                // Red and blue weigh the same, so BGRA or RGBA alike.
                px.push(((p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4) as u8);
            }
        }
        Some(px)
    }
}

fn capture(r: Rect, below: u32) -> Option<Shot> {
    let bounds = CGRect {
        origin: CGPoint { x: r.x, y: r.y },
        size: CGSize { w: r.w.max(1.0), h: r.h.max(1.0) },
    };
    let list = if below == 0 { ON_SCREEN_ONLY } else { ON_SCREEN_BELOW_WINDOW };
    unsafe {
        let img = CGWindowListCreateImage(bounds, list, below, NOMINAL_RESOLUTION);
        if img.is_null() {
            return None;
        }
        let (w, h) = (CGImageGetWidth(img), CGImageGetHeight(img));
        let row = CGImageGetBytesPerRow(img);
        let bpp = CGImageGetBitsPerPixel(img) / 8;
        let data = CGDataProviderCopyData(CGImageGetDataProvider(img));
        let mut out = None;
        if !data.is_null() {
            let len = CFDataGetLength(data).max(0) as usize;
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data), len);
            if bpp >= 3 && w > 0 && h > 0 && row * (h - 1) + w * bpp <= len {
                out = Some(Shot { w, h, row, bpp, bytes: bytes.to_vec() });
            }
            CFRelease(data);
        }
        CGImageRelease(img);
        out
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

/// Seconds since the last input of any kind (asks the window server; no
/// event tap, nothing about which key or where).
fn since_input() -> f64 {
    unsafe { CGEventSourceSecondsSinceLastEventType(HID_SYSTEM_STATE, ANY_INPUT) }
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
                    let now = grab_all(&strips);
                    if debug() {
                        crate::tlog!("motion baseline {}", if now.is_some() { "ok" } else { "failed" });
                    }
                    if let (Some(now), Ok(mut w)) = (now, WATCH.lock()) {
                        if w.generation == g {
                            w.baseline = Some(now);
                        }
                    }
                }
                Some(base) => {
                    if debug() {
                        static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
                        let mut l = LAST.lock().unwrap();
                        if l.is_none_or(|t| t.elapsed().as_secs() >= 1) {
                            *l = Some(std::time::Instant::now());
                            crate::tlog!("motion since input {:.3}s (combined {:.3}s)", since_input(), unsafe { CGEventSourceSecondsSinceLastEventType(0, ANY_INPUT) });
                        }
                    }
                    if since_input() > AFTER_INPUT {
                        continue;
                    }
                    let hit = grab_all(&strips).is_some_and(|now| {
                        let changed = strips.iter().zip(now.iter().zip(&base)).filter(|(_, (n, b))| moved(b, n));
                        let (mut in_box, mut out) = (0, 0);
                        for (s, _) in changed {
                            if s.in_box { in_box += 1 } else { out += 1 }
                        }
                        if debug() {
                            crate::tlog!("motion check: changed {in_box} in box, {out} outside, of {}", strips.len());
                        }
                        out > 0 || in_box >= 2
                    });
                    if hit && GENERATION.load(Ordering::SeqCst) == g {
                        clear();
                        on_move();
                    }
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strip_moves_when_enough_pixels_change() {
        let a = vec![10u8; 100];
        let mut b = a.clone();
        assert!(!moved(&a, &b));
        for p in b.iter_mut().take(12) {
            *p = 200;
        }
        assert!(!moved(&a, &b));
        b[12] = 200;
        assert!(moved(&a, &b));
        // Small shifts in gray (antialiasing, a caret) don't count.
        assert!(!moved(&a, &vec![50u8; 100]));
    }

    /// Times capturing 8 strips (needs Screen Recording for the test
    /// binary's parent): `cargo test -p tells grab_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn grab_cost() {
        let strips: Vec<Strip> = (0..8)
            .map(|i| Strip { rect: Rect::new(200.0, 100.0 + 60.0 * i as f64, 320.0, 20.0), below: 0, in_box: false })
            .collect();
        let _ = grab_all(&strips);
        let t = std::time::Instant::now();
        let n = 50;
        for _ in 0..n {
            assert!(grab_all(&strips).is_some_and(|p| p.iter().all(|s| s.len() == 320 * 20)));
        }
        println!("8 strips: {:.2} ms per frame; since input {:.2}s", t.elapsed().as_secs_f64() * 1000.0 / n as f64, since_input());
    }
}


#[cfg(test)]
mod live {
    use super::*;
    /// `OVERLAY=<window number> cargo test -p tells overlay_left_out -- --ignored --nocapture`
    /// with Tells showing marks: pixels that differ between the screen and
    /// the screen below the overlay are the marks.
    #[test]
    #[ignore]
    fn overlay_left_out() {
        let below: u32 = std::env::var("OVERLAY").unwrap().parse().unwrap();
        let r = Rect::new(0.0, 0.0, 1512.0, 982.0);
        let a = capture(r, 0).unwrap();
        let b = capture(r, below).unwrap();
        let ga = a.gray(0, 0, a.w, a.h).unwrap();
        let gb = b.gray(0, 0, b.w, b.h).unwrap();
        let diff = ga.iter().zip(&gb).filter(|(x, y)| x.abs_diff(**y) > 20).count();
        println!("{}x{} diff px={diff}", a.w, a.h);
    }
}

#[cfg(test)]
mod live3 {
    use super::*;
    extern "C" {
        fn CGEventCreateKeyboardEvent(src: *const c_void, key: u16, down: bool) -> *mut c_void;
        fn CGEventPost(tap: u32, e: *mut c_void);
    }
    fn press(key: u16) {
        unsafe {
            for down in [true, false] {
                let e = CGEventCreateKeyboardEvent(std::ptr::null(), key, down);
                CGEventPost(0, e);
                CFRelease(e);
            }
        }
    }
    /// Presses KEYS (key codes, e.g. 121,116 for Page Down/Up) into the front
    /// app, whose text must cover x 500-820, y 150-800, and prints how long
    /// after each press the strips were seen to move:
    /// `OVERLAY=<Tells overlay window> KEYS=121,116 cargo test -p tells key_latency -- --ignored --nocapture`.
    /// Posted keys reach the last-input clock up to ~0.3 s late (real
    /// key presses not measured yet).
    #[test]
    #[ignore]
    fn key_latency() {
        let below: u32 = std::env::var("OVERLAY").unwrap().parse().unwrap();
        let keys: Vec<u16> = std::env::var("KEYS").unwrap().split(',').map(|k| k.parse().unwrap()).collect();
        let rects: Vec<Rect> = (0..8).map(|i| Rect::new(500.0, 150.0 + 90.0 * i as f64, 320.0, 20.0)).collect();
        let panels = [(Rect::new(0.0, 0.0, 1512.0, 982.0), below as isize)];
        static HIT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        start(|| *HIT.lock().unwrap() = Some(std::time::Instant::now()));
        for k in keys {
            watch(rects.iter().copied(), None, &panels);
            *HIT.lock().unwrap() = None;
            std::thread::sleep(Duration::from_millis(300)); // baseline
            let t = std::time::Instant::now();
            press(k);
            let si = since_input();
            std::thread::sleep(Duration::from_millis(1200));
            let hit = HIT.lock().unwrap().map(|h| h.duration_since(t).as_secs_f64() * 1000.0);
            println!("key {k}: since_input right after press {:.0} ms; moved after {:?} ms", si * 1000.0, hit.map(|h| h.round()));
        }
    }
}
