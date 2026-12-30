//! Configurable keyboard shortcuts and Linux/Windows shortcut styles.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;

use anyhow::{bail, Result};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use winit::keyboard::{Key as WinitKey, NamedKey};

use crate::term::input::Mods;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShortcutStyle {
    /// Traditional terminal style (default): Ctrl+C always interrupts; copy
    /// uses the configured `copy` bindings (Ctrl+Shift+C)/Ctrl+Shift+Insert).
    #[default]
    Linux,
    /// Windows Terminal style: plain Ctrl+C copies when there is a selection,
    /// otherwise it falls through to the terminal as an interrupt.
    Windows,
}

/// One or more key chords bound to an action. TOML accepts either a single
/// string or an array of strings; empty means disabled.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyList(pub Vec<String>);

impl KeyList {
    pub fn from_strings(items: impl IntoIterator<Item = String>) -> Self {
        Self(
            items
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    }

    pub fn first(&self) -> &str {
        self.0.first().map(String::as_str).unwrap_or("")
    }
}

impl Serialize for KeyList {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self.0.len() {
            0 => serializer.serialize_str(""),
            1 => serializer.serialize_str(&self.0[0]),
            _ => self.0.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for KeyList {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct KeyListVisitor;
        impl<'de> Visitor<'de> for KeyListVisitor {
            type Value = KeyList;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a key chord string or an array of key chord strings")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(KeyList::from_strings([v.to_string()]))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(KeyList::from_strings([v]))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while let Some(s) = seq.next_element::<String>()? {
                    items.push(s);
                }
                Ok(KeyList::from_strings(items))
            }
        }
        deserializer.deserialize_any(KeyListVisitor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Overview,
    Copy,
    Paste,
    SelectAll,
    OpenLink,
    CopyPath,
    CopyOutput,
    Find,
    Menu,
    PrevTab,
    NextTab,
    PageUp,
    PageDown,
    ScrollTop,
    ScrollBottom,
    PromptPrev,
    PromptNext,
    CommandPrev,
    CommandNext,
    NewTab,
    CloseTab,
}

impl KeyAction {
    pub fn is_global(self) -> bool {
        matches!(
            self,
            Self::Overview | Self::Copy | Self::PrevTab | Self::NextTab
        )
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::SelectAll => "select_all",
            Self::OpenLink => "open_link",
            Self::CopyPath => "copy_path",
            Self::CopyOutput => "copy_output",
            Self::Find => "find",
            Self::Menu => "menu",
            Self::PrevTab => "prev_tab",
            Self::NextTab => "next_tab",
            Self::PageUp => "page_up",
            Self::PageDown => "page_down",
            Self::ScrollTop => "scroll_top",
            Self::ScrollBottom => "scroll_bottom",
            Self::PromptPrev => "prompt_prev",
            Self::PromptNext => "prompt_next",
            Self::CommandPrev => "command_prev",
            Self::CommandNext => "command_next",
            Self::NewTab => "new_tab",
            Self::CloseTab => "close_tab",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeybindingsConfig {
    /// `linux` (default) or `windows`; see [`ShortcutStyle`].
    pub style: ShortcutStyle,
    pub overview: KeyList,
    pub copy: KeyList,
    pub paste: KeyList,
    pub select_all: KeyList,
    pub open_link: KeyList,
    pub copy_path: KeyList,
    pub copy_output: KeyList,
    pub find: KeyList,
    pub menu: KeyList,
    pub prev_tab: KeyList,
    pub next_tab: KeyList,
    pub page_up: KeyList,
    pub page_down: KeyList,
    pub scroll_top: KeyList,
    pub scroll_bottom: KeyList,
    pub prompt_prev: KeyList,
    pub prompt_next: KeyList,
    pub command_prev: KeyList,
    pub command_next: KeyList,
    pub new_tab: KeyList,
    pub close_tab: KeyList,
}

impl Default for KeybindingsConfig {
    fn default() -> Self {
        let list = |s: &[&str]| KeyList::from_strings(s.iter().map(|s| (*s).to_string()));
        Self {
            style: ShortcutStyle::Linux,
            overview: list(&["Ctrl+Shift+O"]),
            copy: list(&["Ctrl+Shift+C", "Ctrl+Shift+Insert"]),
            paste: list(&["Ctrl+Shift+V"]),
            select_all: list(&["Ctrl+Shift+A"]),
            open_link: list(&["Ctrl+Shift+U"]),
            copy_path: list(&["Ctrl+Shift+P"]),
            copy_output: list(&["Ctrl+Shift+X"]),
            find: list(&["Ctrl+Shift+F"]),
            menu: list(&["Shift+F10", "ContextMenu"]),
            prev_tab: list(&["Ctrl+Shift+Left"]),
            next_tab: list(&["Ctrl+Shift+Right"]),
            page_up: list(&["Shift+PageUp"]),
            page_down: list(&["Shift+PageDown"]),
            scroll_top: list(&["Ctrl+Shift+Home"]),
            scroll_bottom: list(&["Ctrl+Shift+End"]),
            prompt_prev: list(&["Ctrl+Shift+Up"]),
            prompt_next: list(&["Ctrl+Shift+Down"]),
            command_prev: list(&["Ctrl+Shift+PageUp"]),
            command_next: list(&["Ctrl+Shift+PageDown"]),
            new_tab: KeyList::default(),
            close_tab: KeyList::default(),
        }
    }
}

impl KeybindingsConfig {
    pub fn bindings(&self) -> [(KeyAction, &KeyList); 21] {
        [
            (KeyAction::Overview, &self.overview),
            (KeyAction::Copy, &self.copy),
            (KeyAction::Paste, &self.paste),
            (KeyAction::SelectAll, &self.select_all),
            (KeyAction::OpenLink, &self.open_link),
            (KeyAction::CopyPath, &self.copy_path),
            (KeyAction::CopyOutput, &self.copy_output),
            (KeyAction::Find, &self.find),
            (KeyAction::Menu, &self.menu),
            (KeyAction::PrevTab, &self.prev_tab),
            (KeyAction::NextTab, &self.next_tab),
            (KeyAction::PageUp, &self.page_up),
            (KeyAction::PageDown, &self.page_down),
            (KeyAction::ScrollTop, &self.scroll_top),
            (KeyAction::ScrollBottom, &self.scroll_bottom),
            (KeyAction::PromptPrev, &self.prompt_prev),
            (KeyAction::PromptNext, &self.prompt_next),
            (KeyAction::CommandPrev, &self.command_prev),
            (KeyAction::CommandNext, &self.command_next),
            (KeyAction::NewTab, &self.new_tab),
            (KeyAction::CloseTab, &self.close_tab),
        ]
    }

    pub fn validate(&self) -> Result<()> {
        let mut seen: HashMap<String, &'static str> = HashMap::new();
        for (action, list) in self.bindings() {
            for spec in &list.0 {
                let chord = parse_chord(spec).map_err(|e| {
                    anyhow::anyhow!("keybindings.{}: invalid key {spec:?}: {e}", action.name())
                })?;
                let key = chord.canonical();
                if let Some(prev) = seen.insert(key, action.name()) {
                    bail!(
                        "keybindings.{} and keybindings.{} both bind {:?}",
                        prev,
                        action.name(),
                        spec.trim()
                    );
                }
            }
        }
        Ok(())
    }

    /// Find the configured action matching the current modifiers/key. When
    /// `global_only` is true, only actions dispatched before the overview/menu
    /// handling are considered.
    pub fn action_for(&self, mods: Mods, key: &str, global_only: bool) -> Option<KeyAction> {
        for (action, list) in self.bindings() {
            if action.is_global() != global_only {
                continue;
            }
            for spec in &list.0 {
                if let Ok(chord) = parse_chord(spec) {
                    if chord.matches(mods, key) {
                        return Some(action);
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub super_key: bool,
    pub key: String,
}

impl KeyChord {
    pub fn matches(&self, mods: Mods, key: &str) -> bool {
        self.ctrl == mods.ctrl
            && self.shift == mods.shift
            && self.alt == mods.alt
            && self.super_key == mods.super_key
            && self.key == key
    }

    pub fn canonical(&self) -> String {
        format!(
            "{}{}{}{}:{}",
            self.ctrl as u8, self.shift as u8, self.alt as u8, self.super_key as u8, self.key
        )
    }
}

pub fn parse_chord(spec: &str) -> std::result::Result<KeyChord, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("empty key binding".into());
    }
    let tokens: Vec<&str> = if trimmed == "+" {
        vec!["+"]
    } else if trimmed.ends_with("++") {
        let mut parts: Vec<&str> = trimmed[..trimmed.len() - 2].split('+').collect();
        parts.push("+");
        parts
    } else {
        trimmed.split('+').collect()
    };
    if tokens.is_empty() {
        return Err("missing key".into());
    }
    let mut chord = KeyChord {
        ctrl: false,
        shift: false,
        alt: false,
        super_key: false,
        key: String::new(),
    };
    let last = tokens.len() - 1;
    for (idx, raw) in tokens.iter().enumerate() {
        let token = raw.trim();
        if idx < last {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => chord.ctrl = true,
                "shift" => chord.shift = true,
                "alt" | "option" | "opt" => chord.alt = true,
                "super" | "meta" | "win" | "cmd" | "command" => chord.super_key = true,
                "" => return Err("empty modifier".into()),
                other => return Err(format!("unknown modifier {other:?}")),
            }
        } else {
            chord.key = canonical_key_token(token)?;
        }
    }
    if chord.key.is_empty() {
        return Err("missing key".into());
    }
    Ok(chord)
}

fn canonical_key_token(token: &str) -> std::result::Result<String, String> {
    let token = token.trim();
    if token.is_empty() {
        return Err("missing key".into());
    }
    let lower = token.to_ascii_lowercase();
    let alias = match lower.as_str() {
        "left" | "arrowleft" => Some("left"),
        "right" | "arrowright" => Some("right"),
        "up" | "arrowup" => Some("up"),
        "down" | "arrowdown" => Some("down"),
        "pageup" | "pgup" => Some("pageup"),
        "pagedown" | "pgdn" | "pgdown" => Some("pagedown"),
        "home" => Some("home"),
        "end" => Some("end"),
        "insert" | "ins" => Some("insert"),
        "delete" | "del" => Some("delete"),
        "backspace" | "bs" => Some("backspace"),
        "tab" => Some("tab"),
        "enter" | "return" => Some("enter"),
        "escape" | "esc" => Some("escape"),
        "space" | "spacebar" => Some("space"),
        "contextmenu" | "menu" | "apps" | "application" => Some("contextmenu"),
        "printscreen" | "prtsc" => Some("printscreen"),
        "pause" => Some("pause"),
        "plus" => Some("+"),
        "minus" => Some("-"),
        "equal" | "equals" => Some("="),
        "comma" => Some(","),
        "period" | "dot" => Some("."),
        "slash" => Some("/"),
        "backslash" => Some("\\"),
        "semicolon" => Some(";"),
        "quote" | "apostrophe" => Some("'"),
        "backquote" | "backtick" | "grave" => Some("`"),
        "bracketleft" | "leftbracket" => Some("["),
        "bracketright" | "rightbracket" => Some("]"),
        _ => None,
    };
    if let Some(a) = alias {
        return Ok(a.to_string());
    }
    if let Some(num) = lower.strip_prefix('f') {
        if let Ok(n) = num.parse::<u8>() {
            if (1..=24).contains(&n) && num == n.to_string() {
                return Ok(format!("f{n}"));
            }
        }
    }
    let mut chars = token.chars();
    let Some(ch) = chars.next() else {
        return Err("missing key".into());
    };
    if chars.next().is_some() {
        return Err(format!("unknown key {token:?}"));
    }
    if ch == ' ' {
        return Ok("space".to_string());
    }
    let lower_ch = if ch.is_ascii_alphabetic() {
        ch.to_ascii_lowercase()
    } else {
        ch
    };
    Ok(lower_ch.to_string())
}

/// Normalize a winit key (prefer `key_without_modifiers()` for letter/symbol
/// chords) to the canonical name used by config keybindings.
pub fn normalize_winit_key(key: &WinitKey) -> Option<String> {
    match key {
        WinitKey::Character(s) => {
            let ch = s.chars().next()?;
            if ch == ' ' {
                Some("space".to_string())
            } else if ch.is_ascii_alphabetic() {
                Some(ch.to_ascii_lowercase().to_string())
            } else {
                Some(ch.to_string())
            }
        }
        WinitKey::Named(n) => normalize_named_key(*n),
        _ => None,
    }
}

fn normalize_named_key(n: NamedKey) -> Option<String> {
    let name = match n {
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::Insert => "insert",
        NamedKey::Delete => "delete",
        NamedKey::Backspace => "backspace",
        NamedKey::Tab => "tab",
        NamedKey::Enter => "enter",
        NamedKey::Escape => "escape",
        NamedKey::Space => "space",
        NamedKey::ContextMenu => "contextmenu",
        NamedKey::PrintScreen => "printscreen",
        NamedKey::Pause => "pause",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F9 => "f9",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        NamedKey::F13 => "f13",
        NamedKey::F14 => "f14",
        NamedKey::F15 => "f15",
        NamedKey::F16 => "f16",
        NamedKey::F17 => "f17",
        NamedKey::F18 => "f18",
        NamedKey::F19 => "f19",
        NamedKey::F20 => "f20",
        NamedKey::F21 => "f21",
        NamedKey::F22 => "f22",
        NamedKey::F23 => "f23",
        NamedKey::F24 => "f24",
        _ => return None,
    };
    Some(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(ctrl: bool, shift: bool, alt: bool, super_key: bool) -> Mods {
        Mods {
            ctrl,
            shift,
            alt,
            super_key,
        }
    }

    #[test]
    fn parses_and_matches_chords() {
        let chord = parse_chord("Ctrl+Shift+C").unwrap();
        assert!(chord.matches(mods(true, true, false, false), "c"));
        assert!(!chord.matches(mods(true, false, false, false), "c"));
        let plus = parse_chord("Ctrl++").unwrap();
        assert!(plus.ctrl && plus.key == "+");
        let f10 = parse_chord("Shift+F10").unwrap();
        assert!(f10.shift && f10.key == "f10");
        assert_eq!(parse_chord("ArrowLeft").unwrap().key, "left");
        assert!(parse_chord("Ctrl+NotAKey").is_err());
        assert!(parse_chord("Hyper+C").is_err());
    }

    #[test]
    fn defaults_validate_and_detect_duplicates() {
        let cfg = KeybindingsConfig::default();
        assert_eq!(cfg.style, ShortcutStyle::Linux);
        assert!(cfg.validate().is_ok());
        let mut bad = cfg.clone();
        bad.find = KeyList::from_strings(["Ctrl+Shift+C".to_string()]);
        assert!(bad.validate().is_err());
    }
}
