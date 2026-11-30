//! Whole-deck read for Keynote: every slide's text in one Apple Events call,
//! so a deck can be scored as soon as it is open, without paging through it.
//!
//! The text goes straight to the rule engine and is never logged or stored.
//! The first call makes macOS ask the user to let Tells control Keynote
//! (NSAppleEventsUsageDescription); until then, or if they decline, this
//! returns `None` and the deck builds up from the slides on screen instead.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Front document name and its text boxes.
pub type Deck = (String, Vec<String>);

/// Separates text boxes in the script's output (ASCII record separator).
const SEP: char = '\u{1e}';

/// Text items of every slide, and each table row as "cell | cell".
const SCRIPT: &str = r#"
tell application "Keynote"
  if not (exists front document) then return ""
  set d to front document
  set sep to (ASCII character 30)
  set out to name of d
  repeat with s in slides of d
    repeat with t in text items of s
      set out to out & sep & (object text of t as text)
    end repeat
    repeat with tb in tables of s
      repeat with r in rows of tb
        set rowText to ""
        repeat with c in cells of r
          set v to value of c
          if v is not missing value then
            if rowText is not "" then set rowText to rowText & " | "
            set rowText to rowText & (v as text)
          end if
        end repeat
        if rowText is not "" then set out to out & sep & rowText
      end repeat
    end repeat
  end repeat
  return out
end tell
"#;

/// Front document name and its text boxes, or `None` when Keynote has no
/// document, the user has not allowed Apple Events, or the call times out.
pub fn read_front_deck(timeout: Duration) -> Option<Deck> {
    let mut child = Command::new("/usr/bin/osascript")
        .args(["-e", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    parse(&out)
}

fn parse(out: &str) -> Option<Deck> {
    let out = out.trim_end_matches(['\n', '\r']);
    if out.is_empty() {
        return None;
    }
    let mut parts = out.split(SEP);
    let name = parts.next()?.to_owned();
    // Keynote separates lines inside a text item with CR.
    let boxes = parts
        .map(|b| b.replace('\r', "\n"))
        .filter(|b| !b.trim().is_empty())
        .collect();
    Some((name, boxes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_and_boxes() {
        let out = "Deck\u{1e}Title\u{1e}Line one\rLine two\u{1e} \u{1e}A | B\n";
        let (name, boxes) = parse(out).unwrap();
        assert_eq!(name, "Deck");
        assert_eq!(boxes, vec!["Title", "Line one\nLine two", "A | B"]);
    }

    #[test]
    fn empty_output_is_none() {
        assert!(parse("\n").is_none());
    }
}
