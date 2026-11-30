//! Keyboard shortcuts that pause Tells everywhere, or in the app in front.
//! The same defaults on the Mac and Windows; the user can change them in
//! Settings. Stored in `settings.json` as text such as "Ctrl+Alt+Shift+T"
//! (an empty string turns a shortcut off).

use global_hotkey::hotkey::{Code, HotKey, Modifiers};

/// Pause or resume Tells everywhere.
pub const DEFAULT_PAUSE_ALL: &str = "Ctrl+Alt+Shift+T";
/// Pause or resume Tells in the app in front (remembered per app).
pub const DEFAULT_PAUSE_APP: &str = "Ctrl+Alt+Shift+A";

/// A shortcut: modifiers and one key (a letter, digit or F-key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Cmd on the Mac, the Windows key on Windows.
    pub cmd: bool,
    pub key: Code,
}

/// Letters, digits and F-keys, with their names.
const KEYS: [(Code, &str); 48] = [
    (Code::KeyA, "A"), (Code::KeyB, "B"), (Code::KeyC, "C"), (Code::KeyD, "D"),
    (Code::KeyE, "E"), (Code::KeyF, "F"), (Code::KeyG, "G"), (Code::KeyH, "H"),
    (Code::KeyI, "I"), (Code::KeyJ, "J"), (Code::KeyK, "K"), (Code::KeyL, "L"),
    (Code::KeyM, "M"), (Code::KeyN, "N"), (Code::KeyO, "O"), (Code::KeyP, "P"),
    (Code::KeyQ, "Q"), (Code::KeyR, "R"), (Code::KeyS, "S"), (Code::KeyT, "T"),
    (Code::KeyU, "U"), (Code::KeyV, "V"), (Code::KeyW, "W"), (Code::KeyX, "X"),
    (Code::KeyY, "Y"), (Code::KeyZ, "Z"),
    (Code::Digit0, "0"), (Code::Digit1, "1"), (Code::Digit2, "2"), (Code::Digit3, "3"),
    (Code::Digit4, "4"), (Code::Digit5, "5"), (Code::Digit6, "6"), (Code::Digit7, "7"),
    (Code::Digit8, "8"), (Code::Digit9, "9"),
    (Code::F1, "F1"), (Code::F2, "F2"), (Code::F3, "F3"), (Code::F4, "F4"),
    (Code::F5, "F5"), (Code::F6, "F6"), (Code::F7, "F7"), (Code::F8, "F8"),
    (Code::F9, "F9"), (Code::F10, "F10"), (Code::F11, "F11"), (Code::F12, "F12"),
];

fn key_name(c: Code) -> &'static str {
    KEYS.iter().find(|(k, _)| *k == c).map_or("?", |(_, n)| n)
}

/// A key by its name ("T", "5", "F7"), if it's one shortcuts can use.
pub fn key_named(name: &str) -> Option<Code> {
    KEYS.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)).map(|(k, _)| *k)
}

#[allow(dead_code)] // each platform's recorder uses one of these
impl Shortcut {
    /// "Ctrl+Alt+Shift+T" (also "Option", "Command"/"Cmd", "Win"). None
    /// for an empty or unusable string.
    pub fn parse(s: &str) -> Option<Shortcut> {
        let mut sc = Shortcut { ctrl: false, alt: false, shift: false, cmd: false, key: Code::KeyA };
        let mut key = None;
        for t in s.split('+').map(str::trim) {
            match t.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => sc.ctrl = true,
                "alt" | "option" | "opt" => sc.alt = true,
                "shift" => sc.shift = true,
                "cmd" | "command" | "win" | "super" | "meta" => sc.cmd = true,
                _ if key.is_none() => key = Some(key_named(t)?),
                _ => return None,
            }
        }
        sc.key = key?;
        sc.usable().then_some(sc)
    }

    /// Needs Ctrl, Alt or Cmd: Shift alone (or no modifier) would take
    /// away a key people type with.
    pub fn usable(&self) -> bool {
        (self.ctrl || self.alt || self.cmd) && key_name(self.key) != "?"
    }

    /// How it's stored: "Ctrl+Alt+Shift+T".
    pub fn canonical(&self) -> String {
        let mut s = String::new();
        for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.cmd, "Cmd")] {
            if on {
                s.push_str(name);
                s.push('+');
            }
        }
        s.push_str(key_name(self.key));
        s
    }

    /// As people see it: "⌃⌥⇧T" on the Mac, "Ctrl+Alt+Shift+T" on Windows.
    pub fn label(&self) -> String {
        if cfg!(target_os = "macos") {
            let mut s = String::new();
            for (on, sym) in [(self.ctrl, '⌃'), (self.alt, '⌥'), (self.shift, '⇧'), (self.cmd, '⌘')] {
                if on {
                    s.push(sym);
                }
            }
            s.push_str(key_name(self.key));
            s
        } else {
            let mut s = String::new();
            for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.cmd, "Win")] {
                if on {
                    s.push_str(name);
                    s.push('+');
                }
            }
            s.push_str(key_name(self.key));
            s
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        let mut m = Modifiers::empty();
        if self.ctrl {
            m |= Modifiers::CONTROL;
        }
        if self.alt {
            m |= Modifiers::ALT;
        }
        if self.shift {
            m |= Modifiers::SHIFT;
        }
        if self.cmd {
            m |= Modifiers::META;
        }
        m
    }

    pub fn hotkey(&self) -> HotKey {
        HotKey::new(Some(self.modifiers()), self.key)
    }

    /// For the menu item, which shows it.
    pub fn accelerator(&self) -> tray_icon::menu::accelerator::Accelerator {
        tray_icon::menu::accelerator::Accelerator::new(self.modifiers(), self.key)
    }
}

/// The key for a Mac virtual key code (kVK_*; physical positions, ANSI
/// layout, as the system shortcut matches them).
#[cfg(target_os = "macos")]
pub fn from_mac_keycode(k: u16) -> Option<Code> {
    use Code::*;
    Some(match k {
        0x00 => KeyA, 0x01 => KeyS, 0x02 => KeyD, 0x03 => KeyF, 0x04 => KeyH,
        0x05 => KeyG, 0x06 => KeyZ, 0x07 => KeyX, 0x08 => KeyC, 0x09 => KeyV,
        0x0B => KeyB, 0x0C => KeyQ, 0x0D => KeyW, 0x0E => KeyE, 0x0F => KeyR,
        0x10 => KeyY, 0x11 => KeyT, 0x12 => Digit1, 0x13 => Digit2, 0x14 => Digit3,
        0x15 => Digit4, 0x16 => Digit6, 0x17 => Digit5, 0x19 => Digit9, 0x1A => Digit7,
        0x1C => Digit8, 0x1D => Digit0, 0x1F => KeyO, 0x20 => KeyU, 0x22 => KeyI,
        0x23 => KeyP, 0x25 => KeyL, 0x26 => KeyJ, 0x28 => KeyK, 0x2D => KeyN,
        0x2E => KeyM,
        0x7A => F1, 0x78 => F2, 0x63 => F3, 0x76 => F4, 0x60 => F5, 0x61 => F6,
        0x62 => F7, 0x64 => F8, 0x65 => F9, 0x6D => F10, 0x67 => F11, 0x6F => F12,
        _ => return None,
    })
}

/// The key for a Windows virtual-key code (letters, digits, F1-F12).
#[cfg(windows)]
pub fn from_vk(vk: u32) -> Option<Code> {
    let name = match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from(vk as u8).to_string(),
        0x70..=0x7B => format!("F{}", vk - 0x70 + 1),
        _ => return None,
    };
    key_named(&name)
}

/// What a shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    PauseAll,
    PauseApp,
}

/// The two shortcuts registered with the system, and which is which.
pub struct Registered {
    manager: Option<global_hotkey::GlobalHotKeyManager>,
    keys: Vec<(HotKey, Action)>,
}

impl Registered {
    /// Must be made on the main thread (it receives the key presses).
    pub fn new() -> Self {
        let manager = match global_hotkey::GlobalHotKeyManager::new() {
            Ok(m) => Some(m),
            Err(e) => {
                crate::tlog!("shortcuts: {e}");
                None
            }
        };
        Self { manager, keys: Vec::new() }
    }

    /// Replace the registered shortcuts. Returns, per action, an error
    /// message for a shortcut that couldn't be registered (another app has
    /// it, or the same shortcut is given twice).
    pub fn set(&mut self, all: Option<Shortcut>, app: Option<Shortcut>) -> Vec<(Action, String)> {
        self.clear();
        let mut errors = Vec::new();
        let Some(m) = &self.manager else {
            return errors;
        };
        for (sc, action) in [(all, Action::PauseAll), (app, Action::PauseApp)] {
            let Some(sc) = sc else { continue };
            let hk = sc.hotkey();
            if self.keys.iter().any(|(k, _)| k.id() == hk.id()) {
                errors.push((action, "The other shortcut already uses this".to_string()));
                continue;
            }
            match m.register(hk) {
                Ok(()) => self.keys.push((hk, action)),
                Err(e) => {
                    crate::tlog!("shortcuts: {} not registered: {e}", sc.canonical());
                    errors.push((action, "Another app already uses this shortcut".to_string()));
                }
            }
        }
        errors
    }

    /// Unregister both (while one is being recorded, so the key press
    /// reaches the recorder).
    pub fn clear(&mut self) {
        if let Some(m) = &self.manager {
            for (k, _) in self.keys.drain(..) {
                let _ = m.unregister(k);
            }
        }
        self.keys.clear();
    }

    pub fn action(&self, id: u32) -> Option<Action> {
        self.keys.iter().find(|(k, _)| k.id() == id).map(|(_, a)| *a)
    }
}

/// Call `f` with the hotkey id each time a registered shortcut is
/// pressed (not released). It may run on any thread.
pub fn on_pressed(f: impl Fn(u32) + Send + Sync + 'static) {
    global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |e: global_hotkey::GlobalHotKeyEvent| {
        if e.state() == global_hotkey::HotKeyState::Pressed {
            f(e.id());
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_parse_and_round_trip() {
        for d in [DEFAULT_PAUSE_ALL, DEFAULT_PAUSE_APP] {
            let s = Shortcut::parse(d).expect(d);
            assert_eq!(s.canonical(), d);
            assert!(s.ctrl && s.alt && s.shift && !s.cmd);
        }
        assert_ne!(
            Shortcut::parse(DEFAULT_PAUSE_ALL).unwrap().hotkey().id(),
            Shortcut::parse(DEFAULT_PAUSE_APP).unwrap().hotkey().id()
        );
    }

    #[test]
    fn spellings_and_rejects() {
        let s = Shortcut::parse("option + command + f7").unwrap();
        assert_eq!(s.canonical(), "Alt+Cmd+F7");
        assert_eq!(Shortcut::parse("Win+Shift+5").unwrap().canonical(), "Shift+Cmd+5");
        assert!(Shortcut::parse("").is_none());
        assert!(Shortcut::parse("Shift+T").is_none(), "Shift alone");
        assert!(Shortcut::parse("T").is_none());
        assert!(Shortcut::parse("Ctrl+T+U").is_none());
        assert!(Shortcut::parse("Ctrl+Space").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_keycodes_cover_every_key() {
        let mut seen: Vec<Code> = (0u16..0x80).filter_map(from_mac_keycode).collect();
        seen.sort_by_key(|c| key_name(*c));
        seen.dedup();
        assert_eq!(seen.len(), KEYS.len());
        assert_eq!(from_mac_keycode(0x11), Some(Code::KeyT));
        assert_eq!(from_mac_keycode(0x00), Some(Code::KeyA));
    }

    #[test]
    fn labels() {
        let s = Shortcut::parse(DEFAULT_PAUSE_ALL).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(s.label(), "⌃⌥⇧T");
        } else {
            assert_eq!(s.label(), "Ctrl+Alt+Shift+T");
        }
    }
}
