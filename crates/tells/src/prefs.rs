//! Settings the user picks in the menu or the settings window, kept in
//! `settings.json` next to the rules file. Only choices and app ids are
//! stored, never anything read from the screen.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use slop_engine::Sensitivity;

fn dir() -> Option<PathBuf> {
    slop_model::registry::root()
}

/// #6D3FC0 to three places (short decimals survive a settings.json round
/// trip exactly; the overlay matches it to the model's purple loosely).
const PURPLE: [f64; 3] = [0.427, 0.247, 0.753];

/// Colors of the phrase underlines (low, medium, high strength), then the
/// style bar (gray). All phrase lines are the model's purple (which follows
/// dark mode); their shape shows strength: wavy strong, dotted medium, none
/// for mild.
pub const DEFAULT_COLORS: [[f64; 3]; 4] = [
    PURPLE,
    PURPLE,
    PURPLE,
    [0x8A as f64 / 255.0, 0x87 as f64 / 255.0, 0x99 as f64 / 255.0],
];

/// The old blue, orange and red phrase colors: saved settings that still
/// have them move to purple.
const OLD_PHRASE_COLORS: [[f64; 3]; 3] = [[0.25, 0.55, 0.95], [0.96, 0.62, 0.05], [0.90, 0.20, 0.25]];

/// The style bar's old purple: saved settings that still have it move to
/// gray, so style never looks like the model's purple line.
const OLD_STYLE_PURPLE: [f64; 3] = [0.58, 0.35, 0.92];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub sensitivity: String,
    /// "Check my drafts".
    pub drafts: bool,
    /// The draft chip appears from this many words.
    pub draft_min_words: usize,
    /// Show the chip when the draft reads clean ("Reads as yours").
    pub draft_show_clean: bool,
    /// Underline thickness in points.
    pub thickness: f64,
    /// Mark colors (sRGB 0..1): low, medium, high, style bar.
    pub colors: [[f64; 3]; 4],
    /// Draw the model's line under whole paragraphs, or phrases only.
    pub bars: bool,
    /// How the model's flag is drawn: "bar" (a bar left of the paragraph,
    /// the default) or "underline" (a line under the text).
    pub mark_style: String,
    /// The style was picked by the user. Files from before the bar became
    /// the default always saved "underline", picked or not: without this
    /// they move to the bar once.
    pub mark_style_picked: bool,
    /// The "why" card opens when the pointer rests on a mark. Off: only a
    /// click on the mark opens it (the same in the browser extensions).
    pub hover_cards: bool,
    /// Experimental: the why card says which AI family (Claude, ChatGPT,
    /// Gemini) a flagged text sounds most like. Off by default.
    pub family_names: bool,
    /// Pause marks while the microphone is in use (calls, meetings).
    pub pause_in_calls: bool,
    /// The menu bar robot turns purple while something is flagged.
    pub robot_color: bool,
    /// Shortcut that pauses or resumes Tells everywhere ("" for none).
    pub shortcut_pause_all: String,
    /// Shortcut that pauses or resumes Tells in the app in front.
    pub shortcut_pause_app: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            sensitivity: "normal".into(),
            drafts: true,
            draft_min_words: crate::draft::MIN_WORDS,
            draft_show_clean: true,
            thickness: 2.0,
            colors: DEFAULT_COLORS,
            bars: true,
            mark_style: "bar".into(),
            mark_style_picked: false,
            hover_cards: true,
            family_names: false,
            pause_in_calls: true,
            robot_color: true,
            shortcut_pause_all: crate::shortcuts::DEFAULT_PAUSE_ALL.into(),
            shortcut_pause_app: crate::shortcuts::DEFAULT_PAUSE_APP.into(),
        }
    }
}

impl Prefs {
    pub fn load() -> Self {
        let mut p: Prefs = dir()
            .and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // "Check my drafts" was kept in state.json before this file existed.
        if !dir().is_some_and(|d| d.join("settings.json").exists()) {
            p.drafts = crate::rules_file::drafts_on();
        }
        p.tidy();
        p
    }

    /// Clamp values and move old default colors to the current ones.
    fn tidy(&mut self) {
        self.thickness = self.thickness.clamp(1.0, 4.0);
        if self.colors[..3] == OLD_PHRASE_COLORS {
            self.colors[..3].copy_from_slice(&DEFAULT_COLORS[..3]);
        }
        if self.colors[3] == OLD_STYLE_PURPLE {
            self.colors[3] = DEFAULT_COLORS[3];
        }
        self.draft_min_words = self.draft_min_words.clamp(3, 100);
        if !self.mark_style_picked {
            self.mark_style = "bar".into();
        }
    }

    /// The mark color and style, as every surface draws them. The phrase
    /// color (`colors[2]`) is the one mark color; left at the purple, it
    /// follows light and dark mode.
    pub fn look(&self) -> slop_platform::Look {
        let c = self.colors[2];
        let purple = c.iter().zip(PURPLE).all(|(a, b)| (a - b).abs() < 0.005);
        slop_platform::Look {
            color: (!purple).then_some((c[0], c[1], c[2])),
            style: slop_platform::MarkStyle::parse(&self.mark_style),
        }
    }

    pub fn save(&self) {
        let Some(d) = dir() else { return };
        let _ = std::fs::create_dir_all(&d);
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(d.join("settings.json"), s);
        }
    }

    /// The two shortcuts (None: off, or unreadable).
    pub fn shortcuts(&self) -> (Option<crate::shortcuts::Shortcut>, Option<crate::shortcuts::Shortcut>) {
        (
            crate::shortcuts::Shortcut::parse(&self.shortcut_pause_all),
            crate::shortcuts::Shortcut::parse(&self.shortcut_pause_app),
        )
    }

    pub fn sensitivity(&self) -> Sensitivity {
        match self.sensitivity.as_str() {
            "low" => Sensitivity::Low,
            "high" => Sensitivity::High,
            _ => Sensitivity::Normal,
        }
    }

    pub fn set_sensitivity(&mut self, s: Sensitivity) {
        self.sensitivity = match s {
            Sensitivity::Low => "low",
            Sensitivity::Normal => "normal",
            Sensitivity::High => "high",
        }
        .into();
    }
}

/// Apps Tells has been used with, for the Apps pane: bundle id -> name.
/// App ids and names only.
fn seen_path() -> Option<PathBuf> {
    Some(dir()?.join("seen-apps.json"))
}

pub fn seen_apps() -> BTreeMap<String, String> {
    seen_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Remember an app that came to the front (at most 200 kept).
pub fn note_app(bundle_id: &str, name: &str) {
    if bundle_id.is_empty() {
        return;
    }
    let mut m = seen_apps();
    if m.get(bundle_id).map(String::as_str) == Some(name) {
        return;
    }
    if m.len() >= 200 && !m.contains_key(bundle_id) {
        return;
    }
    m.insert(bundle_id.to_string(), name.to_string());
    if let (Some(p), Ok(s)) = (seen_path(), serde_json::to_string_pretty(&m)) {
        let _ = std::fs::write(p, s);
    }
}

/// Where the draft chip was dragged to, per app id (a corner of the text
/// box and an offset in from it). App ids and positions only.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct SavedSpot {
    right: bool,
    bottom: bool,
    dx: f64,
    dy: f64,
}

fn spots_path() -> Option<PathBuf> {
    Some(dir()?.join("chip-spots.json"))
}

fn saved_spots() -> BTreeMap<String, SavedSpot> {
    spots_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Every app's chosen chip spot.
pub fn chip_spots() -> BTreeMap<String, slop_platform::ChipSpot> {
    saved_spots()
        .into_iter()
        .map(|(k, s)| {
            let spot = slop_platform::ChipSpot {
                right: s.right,
                bottom: s.bottom,
                dx: s.dx,
                dy: s.dy,
            };
            (k, spot)
        })
        .collect()
}

/// Remember (or, with `None`, forget) where the chip goes in an app. At
/// most 200 apps are kept.
pub fn set_chip_spot(app: &str, spot: Option<slop_platform::ChipSpot>) {
    if app.is_empty() {
        return;
    }
    let mut m = saved_spots();
    match spot {
        Some(s) => {
            if m.len() >= 200 && !m.contains_key(app) {
                return;
            }
            let saved = SavedSpot { right: s.right, bottom: s.bottom, dx: s.dx, dy: s.dy };
            m.insert(app.to_string(), saved);
        }
        None => {
            if m.remove(app).is_none() {
                return;
            }
        }
    }
    if let Some(p) = spots_path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_string_pretty(&m) {
            let _ = std::fs::write(p, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_unknown_fields_are_ignored() {
        let p = Prefs::default();
        let s = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Prefs>(&s).unwrap(), p);
        let partial: Prefs = serde_json::from_str(r#"{"bars": false, "future": 1}"#).unwrap();
        assert!(!partial.bars);
        assert_eq!(partial.thickness, 2.0);
    }

    #[test]
    fn old_phrase_colors_move_to_purple() {
        let mut p = Prefs::default();
        p.colors[..3].copy_from_slice(&OLD_PHRASE_COLORS);
        let s = serde_json::to_string(&p).unwrap();
        let mut q: Prefs = serde_json::from_str(&s).unwrap();
        q.tidy();
        assert_eq!(q.colors, DEFAULT_COLORS);
        // A color the user picked stays.
        let mut r = Prefs::default();
        r.colors[..3].fill([0.1, 0.6, 0.3]);
        r.tidy();
        assert_eq!(r.colors[0], [0.1, 0.6, 0.3]);
    }

    #[test]
    fn look_is_purple_bars_until_changed() {
        let mut p = Prefs::default();
        assert_eq!(p.look(), slop_platform::Look::default());
        assert_eq!(p.look().style, slop_platform::MarkStyle::LeftBar);
        p.colors[..3].fill([0.1, 0.6, 0.3]);
        p.mark_style = "underline".into();
        p.mark_style_picked = true;
        let l = p.look();
        assert_eq!(l.color, Some((0.1, 0.6, 0.3)));
        assert_eq!(l.style, slop_platform::MarkStyle::Underline);
    }

    #[test]
    fn saved_underline_moves_to_bar_unless_picked() {
        // Older files: no style, or the old default saved: the bar.
        for s in [r#"{"bars": true}"#, r#"{"mark_style": "underline"}"#] {
            let mut old: Prefs = serde_json::from_str(s).unwrap();
            old.tidy();
            assert_eq!(old.look().style, slop_platform::MarkStyle::LeftBar);
        }
        // Underline picked by the user stays.
        let mut picked: Prefs = serde_json::from_str(r#"{"mark_style": "underline", "mark_style_picked": true}"#).unwrap();
        picked.tidy();
        assert_eq!(picked.look().style, slop_platform::MarkStyle::Underline);
    }
}
