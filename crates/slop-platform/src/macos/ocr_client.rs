//! Talks to the `tells-ocr` helper (see crates/tells/src/bin/tells-ocr.rs),
//! starting it when needed. The helper quits after a minute idle, which is
//! what gives Vision's memory back; the next request starts it again.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use slop_engine::Redacted;

use crate::geometry::Rect;

#[derive(Clone)]
pub struct Line {
    pub text: Redacted,
    pub bbox: Rect,
}

#[derive(Clone)]
pub struct Page {
    pub lines: Vec<Line>,
    /// Window frame in AX coordinates.
    pub window: Rect,
    pub capture_ms: f64,
    pub ocr_ms: f64,
}

impl Page {
    pub fn to_screen(&self, b: Rect) -> Rect {
        super::ocr::to_screen(b, self.window)
    }
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(Default)]
pub struct OcrClient {
    proc: Option<Proc>,
}

fn helper_path() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("tells-ocr"))
}

impl OcrClient {
    fn ensure(&mut self) -> Result<&mut Proc, &'static str> {
        if let Some(p) = &mut self.proc {
            if matches!(p.child.try_wait(), Ok(None)) {
                return Ok(self.proc.as_mut().expect("checked"));
            }
            self.proc = None;
        }
        let path = helper_path().ok_or("no helper path")?;
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "cannot start tells-ocr")?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(self.proc.insert(Proc {
            child,
            stdin,
            stdout,
        }))
    }

    /// Send one request, read its first reply line. Restarts the helper
    /// once if it had exited.
    fn call(&mut self, req: &str) -> Result<(String, &mut Proc), &'static str> {
        for attempt in 0..2 {
            let p = self.ensure()?;
            let mut line = String::new();
            let ok = p
                .stdin
                .write_all(req.as_bytes())
                .and_then(|_| p.stdin.flush())
                .is_ok()
                && p.stdout
                    .read_line(&mut line)
                    .map(|n| n > 0)
                    .unwrap_or(false);
            if ok {
                let p = self.proc.as_mut().expect("just used");
                return Ok((line, p));
            }
            self.proc = None;
            if attempt == 1 {
                break;
            }
        }
        Err("tells-ocr not responding")
    }

    pub fn read_window(&mut self, pid: i32, w: Rect) -> Result<Page, &'static str> {
        let (head, p) = self.call(&format!("OCR {pid} {} {} {} {}\n", w.x, w.y, w.w, w.h))?;
        let head = head.trim_end();
        if let Some(e) = head.strip_prefix("ERR ") {
            return Err(if e.contains("not found") {
                "window not found"
            } else {
                "helper capture failed"
            });
        }
        let f: Vec<&str> = head.split(' ').collect();
        let num = |s: &str| s.parse::<f64>().unwrap_or(0.0);
        let (capture_ms, ocr_ms, n, window) = match f.as_slice() {
            ["OK", c, o, n, x, y, ww, hh] => (
                num(c),
                num(o),
                n.parse::<usize>().unwrap_or(0),
                Rect::new(num(x), num(y), num(ww), num(hh)),
            ),
            ["OK", c, o, n] => (num(c), num(o), n.parse::<usize>().unwrap_or(0), w),
            _ => return Err("bad helper reply"),
        };
        let mut lines = Vec::with_capacity(n);
        for _ in 0..n {
            let mut l = String::new();
            if p.stdout.read_line(&mut l).unwrap_or(0) == 0 {
                return Err("helper reply cut short");
            }
            let l = l.trim_end_matches('\n');
            let (nums, text) = l.split_once('\t').ok_or("bad helper line")?;
            let v: Vec<f64> = nums.split(' ').filter_map(|x| x.parse().ok()).collect();
            if v.len() != 4 {
                return Err("bad helper line");
            }
            lines.push(Line {
                text: Redacted::new(unescape(text)),
                bbox: Rect::new(v[0], v[1], v[2], v[3]),
            });
        }
        Ok(Page {
            lines,
            window,
            capture_ms,
            ocr_ms,
        })
    }

    /// Normalised box of a UTF-16 range of line `i` of the last page.
    pub fn range_box(&mut self, i: usize, start: usize, len: usize) -> Option<Rect> {
        let (r, _) = self.call(&format!("BOX {i} {start} {len}\n")).ok()?;
        let v: Vec<f64> = r
            .trim_end()
            .strip_prefix("R ")?
            .split(' ')
            .filter_map(|x| x.parse().ok())
            .collect();
        (v.len() == 4).then(|| Rect::new(v[0], v[1], v[2], v[3]))
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn unescape_round_trip() {
        assert_eq!(super::unescape(r"a\\b\tc\nd"), "a\\b\tc\nd");
    }
}
