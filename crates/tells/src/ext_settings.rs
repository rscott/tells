//! The settings the browser extensions show in their toolbar popup
//! (sensitivity, "Check my drafts", the marks' color and style, whether
//! the "why" card opens on hover), read from
//! and changed in the Tells app, so the app and every browser match.
//!
//! Reading: the files the app writes (`state.json`, `settings.json`).
//! Changing: an extension host (Chrome's `tells-host`, the Mac Safari
//! extension's socket in the app) writes the change to `ext-settings.json`;
//! the running app picks it up within half a second, applies it as if it
//! had been picked in its own settings, and deletes the file. Only these
//! choices are written, never page text.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{json, Value};

/// Shared with the app: `~/Library/Application Support/Tells` on the Mac,
/// `%LOCALAPPDATA%\Tells` on Windows.
fn dir() -> Option<PathBuf> {
    slop_model::registry::root()
}

fn read_json(name: &str) -> Value {
    dir()
        .and_then(|d| std::fs::read_to_string(d.join(name)).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// The marks' look from the app's `settings.json`: the picked color (the
/// phrase color, `colors[2]`; `None` while it's the default purple) and
/// whether the model's flag is a bar on the left (the default; an
/// underline only when the user picked it, as the app reads it).
pub fn look_prefs(v: &Value) -> (Option<[u8; 3]>, bool) {
    let c: Option<Vec<f64>> = v
        .get("colors")
        .and_then(|c| c.get(2))
        .and_then(|c| c.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_f64()).collect());
    let color = c.filter(|c| c.len() == 3).and_then(|c| {
        let purple = [0x6D, 0x3F, 0xC0];
        let b = |x: f64| (x * 255.0).round().clamp(0.0, 255.0) as u8;
        let rgb = [b(c[0]), b(c[1]), b(c[2])];
        let near = rgb.iter().zip(purple).all(|(a, p)| (*a as i32 - p).abs() <= 1);
        (!near).then_some(rgb)
    });
    let picked = v.get("mark_style_picked").and_then(|b| b.as_bool()).unwrap_or(false);
    let bar = !(picked && v.get("mark_style").and_then(|s| s.as_str()) == Some("underline"));
    (color, bar)
}

/// Whether the "why" card opens on hover (`hover_cards` in the app's
/// `settings.json`; on unless turned off). Off, a click on a mark opens it.
pub fn hover_pref(v: &Value) -> bool {
    v.get("hover_cards").and_then(|b| b.as_bool()).unwrap_or(true)
}

/// Whether the why card names the AI family a flagged text sounds like
/// (`family_names` in the app's `settings.json`; experimental, off unless
/// turned on).
pub fn family_pref(v: &Value) -> bool {
    v.get("family_names").and_then(|b| b.as_bool()).unwrap_or(false)
}

fn look_json(color: Option<[u8; 3]>, bar: bool, hover: bool) -> Value {
    let color = color.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
    json!({"color": color, "style": if bar { "bar" } else { "underline" }, "hover": hover})
}

/// What the popup shows: {"sensitivity": "low"|"normal"|"high", "drafts",
/// "paused", "family", "look": {"color": "#rrggbb"|null, "style", "hover"}}.
pub fn current() -> Value {
    let state = read_json("state.json");
    let app = read_json("settings.json");
    let (color, bar) = look_prefs(&app);
    let sensitivity = state
        .get("sensitivity")
        .and_then(|s| s.as_str())
        .filter(|s| SENSITIVITIES.contains(s))
        .unwrap_or("normal");
    json!({
        "sensitivity": sensitivity,
        "drafts": state.get("drafts").and_then(|d| d.as_bool()).unwrap_or(true),
        "paused": state.get("paused").and_then(|d| d.as_bool()).unwrap_or(false),
        "family": family_pref(&app),
        "look": look_json(color, bar, hover_pref(&app)),
    })
}

const SENSITIVITIES: [&str; 3] = ["low", "normal", "high"];

/// The marks' look, as the popup sends it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Look {
    /// "#rrggbb", or null for the default purple.
    #[serde(default)]
    pub color: Option<String>,
    /// "underline" or "bar".
    pub style: String,
    /// The "why" card opens on hover; left out: as it is.
    #[serde(default)]
    pub hover: Option<bool>,
}

/// One change from a popup; each field left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Change {
    #[serde(default)]
    pub sensitivity: Option<String>,
    #[serde(default)]
    pub drafts: Option<bool>,
    #[serde(default)]
    pub look: Option<Look>,
    /// Experimental family naming on the why card.
    #[serde(default)]
    pub family: Option<bool>,
}

fn hex_rgb(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
    Some([p(0)?, p(2)?, p(4)?])
}

impl Change {
    /// Only known values; anything else is dropped.
    fn checked(mut self) -> Self {
        self.sensitivity = self.sensitivity.filter(|s| SENSITIVITIES.contains(&s.as_str()));
        self.look = self.look.and_then(|mut l| {
            if l.style != "underline" && l.style != "bar" {
                return None;
            }
            l.color = l.color.and_then(|c| hex_rgb(&c)).map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
            Some(l)
        });
        self
    }

    pub fn is_empty(&self) -> bool {
        self.sensitivity.is_none() && self.drafts.is_none() && self.look.is_none() && self.family.is_none()
    }

    /// The picked color as the app stores it (sRGB 0..1, three places), or
    /// `None` for the default purple.
    #[allow(dead_code)] // the app's
    pub fn color_rgb(&self) -> Option<Option<[f64; 3]>> {
        let l = self.look.as_ref()?;
        Some(l.color.as_deref().and_then(hex_rgb).map(|c| c.map(|v| (v as f64 / 255.0 * 1000.0).round() / 1000.0)))
    }
}

fn request_path() -> Option<PathBuf> {
    Some(dir()?.join("ext-settings.json"))
}

/// Ask the running app to make `change` (a popup's {"sensitivity",
/// "drafts", "look"}). Returns the settings as they will be once it has.
pub fn request(change: &Value) -> Result<Value, String> {
    let c: Change = serde_json::from_value(change.clone()).map_err(|e| e.to_string())?;
    let c = c.checked();
    if c.is_empty() {
        return Ok(current());
    }
    // Merge with a change the app hasn't picked up yet.
    let mut pending = read_json("ext-settings.json");
    if !pending.is_object() {
        pending = json!({});
    }
    if let Some(s) = &c.sensitivity {
        pending["sensitivity"] = json!(s);
    }
    if let Some(d) = c.drafts {
        pending["drafts"] = json!(d);
    }
    if let Some(f) = c.family {
        pending["family"] = json!(f);
    }
    if let Some(l) = &c.look {
        pending["look"] = json!({"color": l.color, "style": l.style, "hover": l.hover});
    }
    let p = request_path().ok_or("no settings folder")?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, pending.to_string()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
    let mut now = current();
    for k in ["sensitivity", "drafts", "family", "look"] {
        if let Some(v) = pending.get(k) {
            now[k] = v.clone();
        }
    }
    Ok(now)
}

/// The app: a change an extension asked for, if any (the file is removed).
#[allow(dead_code)] // the app's; tells-host only asks
pub fn take() -> Option<Change> {
    let p = request_path()?;
    let s = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    let c: Change = serde_json::from_str(&s).ok()?;
    Some(c.checked()).filter(|c| !c.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn look_follows_the_app_settings() {
        // No settings, or the default purple: the extension keeps its own.
        assert_eq!(look_prefs(&Value::Null), (None, true));
        let purple: Value = serde_json::from_str(
            r#"{"colors": [[0.427,0.247,0.753],[0.427,0.247,0.753],[0.427,0.247,0.753],[0.541,0.529,0.6]]}"#,
        )
        .unwrap();
        assert_eq!(look_prefs(&purple), (None, true));
        // The old default saved as "underline": the bar; picked: underline.
        assert_eq!(look_prefs(&json!({"mark_style": "underline"})), (None, true));
        assert_eq!(look_prefs(&json!({"mark_style": "underline", "mark_style_picked": true})), (None, false));
        let teal: Value = serde_json::from_str(
            r#"{"colors": [[0,0.5,0.5],[0,0.5,0.5],[0,0.5,0.5],[0.541,0.529,0.6]], "mark_style": "bar"}"#,
        )
        .unwrap();
        assert_eq!(look_prefs(&teal), (Some([0, 128, 128]), true));
        assert_eq!(
            look_json(Some([0, 128, 128]), true, true),
            json!({"color": "#008080", "style": "bar", "hover": true})
        );
        assert!(hover_pref(&teal));
        assert!(!hover_pref(&json!({"hover_cards": false})));
    }

    #[test]
    fn changes_keep_only_known_values() {
        let c: Change = serde_json::from_value(json!({
            "sensitivity": "extreme", "drafts": false,
            "look": {"color": "#0F8A7A", "style": "bar"}
        }))
        .unwrap();
        let c = c.checked();
        assert_eq!(c.sensitivity, None);
        assert_eq!(c.drafts, Some(false));
        assert_eq!(c.look.as_ref().unwrap().color.as_deref(), Some("#0f8a7a"));
        assert_eq!(c.color_rgb(), Some(Some([0.059, 0.541, 0.478])));
        let bad: Change = serde_json::from_value(json!({"look": {"color": "red", "style": "wavy"}})).unwrap();
        assert!(bad.checked().is_empty());
        let purple: Change = serde_json::from_value(json!({"look": {"color": null, "style": "underline"}})).unwrap();
        assert_eq!(purple.checked().color_rgb(), Some(None));
        let click: Change =
            serde_json::from_value(json!({"look": {"color": null, "style": "underline", "hover": false}})).unwrap();
        assert_eq!(click.checked().look.unwrap().hover, Some(false));
        let fam: Change = serde_json::from_value(json!({"family": true})).unwrap();
        assert!(!fam.is_empty());
        assert_eq!(fam.checked().family, Some(true));
        assert!(!family_pref(&Value::Null));
        assert!(family_pref(&json!({"family_names": true})));
    }
}
