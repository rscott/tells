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
//! model off. Settings shows one picker (see [`select_one`]): a multi
//! model fills both slots, and each slot loads the head trained for it. Without `models/`, the older single folders `slide-model`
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
    /// Public name ("Tells Base 1"), see [`crate::public_name`]; `None` for
    /// older and experimental versions.
    pub public: Option<String>,
    pub modified: SystemTime,
}

impl Entry {
    /// Whether this version can judge `kind` ("slide" or "message").
    pub fn serves(&self, kind: &str) -> bool {
        self.kind == kind || self.kind == "multi"
    }

    /// Menu text: the public name ("Tells Base 1"), else
    /// "run4 · consult-trained" or just the folder name.
    pub fn title(&self) -> String {
        if let Some(p) = &self.public {
            return p.clone();
        }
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
        let public = crate::public_name(&name, meta.get("name").and_then(|v| v.as_str()));
        let modified = std::fs::metadata(dir.join("model.safetensors"))
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.push(Entry {
            name,
            kind,
            label,
            public,
            modified,
        });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)));
    out
}

/// The order the model picker lists `entries` in: versions with a public
/// name first ("Tells Base 1", "Tells Mini 1", newest version of each
/// line first), then older and experimental ones, newest first.
pub fn picker_order(entries: &[Entry]) -> Vec<&Entry> {
    let mut out: Vec<&Entry> = entries.iter().collect();
    out.sort_by(|a, b| match (&a.public, &b.public) {
        (Some(x), Some(y)) => line_key(x).cmp(&line_key(y)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => b.modified.cmp(&a.modified).then(a.name.cmp(&b.name)),
    });
    out
}

/// Sort key for a public name: Base before Mini before other lines, then
/// the newest version number first.
fn line_key(name: &str) -> (usize, String, std::cmp::Reverse<u32>) {
    let (line, ver) = match name.rsplit_once(' ') {
        Some((l, v)) if v.parse::<u32>().is_ok() => (l, v.parse().unwrap_or(0)),
        _ => (name, 0),
    };
    let rank = ["Tells Base", "Tells Mini"].iter().position(|l| *l == line).unwrap_or(2);
    (rank, line.to_owned(), std::cmp::Reverse(ver))
}

/// The name people see for the installed version `folder` (its folder
/// name when it has no public name). "off" and "@slide" pass through.
pub fn display_name(root: &Path, folder: &str) -> String {
    let dir = models_dir(root).join(folder);
    if dir.is_dir() {
        crate::display_name(&dir)
    } else {
        folder.to_owned()
    }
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
    /// Names in use, as people see them ("Tells Base 1"), for the why
    /// card and the log.
    pub names: (String, String),
}

/// Load the selected versions (or the older single folders when no
/// versions are installed).
pub fn load(root: &Path) -> Loaded {
    let entries = list(root);
    let open = |dir: PathBuf, kind: &str| -> Option<SlideModel> {
        dir.join("model.safetensors")
            .exists()
            .then(|| SlideModel::load_kind(&dir, kind).ok())
            .flatten()
    };
    if entries.is_empty() {
        return Loaded {
            slide: open(root.join("slide-model"), "slide"),
            message: open(root.join("message-model"), "message"),
            message_off: false,
            names: ("slide-model".into(), "message-model".into()),
        };
    }
    let sel = selection(root, &entries);
    let heads = |n: &str| -> Option<Vec<SlideModel>> {
        let dir = models_dir(root).join(n);
        dir.join("model.safetensors")
            .exists()
            .then(|| SlideModel::load_heads(&dir).ok())
            .flatten()
    };
    let slide_heads = sel.slide.as_deref().and_then(heads);
    let (message_heads, off, mname) = match &sel.message {
        // One model for both: load it once, its heads share the encoder.
        Pick::Model(n) if sel.slide.as_ref() == Some(n) => (slide_heads.clone(), false, n.clone()),
        Pick::Model(n) => (heads(n), false, n.clone()),
        Pick::UseSlide => (None, false, "@slide".into()),
        Pick::Off => (None, true, "off".into()),
    };
    // Each slot gets the head trained for it: a multi model's "slide" head
    // judges decks and its "message" head everything else.
    let message = message_heads.map(|h| SlideModel::pick_head(h, "message"));
    let slide = match slide_heads {
        Some(h) => Some(SlideModel::pick_head(h, "slide")),
        // A model for other apps only also judges decks when no slide model
        // is picked, so one pick covers everything.
        None if sel.slide.is_none() => message.clone(),
        None => None,
    };
    let slide_name = match (&sel.slide, &sel.message) {
        (Some(n), _) => n.clone(),
        (None, Pick::Model(n)) => n.clone(),
        _ => "off".into(),
    };
    Loaded {
        slide,
        message,
        message_off: off,
        names: (display_name(root, &slide_name), display_name(root, &mname)),
    }
}

/// What the one model picker in Settings shows as in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InUse {
    /// This version judges everything (its heads by kind).
    Model(String),
    /// No model.
    Off,
    /// An older choice of different versions for slides and other apps:
    /// (slide model, other apps' model) names.
    Mixed(String, String),
}

/// The one-picker view of a saved choice.
pub fn in_use(sel: &Selection) -> InUse {
    match (&sel.slide, &sel.message) {
        (None, Pick::Off) | (None, Pick::UseSlide) => InUse::Off,
        (Some(s), Pick::UseSlide) => InUse::Model(s.clone()),
        (Some(s), Pick::Model(m)) if s == m => InUse::Model(s.clone()),
        (None, Pick::Model(m)) => InUse::Model(m.clone()),
        (Some(s), Pick::Model(m)) => InUse::Mixed(s.clone(), m.clone()),
        (Some(s), Pick::Off) => InUse::Mixed(s.clone(), "off".into()),
    }
}

/// The choice that makes `entry` judge everything (`None`: no model).
pub fn select_one(entry: Option<&Entry>) -> Selection {
    match entry {
        None => Selection {
            slide: None,
            message: Pick::Off,
        },
        // A slide-only version: also used outside decks.
        Some(e) if e.kind == "slide" => Selection {
            slide: Some(e.name.clone()),
            message: Pick::UseSlide,
        },
        // A message-only version: also used on decks (see `load`).
        Some(e) if e.kind == "message" => Selection {
            slide: None,
            message: Pick::Model(e.name.clone()),
        },
        Some(e) => Selection {
            slide: Some(e.name.clone()),
            message: Pick::Model(e.name.clone()),
        },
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
            public: crate::public_name(name, None),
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
    fn one_picker_choices() {
        let dir = std::env::temp_dir().join(format!("tells-reg-one-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let es = vec![
            entry("mined2", "multi", 1),
            entry("run4", "slide", 2),
            entry("msg3", "message", 3),
        ];
        for e in &es {
            let sel = select_one(Some(e));
            save(&dir, &sel).unwrap();
            let back = selection(&dir, &es);
            assert_eq!(back, sel, "{}", e.name);
            assert_eq!(in_use(&back), InUse::Model(e.name.clone()));
        }
        save(&dir, &select_one(None)).unwrap();
        assert_eq!(in_use(&selection(&dir, &es)), InUse::Off);
        let mixed = Selection {
            slide: Some("run4".into()),
            message: Pick::Model("mined2".into()),
        };
        assert_eq!(in_use(&mixed), InUse::Mixed("run4".into(), "mined2".into()));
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

    #[test]
    fn public_names_and_picker_order() {
        let mut es = vec![
            entry("work2", "multi", 1),
            entry("student12-mined2-bf16", "multi", 2),
            entry("public2d", "multi", 3),
            entry("student12-mined2", "multi", 4),
        ];
        let mut base2 = entry("tells-base-2", "multi", 0);
        base2.public = crate::public_name("tells-base-2", Some("Tells Base 2"));
        es.push(base2);
        let titles: Vec<String> = picker_order(&es).iter().map(|e| e.title()).collect();
        assert_eq!(titles, ["Tells Base 2", "Tells Base 1", "Tells Mini 1", "work2", "public2d"]);
        // A saved choice still names the folder, so old installs keep it.
        let e = es.iter().find(|e| e.name == "student12-mined2").unwrap();
        assert_eq!(select_one(Some(e)).slide.as_deref(), Some("student12-mined2"));
    }

    #[test]
    fn display_name_reads_tells_json() {
        let root = std::env::temp_dir().join(format!("tells-reg-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (f, json) in [
            ("student12-mined2", r#"{"kind":"multi","label":"student12-mined2, 12 layers"}"#),
            ("tells-base-2", r#"{"kind":"multi","name":"Tells Base 2"}"#),
            ("work2", r#"{"kind":"multi"}"#),
        ] {
            let d = models_dir(&root).join(f);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("tells.json"), json).unwrap();
        }
        assert_eq!(display_name(&root, "student12-mined2"), "Tells Base 1");
        assert_eq!(display_name(&root, "tells-base-2"), "Tells Base 2");
        assert_eq!(display_name(&root, "work2"), "work2");
        assert_eq!(display_name(&root, "off"), "off");
        let _ = std::fs::remove_dir_all(&root);
    }
}
