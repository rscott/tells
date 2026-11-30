//! Installed model versions and which ones are in use.
//!
//! Each version is its own folder under
//! `~/Library/Application Support/Tells/models/<name>/` (the Hugging Face
//! export plus `tells.json`, whose `"kind"` is `"slide"` or `"message"` and
//! optional `"label"` describes it). Folders are never changed or removed by
//! Tells: a new model is a new folder, so a good one can't be lost.
//!
//! `models.json` next to them records the choice made in the menu:
//! `{"slide": "<name>" | null, "message": "<name>" | "@slide" | null}`.
//! `"@slide"` uses the slide model outside decks too; `null` turns that
//! model off. Without `models/`, the older single folders `slide-model`
//! and `message-model` are used as before.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::SlideModel;

/// One installed model version.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Folder name, used as its id.
    pub name: String,
    /// "slide", "message", or "multi" (one model with a head for each).
    pub kind: String,
    /// What it is, from `tells.json` `"label"`, if given.
    pub label: Option<String>,
    pub modified: SystemTime,
}

impl Entry {
    /// Whether this version can judge `kind` ("slide" or "message").
    pub fn serves(&self, kind: &str) -> bool {
        self.kind == kind || self.kind == "multi"
    }

    /// Menu text: "run4 · consult-trained" or just the folder name.
    pub fn title(&self) -> String {
        match &self.label {
            Some(l) if !l.is_empty() => format!("{} · {l}", self.name),
            _ => self.name.clone(),
        }
    }
}

/// What to use outside slide decks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Model(String),
    /// The slide model, as for slides.
    UseSlide,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Slide model folder, or `None` for no slide model.
    pub slide: Option<String>,
    pub message: Pick,
}

/// Tells' support folder: `~/Library/Application Support/Tells` on the
/// Mac, `%LOCALAPPDATA%\Tells` on Windows. Models, `models.json`, the
/// rules file and the app's small state files all live here.
#[cfg(not(windows))]
pub fn root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Tells"))
}

/// Tells' support folder: `%LOCALAPPDATA%\Tells` (`TELLS_INSTALL_HOME`
/// replaces `%LOCALAPPDATA%`, for tests).
#[cfg(windows)]
pub fn root() -> Option<PathBuf> {
    let base = std::env::var_os("TELLS_INSTALL_HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os("LOCALAPPDATA"))?;
    Some(PathBuf::from(base).join("Tells"))
}

pub fn models_dir(root: &Path) -> PathBuf {
    root.join("models")
}

fn selection_path(root: &Path) -> PathBuf {
    root.join("models.json")
}

/// Installed versions, newest first.
pub fn list(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(models_dir(root)) else {
        return out;
    };
    for e in rd.flatten() {
        let dir = e.path();
        // Hidden folders are copies in progress (see tells' setup).
        if e.file_name().to_string_lossy().starts_with('.')
            || !dir.join("model.safetensors").exists()
        {
            continue;
        }
        let Some(name) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let meta: serde_json::Value = std::fs::read_to_string(dir.join("tells.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let kind = meta
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("slide")
            .to_string();
        let label = meta
            .get("label")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let modified = std::fs::metadata(dir.join("model.safetensors"))
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.push(Entry {
            name,
            kind,
            label,
            modified,
        });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    out
}

/// The saved choice, checked against what is installed. Missing or
/// unknown names fall back to the newest version of that kind (for
/// messages: the newest message model, else the slide model).
pub fn selection(root: &Path, entries: &[Entry]) -> Selection {
    let saved: serde_json::Value = std::fs::read_to_string(selection_path(root))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // A one-model-for-both ("multi") version can be picked for either slot.
    let has = |name: &str, kind: &str| entries.iter().any(|e| e.name == name && e.serves(kind));
    let newest = |kind: &str| {
        entries
            .iter()
            .find(|e| e.kind == kind)
            .map(|e| e.name.clone())
    };
    let slide = match saved.get("slide") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(n)) if has(n, "slide") => Some(n.clone()),
        _ => newest("slide"),
    };
    let message = match saved.get("message") {
        Some(serde_json::Value::Null) => Pick::Off,
        Some(serde_json::Value::String(n)) if n == "@slide" => Pick::UseSlide,
        Some(serde_json::Value::String(n)) if has(n, "message") => Pick::Model(n.clone()),
        _ => newest("message").map_or(Pick::UseSlide, Pick::Model),
    };
    Selection { slide, message }
}

pub fn save(root: &Path, sel: &Selection) -> std::io::Result<()> {
    let message = match &sel.message {
        Pick::Model(n) => serde_json::Value::String(n.clone()),
        Pick::UseSlide => serde_json::Value::String("@slide".into()),
        Pick::Off => serde_json::Value::Null,
    };
    let v = serde_json::json!({"slide": sel.slide, "message": message});
    std::fs::create_dir_all(root)?;
    std::fs::write(selection_path(root), format!("{v}\n"))
}

/// The models in use: (slide model, model for other apps). The second is
/// `None` with `UseSlide` (use the first) and with `Off`.
pub struct Loaded {
    pub slide: Option<SlideModel>,
    pub message: Option<SlideModel>,
    /// Nothing outside decks.
    pub message_off: bool,
    /// Names in use, for the log.
    pub names: (String, String),
}

/// Load the selected versions (or the older single folders when no
/// versions are installed).
pub fn load(root: &Path) -> Loaded {
    let entries = list(root);
    let open = |dir: PathBuf| -> Option<SlideModel> {
        dir.join("model.safetensors")
            .exists()
            .then(|| SlideModel::load(&dir).ok())
            .flatten()
    };
    if entries.is_empty() {
        return Loaded {
            slide: open(root.join("slide-model")),
            message: open(root.join("message-model")),
            message_off: false,
            names: ("slide-model".into(), "message-model".into()),
        };
    }
    let sel = selection(root, &entries);
    let slide = sel
        .slide
        .as_ref()
        .and_then(|n| open(models_dir(root).join(n)));
    let (message, off, mname) = match &sel.message {
        Pick::Model(n) => (open(models_dir(root).join(n)), false, n.clone()),
        Pick::UseSlide => (None, false, "@slide".into()),
        Pick::Off => (None, true, "off".into()),
    };
    Loaded {
        slide,
        message,
        message_off: off,
        names: (sel.slide.unwrap_or_else(|| "off".into()), mname),
    }
}

/// Modification time of `models.json`, to notice a new choice.
pub fn selection_mtime(root: &Path) -> Option<SystemTime> {
    std::fs::metadata(selection_path(root))
        .and_then(|m| m.modified())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: &str, age: u64) -> Entry {
        Entry {
            name: name.into(),
            kind: kind.into(),
            label: None,
            modified: SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000 - age),
        }
    }

    #[test]
    fn selection_defaults_and_round_trip() {
        let dir = std::env::temp_dir().join(format!("tells-reg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Newest first, as list() returns them.
        let es = vec![
            entry("slide-run4", "slide", 1),
            entry("msg1", "message", 2),
            entry("slide-run3", "slide", 3),
        ];
        let sel = selection(&dir, &es);
        assert_eq!(sel.slide.as_deref(), Some("slide-run4"));
        assert_eq!(sel.message, Pick::Model("msg1".into()));
        let pick = Selection {
            slide: Some("slide-run3".into()),
            message: Pick::UseSlide,
        };
        save(&dir, &pick).unwrap();
        assert_eq!(selection(&dir, &es), pick);
        let off = Selection {
            slide: None,
            message: Pick::Off,
        };
        save(&dir, &off).unwrap();
        assert_eq!(selection(&dir, &es), off);
        // A removed folder falls back to the newest.
        std::fs::write(
            dir.join("models.json"),
            r#"{"slide":"gone","message":"gone"}"#,
        )
        .unwrap();
        let sel = selection(&dir, &es);
        assert_eq!(sel.slide.as_deref(), Some("slide-run4"));
        assert_eq!(sel.message, Pick::Model("msg1".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_pick_round_trips_for_both_slots() {
        let dir = std::env::temp_dir().join(format!("tells-reg-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let es = vec![
            entry("work2", "multi", 1),
            entry("slide-run4", "slide", 2),
            entry("msg3", "message", 3),
        ];
        let pick = Selection {
            slide: Some("work2".into()),
            message: Pick::Model("work2".into()),
        };
        save(&dir, &pick).unwrap();
        assert_eq!(selection(&dir, &es), pick);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
