//! Chrome native-messaging host for the Tells extension.
//!
//! Chrome starts this (Contents/MacOS/tells-host) when the extension
//! connects and talks to it over stdin/stdout: each message is a 32-bit
//! native-endian length followed by that many bytes of JSON. Page text
//! comes in, spans go out; text is never logged or written anywhere.
//!
//! Rules and settings stay owned by the Tells app: this reads the same
//! rules file and the `state.json` Tells writes (sensitivity, paused). It
//! also touches `chrome-host-alive` so Tells knows the extension is
//! covering Chrome and stops drawing its own overlay there.
//!
//! Request:  {"id": 1, "texts": ["paragraph", ...]}   (or {"ping": true})
//! Settings (the toolbar popup): {"id": 3, "getSettings": true} or
//! {"id": 3, "setSettings": {"sensitivity", "drafts", "look"}} get
//! {"id": 3, "settings": {"sensitivity", "drafts", "paused", "look"}};
//! a change is handed to the running app (see `ext_settings`).
//! Reply:    {"id": 1, "paused": false,
//!            "results": [[{"start": 0, "end": 5, "rule": "V-20", "name": "...",
//!                          "why": "...", "severity": "high"}], ...],
//!            "paragraphs": [[{"start": 0, "end": 420, "name": "...", "why": "..."}], ...]}
//! Draft check ("Check my drafts"): {"id": 2, "draft": "text of the box"}
//! gets {"id": 2, "paused": false, "draft": null | {"label": "2 lines read
//! as AI", "level": null | "low" | "medium" | "high", "whole": null | "...",
//! "lines": [{"start": 0, "end": 40, "quote": "...", "hint": "...",
//! "severity": "high"}]}}, null when the box is too short to judge or the
//! check is turned off in the Tells menu.
//! `cards` (one per text, or null) are the hover "why" cards: {"title",
//! "verdict": "human" | "tells" | "ai", "verdict_title", "level",
//! "line": null | "solid" | "dotted" (the model's line, shown beside the
//! title), "odds": null | "Fewer than 1 in 200 ...", "hint": null | "A hint,
//! not proof.", "items": [{"label", "pct",
//! "color": "low"|"medium"|"high"|"model"|"style"}], "pills": [...], "note"}.
//! No score: nothing on the card reads as a probability.
//! `results` are flagged phrases and `paragraphs` are paragraphs flagged for
//! their style, both per text, in the order the texts came. When the local
//! slide model is installed, a whole text it reads like AI writing is added to
//! `paragraphs` with `"kind": "model"`, a `"severity"` and a `"line"`: "solid"
//! (likely) or "dotted" (possibly), drawn purple under the text. Offsets are
//! UTF-16 code units, as JavaScript strings count them.

use std::io::{Read, Write};

use serde_json::Value;

#[path = "../draft.rs"]
mod draft;
#[path = "../ext_settings.rs"]
mod ext_settings;
#[path = "../host_core.rs"]
mod host_core;
#[path = "../host_files.rs"]
mod host_files;
#[path = "../why.rs"]
mod why;

use host_core::Request;

/// Chrome's app ids: "Pause in Google Chrome" in the Tells menu pauses the
/// extension too.
const CHROME_IDS: [&str; 2] = ["com.google.Chrome", "chrome.exe"];

fn read_msg(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let n = u32::from_ne_bytes(len) as usize;
    if n > 8 << 20 {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_msg(w: &mut impl Write, v: &Value) -> bool {
    let b = v.to_string().into_bytes();
    w.write_all(&(b.len() as u32).to_ne_bytes())
        .and_then(|_| w.write_all(&b))
        .and_then(|_| w.flush())
        .is_ok()
}

fn main() {
    let mut host = host_files::new_host();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let (mut r, mut w) = (stdin.lock(), stdout.lock());
    while let Some(buf) = read_msg(&mut r) {
        host_files::heartbeat("chrome-host-alive");
        let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        // The toolbar popup reads or changes the app's settings.
        let reply = match host_files::settings_reply(&msg) {
            Some(r) => r,
            None => {
                let Ok(req) = serde_json::from_value::<Request>(msg) else {
                    continue;
                };
                host_files::refresh(&mut host);
                host.handle(req, host_files::settings(&CHROME_IDS))
            }
        };
        if !write_msg(&mut w, &reply) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slop_engine::{Engine, Options};
    use host_core::scan;

    const BLAND: &str = "Effective communication plays a crucial role in the success of any organization. \
        It ensures that employees understand their responsibilities and are able to work together towards common goals. \
        Furthermore, clear communication can help to prevent misunderstandings and conflicts in the workplace. \
        By fostering an environment of open dialogue, organizations can improve collaboration and increase productivity.";

    #[test]
    fn each_block_gets_its_own_spans_and_paragraph_flags() {
        let engine = Engine::with_default_rules();
        let texts = vec![
            "Menu".to_string(),
            format!("CafÃ© ðŸš€ notes\n{BLAND}"),
            "Certainly! Here is a polished version of your email:".to_string(),
            String::new(),
        ];
        let (results, paragraphs) = scan(&engine, &texts, Options::default());
        assert_eq!((results.len(), paragraphs.len()), (4, 4));
        assert!(results[0].as_array().unwrap().is_empty());
        assert!(paragraphs[0].as_array().unwrap().is_empty());
        // A paragraph flagged for its style alone gets no mark of its own:
        // style signals are only reasons on a card.
        assert!(paragraphs[1].as_array().unwrap().is_empty());
        // A phrase hit in a later block is relative to that block.
        let s = &results[2].as_array().unwrap()[0];
        assert_eq!(s["start"], 0);
    }
}
