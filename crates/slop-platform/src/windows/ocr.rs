//! Screenshot reading: one GDI capture of a screen area, recognised with the
//! on-device Windows.Media.Ocr engine. Pixels and recognised text live only
//! in memory for one scan and are never logged or written anywhere.
//!
//! Tells' own overlay and tooltip windows are excluded from capture
//! (`WDA_EXCLUDEFROMCAPTURE`), so underlines never end up in the picture.

use std::ffi::c_void;
use std::ops::Range;
use std::time::Instant;

use slop_engine::Redacted;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY,
};

use crate::Rect;

/// One recognised word: its UTF-16 range in the line's text and its box in
/// page pixels.
struct Word {
    u: Range<usize>,
    rect: Rect,
}

pub struct Line {
    pub text: Redacted,
    /// Box in page pixels (see [`Page::to_screen`]).
    pub bbox: Rect,
    words: Vec<Word>,
}

impl Line {
    /// Box of a UTF-16 range of the line's text, in page pixels: the words
    /// it covers, cut proportionally where it starts or ends mid-word.
    pub fn range_box(&self, start: usize, len: usize) -> Option<Rect> {
        let end = start + len;
        let mut out: Option<Rect> = None;
        for w in &self.words {
            let a = start.max(w.u.start);
            let b = end.min(w.u.end);
            if a >= b {
                continue;
            }
            let n = (w.u.end - w.u.start).max(1) as f64;
            let x0 = w.rect.x + w.rect.w * (a - w.u.start) as f64 / n;
            let x1 = w.rect.x + w.rect.w * (b - w.u.start) as f64 / n;
            let r = Rect::new(x0, w.rect.y, x1 - x0, w.rect.h);
            out = Some(out.map_or(r, |o| o.union(&r)));
        }
        out
    }
}

pub struct Page {
    pub lines: Vec<Line>,
    /// Screen area that was captured.
    pub area: Rect,
    pub capture_ms: f64,
    pub ocr_ms: f64,
}

impl Page {
    /// Page pixels to screen pixels.
    pub fn to_screen(&self, b: Rect) -> Rect {
        Rect::new(self.area.x + b.x, self.area.y + b.y, b.w, b.h)
    }
}

/// The OCR engine for the user's languages, made on first use.
#[derive(Default)]
pub struct Ocr {
    engine: Option<OcrEngine>,
    failed: bool,
}

impl Ocr {
    fn engine(&mut self) -> Result<&OcrEngine, &'static str> {
        if self.engine.is_none() && !self.failed {
            match OcrEngine::TryCreateFromUserProfileLanguages() {
                Ok(e) => self.engine = Some(e),
                Err(_) => self.failed = true,
            }
        }
        self.engine.as_ref().ok_or("no OCR language installed")
    }

    /// Capture `area` (screen pixels) and recognise its text.
    pub fn read_area(&mut self, area: Rect) -> Result<Page, &'static str> {
        let t0 = Instant::now();
        let (x, y) = (area.x.round() as i32, area.y.round() as i32);
        let (w, h) = (area.w.round() as i32, area.h.round() as i32);
        if w < 16 || h < 16 {
            return Err("area too small");
        }
        let mut px = capture(x, y, w, h).ok_or("capture failed")?;
        let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let engine = self.engine()?;
        // The engine has a size limit: halve big captures (4K screens).
        let max = OcrEngine::MaxImageDimension().unwrap_or(2600) as i32;
        let (mut iw, mut ih, mut scale) = (w, h, 1.0);
        while iw > max || ih > max {
            px = halve(&px, iw as usize, ih as usize);
            iw /= 2;
            ih /= 2;
            scale *= 2.0;
        }
        let lines = recognize(engine, &px, iw, ih, scale).map_err(|_| "recognition failed")?;
        Ok(Page {
            lines,
            area: Rect::new(x as f64, y as f64, w as f64, h as f64),
            capture_ms,
            ocr_ms: t1.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

/// BGRA pixels of a screen area, top row first.
fn capture(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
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
        let mut bits: *mut c_void = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old = SelectObject(mem, bmp.into());
                let ok = BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT).is_ok();
                let data = (ok && !bits.is_null()).then(|| {
                    let n = (w * h * 4) as usize;
                    let mut v = std::slice::from_raw_parts(bits as *const u8, n).to_vec();
                    for a in v.iter_mut().skip(3).step_by(4) {
                        *a = 255;
                    }
                    v
                });
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
                data
            }
            Err(_) => None,
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}

/// Half-size copy (2x2 box filter) of BGRA pixels.
fn halve(px: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (nw, nh) = (w / 2, h / 2);
    let mut out = vec![0u8; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..4 {
                let at = |xx: usize, yy: usize| px[(yy * w + xx) * 4 + c] as u32;
                let s = at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1);
                out[(y * nw + x) * 4 + c] = (s / 4) as u8;
            }
        }
    }
    out
}

fn recognize(
    engine: &OcrEngine,
    px: &[u8],
    w: i32,
    h: i32,
    scale: f64,
) -> windows::core::Result<Vec<Line>> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(px)?;
    let buf = writer.DetachBuffer()?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&buf, BitmapPixelFormat::Bgra8, w, h)?;
    let res = engine.RecognizeAsync(&bmp)?.join()?;
    let mut out = Vec::new();
    for line in res.Lines()? {
        let text = line.Text()?.to_string_lossy();
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut words = Vec::new();
        let mut from = 0usize;
        let mut bbox: Option<Rect> = None;
        for word in line.Words()? {
            let wt: Vec<u16> = word.Text()?.to_string_lossy().encode_utf16().collect();
            let b = word.BoundingRect()?;
            let rect = Rect::new(
                b.X as f64 * scale,
                b.Y as f64 * scale,
                b.Width as f64 * scale,
                b.Height as f64 * scale,
            );
            bbox = Some(bbox.map_or(rect, |o| o.union(&rect)));
            let at = find_units(&units, &wt, from).unwrap_or(from.min(units.len()));
            let end = (at + wt.len()).min(units.len());
            words.push(Word { u: at..end, rect });
            from = end;
        }
        let Some(bbox) = bbox else { continue };
        if text.trim().is_empty() {
            continue;
        }
        out.push(Line {
            text: Redacted::new(text),
            bbox,
            words,
        });
    }
    Ok(out)
}

fn find_units(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() {
        return None;
    }
    (from..=hay.len().saturating_sub(needle.len())).find(|&i| hay[i..].starts_with(needle))
}

/// Thumbnail width for change detection, in pixels.
const THUMB_W: i32 = 96;

/// A tiny grayscale picture of the app's front window, to notice that its
/// content moved or redrew without the app saying so. Nothing is kept but
/// these ~100x60 brightness values, compared and dropped.
pub struct Thumb {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Thumb {
    /// Share of cells whose brightness changed noticeably (0..1). A
    /// different size counts as all changed.
    pub fn changed(&self, o: &Thumb) -> f64 {
        if self.w != o.w || self.h != o.h || self.px.is_empty() {
            return 1.0;
        }
        let n = self
            .px
            .iter()
            .zip(&o.px)
            .filter(|(a, b)| a.abs_diff(**b) > 24)
            .count();
        n as f64 / self.px.len() as f64
    }
}

/// Capture `pid`'s front window, as on screen, at thumbnail size.
pub fn window_thumb(pid: i32) -> Option<Thumb> {
    use windows::Win32::Graphics::Gdi::{SetStretchBltMode, StretchBlt, HALFTONE};
    let h = super::win::foreground()?;
    if super::win::window_pid(h) as i32 != pid {
        return None;
    }
    let r = super::win::window_rect(h)?;
    let (sx, sy, sw, sh) = (r.x as i32, r.y as i32, r.w as i32, r.h as i32);
    let tw = THUMB_W;
    let th = ((sh as f64 * tw as f64 / sw.max(1) as f64).round() as i32).max(1);
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw,
                biHeight: -th,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) => {
                let old = SelectObject(mem, bmp.into());
                SetStretchBltMode(mem, HALFTONE);
                let ok = StretchBlt(mem, 0, 0, tw, th, Some(screen), sx, sy, sw, sh, SRCCOPY)
                    .as_bool();
                let thumb = (ok && !bits.is_null()).then(|| {
                    let n = (tw * th) as usize;
                    let v = std::slice::from_raw_parts(bits as *const u8, n * 4);
                    let px = v
                        .chunks_exact(4)
                        .map(|c| ((c[0] as u16 + c[1] as u16 + c[2] as u16) / 3) as u8)
                        .collect();
                    Thumb {
                        w: tw as usize,
                        h: th as usize,
                        px,
                    }
                });
                SelectObject(mem, old);
                let _ = DeleteObject(bmp.into());
                thumb
            }
            Err(_) => None,
        };
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}

/// Group line boxes (top-left origin) into paragraphs: a line joins the
/// paragraph whose last line sits right above it, roughly left-aligned.
/// Returns line indexes per paragraph, top to bottom.
pub fn paragraphs(lines: &[Rect]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..lines.len()).collect();
    order.sort_by(|&a, &b| {
        let (ra, rb) = (lines[a], lines[b]);
        ra.y.total_cmp(&rb.y).then(ra.x.total_cmp(&rb.x))
    });
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let r = lines[i];
        // Columns (a sidebar next to the page) interleave in this order, so
        // look for the paragraph whose last line sits right above this one.
        let joins = |p: &Vec<usize>| {
            let prev = lines[*p.last().expect("paragraphs are never empty")];
            let gap = r.y - prev.max_y();
            let h = prev.h.min(r.h);
            gap >= -h * 0.5 && gap < h * 0.8 && (r.x - prev.x).abs() < h * 3.0
        };
        match out.iter_mut().rev().take(8).find(|p| joins(p)) {
            Some(p) => p.push(i),
            None => out.push(vec![i]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_group_into_paragraphs() {
        let h = 20.0;
        let lines = [
            Rect::new(100.0, 100.0, 600.0, h), // para 1 line 1
            Rect::new(100.0, 124.0, 500.0, h), // para 1 line 2 (small gap)
            Rect::new(100.0, 200.0, 600.0, h), // para 2 (big gap)
            Rect::new(900.0, 50.0, 100.0, h),  // toolbar text, far right, top
        ];
        assert_eq!(paragraphs(&lines), vec![vec![3], vec![0, 1], vec![2]]);
    }

    #[test]
    fn halving_averages_blocks() {
        let px = [10u8, 20, 30, 255].repeat(4);
        assert_eq!(halve(&px, 2, 2), vec![10, 20, 30, 255]);
    }
}
