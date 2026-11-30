//! What a browser extension's host reads from the files the Tells app
//! keeps: the user's rules file, the model picked in the menu, and the
//! settings (`state.json`, `settings.json`, `hidden-apps.json`). Shared by
//! Chrome's `tells-host` and the Mac Safari extension's socket in the app,
//! so both answer with the same rules, model and settings as the app.

use std::path::PathBuf;
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::Value;
use slop_engine::{Engine, RuleSet, Sensitivity};

use crate::host_core::{Host, Settings};

#[derive(Deserialize, Default)]
struct State {
    #[serde(default)]
    sensitivity: Option<Sensitivity>,
    #[serde(default)]
    paused: bool,
    /// "Check my drafts" in the Tells menu (on unless turned off).
    #[serde(default)]
    drafts: Option<bool>,
}

/// Shared with the app: `~/Library/Application Support/Tells` on the Mac,
/// `%LOCALAPPDATA%\Tells` on Windows.
fn support_dir() -> Option<PathBuf> {
    slop_model::registry::root()
}

fn mtime(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Load the model the menu picked for other apps: the message model,
/// else the slide model, unless turned off.
pub fn load_model(h: &mut Host) {
    let Some(root) = slop_model::registry::root() else { return };
    h.models_mtime = slop_model::registry::selection_mtime(&root);
    let l = slop_model::registry::load(&root);
    let name = if l.message.is_some() { l.names.1.clone() } else { l.names.0.clone() };
    let model = if l.message_off { None } else { l.message.or(l.slide) };
    eprintln!(
        "tells-host: model {} ({})",
        model.as_ref().map_or("none", |m| m.kind()),
        l.names.1
    );
    h.set_model(model, name);
}

/// Pick up edits to the user's rules file and a new model choice.
pub fn refresh(h: &mut Host) {
    let models = slop_model::registry::root().and_then(|r| slop_model::registry::selection_mtime(&r));
    if models != h.models_mtime {
        load_model(h);
    }
    let Some(p) = support_dir().map(|d| d.join("rules.toml")) else {
        return;
    };
    let m = mtime(&p);
    if m.is_none() || m == h.rules_mtime {
        return;
    }
    h.rules_mtime = m;
    if let Some(rs) = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| RuleSet::from_toml(&s).ok())
    {
        h.engine = Engine::new(rs);
    }
}

/// A host with the default rules, then the user's rules and model.
pub fn new_host() -> Host {
    let mut host = Host::new(Engine::with_default_rules());
    load_model(&mut host);
    refresh(&mut host);
    host
}

fn state() -> State {
    support_dir()
        .and_then(|d| std::fs::read_to_string(d.join("state.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Tells is paused in this browser itself ("Pause in Google Chrome" in the
/// menu, or its shortcut): the app keeps such choices by app id in
/// `hidden-apps.json`.
fn paused_in(app_ids: &[&str]) -> bool {
    support_dir()
        .and_then(|d| std::fs::read_to_string(d.join("hidden-apps.json")).ok())
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .is_some_and(|ids| ids.iter().any(|id| app_ids.contains(&id.as_str())))
}

/// Touch `name` (e.g. `chrome-host-alive`) so the app knows the extension
/// is covering its browser and stops drawing its own marks there.
pub fn heartbeat(name: &str) {
    if let Some(d) = support_dir() {
        let _ = std::fs::create_dir_all(&d);
        let p = d.join(name);
        // Set the time outright: on Windows, writing nothing to a file that
        // is already empty leaves its modified time alone, so the app saw a
        // stale heartbeat 15 s after the first one and drew over Chrome too.
        let touched = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(&p)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        if touched.is_err() {
            let _ = std::fs::write(&p, b"");
        }
    }
}

/// The app's `settings.json`, as JSON (empty when missing).
fn app_settings() -> Value {
    support_dir()
        .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// The draft chip's options from the app's `settings.json`: words it
/// needs, and whether it shows on a clean draft.
fn draft_prefs(v: &Value) -> (usize, bool) {
    (
        v.get("draft_min_words").and_then(|n| n.as_u64()).map_or(crate::draft::MIN_WORDS, |n| n as usize),
        v.get("draft_show_clean").and_then(|b| b.as_bool()).unwrap_or(true),
    )
}

/// The settings for one request from the extension in the browser whose
/// app ids are `app_ids`.
pub fn settings(app_ids: &[&str]) -> Settings {
    let st = state();
    let app = app_settings();
    let (draft_min_words, draft_show_clean) = draft_prefs(&app);
    let (mark_color, left_bar) = crate::ext_settings::look_prefs(&app);
    Settings {
        sensitivity: st.sensitivity.unwrap_or_default(),
        paused: st.paused || paused_in(app_ids),
        drafts: st.drafts.unwrap_or(true),
        draft_min_words,
        draft_show_clean,
        mark_color,
        left_bar,
        hover_cards: crate::ext_settings::hover_pref(&app),
        family_names: crate::ext_settings::family_pref(&app),
    }
}

/// A popup's settings request ({"getSettings": true} or {"setSettings":
/// {...}}), answered with {"id", "settings"} (or {"id", "error"}); `None`
/// for any other request.
pub fn settings_reply(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    if msg.get("getSettings").is_some() {
        return Some(serde_json::json!({"id": id, "settings": crate::ext_settings::current()}));
    }
    let change = msg.get("setSettings")?;
    Some(match crate::ext_settings::request(change) {
        Ok(s) => serde_json::json!({"id": id, "settings": s}),
        Err(e) => serde_json::json!({"id": id, "error": e}),
    })
}
