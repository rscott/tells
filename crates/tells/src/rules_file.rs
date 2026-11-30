//! The user's editable rules file and hot reload.

use std::path::PathBuf;
use std::time::SystemTime;

use slop_engine::{Engine, RuleSet, DEFAULT_RULES};

use crate::tlog;

pub fn path() -> Option<PathBuf> {
    Some(slop_model::registry::root()?.join("rules.toml"))
}

/// Copy of the bundled rules the user's file was made from. While the
/// user's file still equals it, the user hasn't edited anything, so a newer
/// bundled version can replace both.
fn base_path() -> Option<PathBuf> {
    Some(path()?.with_file_name(".rules-base.toml"))
}

/// Create the file from the bundled rules if it doesn't exist yet.
pub fn ensure() -> Option<PathBuf> {
    let p = path()?;
    if !p.exists() {
        std::fs::create_dir_all(p.parent()?).ok()?;
        std::fs::write(&p, DEFAULT_RULES).ok()?;
        std::fs::write(base_path()?, DEFAULT_RULES).ok()?;
    }
    Some(p)
}

/// Bring an unedited user file up to the bundled rules. Edited files are
/// left alone (new bundled rules then only reach users who reset the file).
fn upgrade_unedited() {
    let (Some(p), Some(b)) = (path(), base_path()) else {
        return;
    };
    let (Ok(user), Ok(base)) = (std::fs::read_to_string(&p), std::fs::read_to_string(&b)) else {
        return;
    };
    if user == base
        && base != DEFAULT_RULES
        && std::fs::write(&p, DEFAULT_RULES).is_ok()
        && std::fs::write(&b, DEFAULT_RULES).is_ok()
    {
        tlog!("rules: unedited user file updated to the bundled rules");
    }
}

/// Engine built from the user's file when present, reloaded when its
/// modification time changes. Falls back to the bundled rules.
pub struct Rules {
    pub engine: Engine,
    mtime: Option<SystemTime>,
}

impl Rules {
    pub fn load() -> Self {
        upgrade_unedited();
        // Compile the user's file first; only build the bundled rules if
        // there is none (or it doesn't parse), so we never hold both.
        let user = path().and_then(|p| {
            let m = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
            let rs = RuleSet::from_toml(&std::fs::read_to_string(&p).ok()?).ok()?;
            Some((Engine::new(rs), m))
        });
        match user {
            Some((engine, m)) => {
                tlog!(
                    "rules: loaded {} rules from user file",
                    engine.rules().len()
                );
                Self {
                    engine,
                    mtime: Some(m),
                }
            }
            None => Self {
                engine: Engine::with_default_rules(),
                mtime: None,
            },
        }
    }

    /// Cheap when nothing changed: one stat.
    pub fn refresh(&mut self) {
        let Some(p) = path() else { return };
        let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified()) else {
            return;
        };
        if Some(m) == self.mtime {
            return;
        }
        self.mtime = Some(m);
        match std::fs::read_to_string(&p)
            .map_err(|e| e.to_string())
            .and_then(|s| RuleSet::from_toml(&s).map_err(|e| e.to_string()))
        {
            Ok(rs) => {
                tlog!("rules: loaded {} rules from user file", rs.len());
                self.engine = Engine::new(rs);
            }
            Err(e) => tlog!("rules: user file rejected, keeping previous rules: {e}"),
        }
    }
}

/// Browsers whose Tells extension draws the marks inside the page, by app
/// id, and the file the extension's host touches on every message (pages
/// ping every few seconds while visible). While it's fresh, the app draws
/// nothing of its own over that browser.
const EXTENSION_BROWSERS: [(&str, &str); 4] = [
    ("com.google.Chrome", CHROME_ALIVE),
    ("chrome.exe", CHROME_ALIVE),
    ("com.apple.Safari", SAFARI_ALIVE),
    ("com.apple.SafariTechnologyPreview", SAFARI_ALIVE),
];
const CHROME_ALIVE: &str = "chrome-host-alive";
pub const SAFARI_ALIVE: &str = "safari-ext-alive";

fn alive(name: &str) -> bool {
    let Some(p) = path().map(|p| p.with_file_name(name)) else {
        return false;
    };
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age < std::time::Duration::from_secs(15))
}

/// The Chrome extension is talking to its host.
pub fn extension_alive() -> bool {
    alive(CHROME_ALIVE)
}

/// The Safari extension is talking to the app.
#[allow(dead_code)] // the Mac's
pub fn safari_extension_alive() -> bool {
    alive(SAFARI_ALIVE)
}

/// The extension in this app (a browser) is drawing the marks.
pub fn extension_covers(app_id: &str) -> bool {
    EXTENSION_BROWSERS.iter().any(|(id, f)| *id == app_id && alive(f))
}

fn state_path() -> Option<PathBuf> {
    Some(path()?.with_file_name("state.json"))
}

/// "Check my drafts", as last set in the menu (on unless turned off).
pub fn drafts_on() -> bool {
    state_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("drafts").and_then(|d| d.as_bool()))
        .unwrap_or(true)
}

/// Settings the Chrome extension's host reads (sensitivity, paused,
/// "Check my drafts").
pub fn write_state(sensitivity: slop_engine::Sensitivity, paused: bool, drafts: bool) {
    let Some(p) = state_path() else {
        return;
    };
    let s = match sensitivity {
        slop_engine::Sensitivity::Low => "low",
        slop_engine::Sensitivity::Normal => "normal",
        slop_engine::Sensitivity::High => "high",
    };
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
    let _ = std::fs::write(
        p,
        format!("{{\"sensitivity\":\"{s}\",\"paused\":{paused},\"drafts\":{drafts}}}\n"),
    );
}

/// Per-app reading method the user picked from the menu: bundle id ->
/// true (screenshot) / false (accessibility). Only app ids and the choice
/// are stored, never anything read from them.
fn apps_path() -> Option<PathBuf> {
    Some(path()?.with_file_name("apps.json"))
}

pub fn app_modes() -> std::collections::HashMap<String, bool> {
    apps_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_app_modes(m: &std::collections::HashMap<String, bool>) {
    if let (Some(p), Ok(s)) = (apps_path(), serde_json::to_string_pretty(m)) {
        let _ = std::fs::write(p, s);
    }
}

/// Apps whose marks the user hid ("Hide for this app" on the hover card):
/// bundle ids only.
fn hidden_path() -> Option<PathBuf> {
    Some(path()?.with_file_name("hidden-apps.json"))
}

pub fn hidden_apps() -> std::collections::HashSet<String> {
    hidden_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_hidden_apps(h: &std::collections::HashSet<String>) {
    let mut v: Vec<&String> = h.iter().collect();
    v.sort();
    if let (Some(p), Ok(s)) = (hidden_path(), serde_json::to_string_pretty(&v)) {
        let _ = std::fs::write(p, s);
    }
}

/// One rule as listed in the settings window.
#[derive(Debug, Clone)]
pub struct RuleRow {
    pub id: String,
    pub category: String,
    pub name: String,
    pub severity: String,
    pub enabled: bool,
}

/// The user's rules (the bundled ones until the file exists), grouped by
/// category in file order: (category name, rules).
pub fn rule_rows() -> Vec<(String, Vec<RuleRow>)> {
    let src = path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_else(|| DEFAULT_RULES.to_string());
    let Ok(doc) = src.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let get = |t: &toml_edit::Table, k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut out: Vec<(String, String, Vec<RuleRow>)> = Vec::new();
    if let Some(cats) = doc.get("category").and_then(|c| c.as_array_of_tables()) {
        for c in cats.iter() {
            out.push((get(c, "id"), get(c, "name"), Vec::new()));
        }
    }
    if let Some(rules) = doc.get("rule").and_then(|r| r.as_array_of_tables()) {
        for r in rules.iter() {
            let row = RuleRow {
                id: get(r, "id"),
                category: get(r, "category"),
                name: get(r, "name"),
                severity: r.get("severity").and_then(|v| v.as_str()).unwrap_or("medium").to_string(),
                enabled: r.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
            };
            match out.iter_mut().find(|c| c.0 == row.category) {
                Some(c) => c.2.push(row),
                None => out.push((row.category.clone(), row.category.clone(), vec![row])),
            }
        }
    }
    out.into_iter().map(|(_, name, rows)| (name, rows)).collect()
}

/// Turn one rule on or off in the user's rules file (created from the
/// bundled rules if needed), keeping the rest of the file as written.
pub fn set_rule_enabled(id: &str, on: bool) -> Result<(), String> {
    let p = ensure().ok_or("no rules file")?;
    let src = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let mut doc = src.parse::<toml_edit::DocumentMut>().map_err(|e| e.to_string())?;
    let rules = doc
        .get_mut("rule")
        .and_then(|r| r.as_array_of_tables_mut())
        .ok_or("no rules")?;
    let r = rules
        .iter_mut()
        .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(id))
        .ok_or("no such rule")?;
    if on {
        r.remove("enabled");
    } else {
        r.insert("enabled", toml_edit::value(false));
    }
    let out = doc.to_string();
    // Never write a file the engine can't read.
    RuleSet::from_toml(&out).map_err(|e| e.to_string())?;
    std::fs::write(&p, out).map_err(|e| e.to_string())?;
    tlog!("rules: {id} {}", if on { "on" } else { "off" });
    Ok(())
}

/// Replace the user's rules file with the bundled rules.
pub fn reset_rules() -> Result<(), String> {
    let p = path().ok_or("no rules file")?;
    std::fs::create_dir_all(p.parent().ok_or("no folder")?).map_err(|e| e.to_string())?;
    std::fs::write(&p, DEFAULT_RULES).map_err(|e| e.to_string())?;
    if let Some(b) = base_path() {
        let _ = std::fs::write(b, DEFAULT_RULES);
    }
    tlog!("rules: reset to the bundled rules");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(windows))]
    fn turning_a_rule_off_and_on_keeps_the_file_readable() {
        let dir = std::env::temp_dir().join(format!("tells-rules-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Only this test reads HOME in this binary's rules code.
        std::env::set_var("HOME", &dir);
        let rows = rule_rows();
        let first = rows.iter().flat_map(|(_, r)| r).next().unwrap().id.clone();
        set_rule_enabled(&first, false).unwrap();
        let off = rule_rows().into_iter().flat_map(|(_, r)| r).find(|r| r.id == first).unwrap();
        assert!(!off.enabled);
        let src = std::fs::read_to_string(path().unwrap()).unwrap();
        assert!(src.contains("enabled = false"));
        RuleSet::from_toml(&src).unwrap();
        set_rule_enabled(&first, true).unwrap();
        let on = rule_rows().into_iter().flat_map(|(_, r)| r).find(|r| r.id == first).unwrap();
        assert!(on.enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
