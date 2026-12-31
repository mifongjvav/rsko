//! Keyboard encoding: legacy VT sequences plus the Kitty keyboard protocol.
//!
//! SPDX-License-Identifier: MPL-2.0

use super::*;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl Mods {
    pub fn bits(self) -> u8 {
        (self.shift as u8)
            | ((self.alt as u8) << 1)
            | ((self.ctrl as u8) << 2)
            | ((self.super_key as u8) << 3)
    }

    pub fn any(self) -> bool {
        self.bits() != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialKey {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    Backspace,
    Enter,
    Tab,
    Escape,
    F(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Char(String),
    Special(SpecialKey),
}

#[derive(Debug, Clone)]
pub struct KeyInput {
    pub key: Key,
    pub mods: Mods,
    pub kind: EventKind,
    /// Text produced by this key event (after layout and Shift/AltGr).
    pub text: Option<String>,
    /// The shifted version of the key, if Shift is held.
    pub shifted: Option<char>,
    /// The key in the current layout without modifiers (and, when available,
    /// the base PC-101 key for alternate-key reporting).
    pub base: Option<char>,
    pub keypad: bool,
}

const KITTY_DISAMBIGUATE: u8 = 1;
const KITTY_REPORT_EVENTS: u8 = 2;
const KITTY_REPORT_ALTERNATES: u8 = 4;
const KITTY_REPORT_ALL_KEYS: u8 = 8;
const KITTY_REPORT_TEXT: u8 = 16;
const KITTY_REPORT_SERIAL: u8 = 32;

struct KittyFlags {
    disambiguate: bool,
    events: bool,
    alternates: bool,
    all_keys: bool,
    text: bool,
    serial: bool,
}

impl KittyFlags {
    fn new(raw: u8) -> Self {
        Self {
            disambiguate: raw & KITTY_DISAMBIGUATE != 0,
            events: raw & KITTY_REPORT_EVENTS != 0,
            alternates: raw & KITTY_REPORT_ALTERNATES != 0,
            all_keys: raw & KITTY_REPORT_ALL_KEYS != 0,
            text: raw & KITTY_REPORT_TEXT != 0,
            serial: raw & KITTY_REPORT_SERIAL != 0,
        }
    }
}

fn event_suffix(kind: EventKind, report_events: bool) -> Option<u8> {
    if !report_events {
        return None;
    }
    match kind {
        EventKind::Press => None,
        EventKind::Repeat => Some(2),
        EventKind::Release => Some(3),
    }
}

fn modifier_param(mods: Mods, kind: EventKind, report_events: bool) -> String {
    let m = 1 + mods.bits() as u32;
    match event_suffix(kind, report_events) {
        Some(ev) => format!("{m}:{ev}"),
        None => m.to_string(),
    }
}

fn csi_u(
    term: &mut Terminal,
    flags: &KittyFlags,
    code: u32,
    mods: Mods,
    kind: EventKind,
    shifted: Option<char>,
    base_layout: Option<char>,
    text: Option<&str>,
) -> Vec<u8> {
    let mut main = code.to_string();
    if flags.alternates {
        // The main code is the unshifted key. A shifted key is reported only
        // when Shift is held; a base-layout key only when it differs.
        let shifted_code = if mods.shift {
            shifted.map(|c| c as u32).filter(|c| *c != code)
        } else {
            None
        };
        let base_code = base_layout
            .map(|c| c as u32)
            .filter(|c| *c != code && Some(*c) != shifted_code);
        if shifted_code.is_some() || base_code.is_some() {
            main.push(':');
            if let Some(sc) = shifted_code {
                main.push_str(&sc.to_string());
            }
            if let Some(bc) = base_code {
                main.push(':');
                main.push_str(&bc.to_string());
            }
        }
    }

    let mod_field = modifier_param(mods, kind, flags.events);

    let text_field: Option<String> = if flags.text {
        text.and_then(|t| {
            let cps: Vec<String> = t
                .chars()
                .filter(|c| {
                    let v = *c as u32;
                    !(v < 0x20 || (0x7F..=0x9F).contains(&v))
                })
                .map(|c| (c as u32).to_string())
                .collect();
            if cps.is_empty() {
                None
            } else {
                Some(cps.join(":"))
            }
        })
    } else {
        None
    };

    let serial = if flags.serial {
        term.key_serial = term.key_serial.wrapping_add(1);
        Some(term.key_serial)
    } else {
        None
    };

    let mut out = String::from("\x1b[");
    out.push_str(&main);
    match (&text_field, serial) {
        (Some(t), Some(s)) => {
            out.push(';');
            out.push_str(&mod_field);
            out.push(';');
            out.push_str(t);
            out.push(';');
            out.push_str(&s.to_string());
        }
        (Some(t), None) => {
            out.push(';');
            out.push_str(&mod_field);
            out.push(';');
            out.push_str(t);
        }
        (None, Some(s)) => {
            out.push(';');
            out.push_str(&mod_field);
            out.push_str(";;");
            out.push_str(&s.to_string());
        }
        (None, None) => {
            if mod_field != "1" {
                out.push(';');
                out.push_str(&mod_field);
            }
        }
    }
    out.push('u');
    out.into_bytes()
}

fn csi_functional(
    term: &mut Terminal,
    flags: &KittyFlags,
    prefix: u32,
    final_byte: u8,
    mods: Mods,
    kind: EventKind,
) -> Vec<u8> {
    let serial = if flags.serial {
        term.key_serial = term.key_serial.wrapping_add(1);
        Some(term.key_serial)
    } else {
        None
    };
    let mod_field = modifier_param(mods, kind, flags.events);
    // F1-F4 must keep their numeric prefix in CSI form (CSI P would be a DCS
    // introducer, not a key).
    let force_prefix = matches!(final_byte, b'P' | b'Q' | b'R' | b'S');
    let needs_params = force_prefix
        || mods.any()
        || event_suffix(kind, flags.events).is_some()
        || serial.is_some();
    let mut out = String::from("\x1b[");
    if !needs_params {
        // No modifiers: omit the default prefix (1) as per the spec.
        out.push(final_byte as char);
    } else {
        out.push_str(&prefix.to_string());
        out.push(';');
        out.push_str(&mod_field);
        if let Some(s) = serial {
            out.push_str(";;");
            out.push_str(&s.to_string());
        }
        out.push(final_byte as char);
    }
    out.into_bytes()
}

fn tilde_functional(
    term: &mut Terminal,
    flags: &KittyFlags,
    code: u32,
    mods: Mods,
    kind: EventKind,
) -> Vec<u8> {
    let serial = if flags.serial {
        term.key_serial = term.key_serial.wrapping_add(1);
        Some(term.key_serial)
    } else {
        None
    };
    let mod_field = modifier_param(mods, kind, flags.events);
    let mut out = String::from("\x1b[");
    out.push_str(&code.to_string());
    if mods.any() || event_suffix(kind, flags.events).is_some() || serial.is_some() {
        out.push(';');
        out.push_str(&mod_field);
        if let Some(s) = serial {
            out.push_str(";;");
            out.push_str(&s.to_string());
        }
    }
    out.push('~');
    out.into_bytes()
}

/// Encode one key event for the terminal application. Returns `None` for
/// events that should be suppressed (e.g. key releases without kitty event
/// reporting).
pub fn encode_key(term: &mut Terminal, input: &KeyInput) -> Option<Vec<u8>> {
    let raw_flags = term.kitty_keyboard_flags();
    let flags = KittyFlags::new(raw_flags);
    let kind = input.kind;

    // Key releases are only reported when the kitty protocol asks for events.
    if kind == EventKind::Release && !flags.events {
        return None;
    }

    match &input.key {
        Key::Special(sk) => encode_special(term, &flags, *sk, input),
        Key::Char(s) => {
            let logical = s.chars().next()?;
            encode_char(term, &flags, logical, s, input)
        }
    }
}

fn encode_special(
    term: &mut Terminal,
    flags: &KittyFlags,
    key: SpecialKey,
    input: &KeyInput,
) -> Option<Vec<u8>> {
    let mods = input.mods;
    let kind = input.kind;

    match key {
        SpecialKey::Escape => {
            if flags.all_keys || flags.disambiguate {
                return Some(csi_u(term, flags, 27, mods, kind, None, None, None));
            }
            if kind == EventKind::Release {
                return None;
            }
            let mut out = Vec::new();
            if mods.alt {
                out.push(0x1b);
            }
            out.push(0x1b);
            Some(out)
        }
        SpecialKey::Enter => {
            if input.keypad && term.modes.app_keypad && !mods.any() {
                if kind == EventKind::Release {
                    return None;
                }
                return Some(b"\x1bOM".to_vec());
            }
            if flags.all_keys {
                return Some(csi_u(term, flags, 13, mods, kind, None, None, None));
            }
            // Enter/Tab/Backspace keep legacy encodings so `reset` works if an
            // app crashes while leaving enhanced mode active.
            if kind == EventKind::Release {
                return None;
            }
            let mut out = Vec::new();
            if mods.alt {
                out.push(0x1b);
            }
            out.push(b'\r');
            Some(out)
        }
        SpecialKey::Tab => {
            if flags.all_keys {
                return Some(csi_u(term, flags, 9, mods, kind, None, None, None));
            }
            if kind == EventKind::Release {
                return None;
            }
            if mods.shift {
                let mut out = Vec::new();
                if mods.alt {
                    out.push(0x1b);
                }
                out.extend_from_slice(b"\x1b[Z");
                Some(out)
            } else {
                let mut out = Vec::new();
                if mods.alt {
                    out.push(0x1b);
                }
                out.push(b'\t');
                Some(out)
            }
        }
        SpecialKey::Backspace => {
            if flags.all_keys {
                return Some(csi_u(term, flags, 127, mods, kind, None, None, None));
            }
            if kind == EventKind::Release {
                return None;
            }
            let mut out = Vec::new();
            if mods.alt {
                out.push(0x1b);
            }
            if mods.ctrl {
                out.push(0x08);
            } else {
                out.push(0x7f);
            }
            Some(out)
        }
        _ => {
            if kind == EventKind::Release && !flags.events {
                return None;
            }
            let no_mods = !mods.any();
            let app_cursor = term.modes.app_cursor_keys;

            // Letter finals: arrows, Home, End, F1-F4.
            let letter: Option<(u8, u32, bool)> = match key {
                SpecialKey::Up => Some((b'A', 1, true)),
                SpecialKey::Down => Some((b'B', 1, true)),
                SpecialKey::Right => Some((b'C', 1, true)),
                SpecialKey::Left => Some((b'D', 1, true)),
                SpecialKey::Home => Some((b'H', 1, true)),
                SpecialKey::End => Some((b'F', 1, true)),
                SpecialKey::F(1) => Some((b'P', 1, false)),
                SpecialKey::F(2) => Some((b'Q', 1, false)),
                SpecialKey::F(3) => Some((b'R', 1, false)),
                SpecialKey::F(4) => Some((b'S', 1, false)),
                _ => None,
            };
            if let Some((final_byte, _, cursor_affected)) = letter {
                // Without modifiers, legacy forms use SS3 in cursor-key mode
                // (arrows/Home/End) and for F1-F4.
                if !flags.events
                    && no_mods
                    && (app_cursor
                        || final_byte == b'P'
                        || final_byte == b'Q'
                        || final_byte == b'R'
                        || final_byte == b'S')
                {
                    // F1-F4 always use SS3 in legacy mode. With kitty event
                    // reporting enabled, release/repeat events must use the
                    // CSI functional form with the event suffix instead of
                    // emitting another plain SS3 key press.
                    if cursor_affected && app_cursor || matches!(key, SpecialKey::F(1..=4)) {
                        let mut out = vec![0x1b, b'O', final_byte];
                        if flags.serial {
                            // Serial flag only applies to escape-code events; include
                            // parameters so the serial field exists.
                            term.key_serial = term.key_serial.wrapping_add(1);
                            out = format!("\x1b[1;1;;{}{}", term.key_serial, final_byte as char)
                                .into_bytes();
                        }
                        return Some(out);
                    }
                }
                return Some(csi_functional(term, flags, 1, final_byte, mods, kind));
            }

            // Tilde finals.
            let code: u32 = match key {
                SpecialKey::Insert => 2,
                SpecialKey::Delete => 3,
                SpecialKey::PageUp => 5,
                SpecialKey::PageDown => 6,
                SpecialKey::F(5) => 15,
                SpecialKey::F(6) => 17,
                SpecialKey::F(7) => 18,
                SpecialKey::F(8) => 19,
                SpecialKey::F(9) => 20,
                SpecialKey::F(10) => 21,
                SpecialKey::F(11) => 23,
                SpecialKey::F(12) => 24,
                SpecialKey::F(_) => return None,
                _ => return None,
            };
            Some(tilde_functional(term, flags, code, mods, kind))
        }
    }
}

fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c {
        ' ' | '@' => 0,
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '[' => 27,
        '\\' => 28,
        ']' => 29,
        '^' => 30,
        '_' => 31,
        '?' => 127,
        '/' => 31,
        '~' => 30,
        // Kitty's superset mapping for digits/punctuation (keeps editors like
        // Neovim able to bind Ctrl+2, Ctrl+6, etc.).
        '2' => 0,
        '3' => 27,
        '4' => 28,
        '5' => 29,
        '6' => 30,
        '7' => 31,
        '8' => 127,
        '0' => b'0',
        '1' => b'1',
        '9' => b'9',
        _ => return None,
    })
}

fn encode_char(
    term: &mut Terminal,
    flags: &KittyFlags,
    logical: char,
    logical_str: &str,
    input: &KeyInput,
) -> Option<Vec<u8>> {
    let mods = input.mods;
    let kind = input.kind;

    // The main key code is the unshifted key: prefer the layout's base key,
    // lowercasing letters (kitty protocol: Shift+a is code 97, not 65).
    let base = input
        .base
        .or_else(|| {
            if logical.is_ascii_alphabetic() {
                Some(logical.to_ascii_lowercase())
            } else {
                Some(logical)
            }
        })
        .unwrap_or(logical);
    let primary = if base.is_ascii_alphabetic() {
        base.to_ascii_lowercase()
    } else {
        base
    };
    let primary_code = primary as u32;

    // Shifted key code (for alternate-key reporting).
    let shifted = if mods.shift {
        input.shifted.or_else(|| {
            if logical != primary {
                Some(logical)
            } else {
                None
            }
        })
    } else {
        None
    };
    // Base-layout key differs from primary for non-Latin layouts.
    let base_layout = if base != primary { Some(base) } else { None };

    // Text this key produces on press/repeat. Callers pass winit's text; be
    // conservative about control/alt/ctrl combinations.
    let text: Option<String> = if mods.ctrl || mods.alt || mods.super_key {
        // AltGr on some layouts is reported as Ctrl+Alt while still producing
        // text; if the caller supplied text that is not a control code, honor it.
        input.text.clone().filter(|t| {
            !t.is_empty()
                && t.chars().all(|c| {
                    let v = c as u32;
                    !(v < 0x20 || (0x7F..=0x9F).contains(&v))
                })
        })
    } else {
        input.text.clone().or_else(|| Some(logical_str.to_string()))
    };

    // AltGr on some layouts is reported as Ctrl+Alt while still producing a
    // printable character identical to the logical key. Treat that as text.
    let altgr_text = mods.ctrl
        && mods.alt
        && input
            .text
            .as_deref()
            .map(|t| t == logical_str && !t.is_empty())
            .unwrap_or(false)
        && !flags.all_keys
        && !flags.disambiguate;
    if altgr_text {
        if kind == EventKind::Release {
            return None;
        }
        return Some(logical_str.as_bytes().to_vec());
    }

    // Keypad keys in application keypad mode send SS3 sequences.
    if input.keypad && term.modes.app_keypad && !mods.any() {
        if kind == EventKind::Release {
            return None;
        }
        let seq = match logical {
            '0'..='9' => Some(b'p' + (logical as u8 - b'0')),
            '.' => Some(b'n'),
            '/' => Some(b'o'),
            '*' => Some(b'j'),
            '-' => Some(b'm'),
            '+' => Some(b'k'),
            '=' => Some(b'X'),
            ',' => Some(b'l'),
            _ => None,
        };
        if let Some(last) = seq {
            return Some(vec![0x1b, b'O', last]);
        }
    }

    let pure_text = !mods.ctrl && !mods.alt && !mods.super_key;
    let ctrl_shift = mods.ctrl && mods.shift;

    // Space with Ctrl+Shift keeps the conventional NUL byte in legacy mode.
    let legacy_space_ctrl_shift =
        primary == ' ' && ctrl_shift && !flags.all_keys && !flags.disambiguate;

    let encode_as_escape = flags.all_keys
        || (flags.disambiguate && !pure_text)
        || (ctrl_shift && !legacy_space_ctrl_shift)
        || mods.super_key
        || (mods.ctrl && !legacy_encodable_ctrl(primary));

    if encode_as_escape {
        // Release events for text-producing keys are only sent when events are
        // reported; if not report_all_keys, plain text keys never emit release.
        if kind == EventKind::Release && !flags.all_keys && pure_text {
            return None;
        }
        let text_for_field = if flags.text { text.as_deref() } else { None };
        return Some(csi_u(
            term,
            flags,
            primary_code,
            mods,
            kind,
            shifted,
            base_layout,
            text_for_field,
        ));
    }

    // Pure text (no Ctrl/Alt/Super) is sent as UTF-8; releases suppressed.
    if pure_text {
        if kind == EventKind::Release {
            return None;
        }
        return text.map(|t| t.into_bytes());
    }

    if kind == EventKind::Release {
        return None;
    }

    // Legacy modified text keys (Ctrl and/or Alt, possibly Shift).
    let mut out = Vec::new();
    if mods.alt {
        out.push(0x1b);
    }
    if mods.ctrl {
        let byte = if legacy_space_ctrl_shift && primary == ' ' {
            Some(0u8)
        } else {
            ctrl_byte(primary)
        };
        match byte {
            Some(b) => out.push(b),
            None => {
                // Not encodable in legacy mode: fall back to CSI u.
                out.clear();
                return Some(csi_u(
                    term,
                    flags,
                    primary_code,
                    mods,
                    kind,
                    shifted,
                    base_layout,
                    if flags.text { text.as_deref() } else { None },
                ));
            }
        }
    } else {
        // Alt (and maybe Shift): emit the shifted/base character.
        let ch = if mods.shift {
            shifted.unwrap_or(logical)
        } else {
            primary
        };
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }
    Some(out)
}

fn legacy_encodable_ctrl(c: char) -> bool {
    ctrl_byte(c).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CursorShapeConfig;
    use crate::theme::Theme;

    fn term() -> Terminal {
        Terminal::new(
            80,
            24,
            Theme::one_half_dark(),
            CursorShape::from(CursorShapeConfig::Block),
            false,
        )
    }

    fn key(s: &str, mods: Mods) -> KeyInput {
        let ch = s.chars().next().unwrap_or(' ');
        let base = if mods.shift {
            Some(ch.to_ascii_lowercase())
        } else {
            Some(ch)
        };
        KeyInput {
            key: Key::Char(s.to_string()),
            mods,
            kind: EventKind::Press,
            text: if !mods.ctrl && !mods.alt {
                Some(s.to_string())
            } else {
                None
            },
            shifted: if mods.shift { Some(ch) } else { None },
            base,
            keypad: false,
        }
    }

    fn special(k: SpecialKey, mods: Mods) -> KeyInput {
        KeyInput {
            key: Key::Special(k),
            mods,
            kind: EventKind::Press,
            text: None,
            shifted: None,
            base: None,
            keypad: false,
        }
    }

    #[test]
    fn legacy_text_and_modifiers_match_kitty_table() {
        let mut t = term();
        let none = Mods::default();
        assert_eq!(encode_key(&mut t, &key("i", none)).unwrap(), b"i");
        assert_eq!(
            encode_key(
                &mut t,
                &key(
                    "I",
                    Mods {
                        shift: true,
                        ..none
                    }
                )
            )
            .unwrap(),
            b"I"
        );
        assert_eq!(
            encode_key(&mut t, &key("i", Mods { alt: true, ..none })).unwrap(),
            b"\x1bi"
        );
        assert_eq!(
            encode_key(&mut t, &key("i", Mods { ctrl: true, ..none })).unwrap(),
            b"\t"
        );
        assert_eq!(
            encode_key(
                &mut t,
                &key(
                    "I",
                    Mods {
                        ctrl: true,
                        shift: true,
                        ..none
                    }
                )
            )
            .unwrap(),
            b"\x1b[105;6u"
        );
        assert_eq!(
            encode_key(
                &mut t,
                &key(
                    "i",
                    Mods {
                        ctrl: true,
                        alt: true,
                        ..none
                    }
                )
            )
            .unwrap(),
            b"\x1b\t"
        );
    }

    #[test]
    fn shift_digit_uses_base_key() {
        let mut t = term();
        let mut input = key(
            "!",
            Mods {
                shift: true,
                ..Mods::default()
            },
        );
        input.base = Some('1');
        input.text = Some("!".into());
        assert_eq!(encode_key(&mut t, &input).unwrap(), b"!");
    }

    #[test]
    fn special_keys_legacy_and_modified() {
        let mut t = term();
        let none = Mods::default();
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Up, none)).unwrap(),
            b"\x1b[A"
        );
        t.modes.app_cursor_keys = true;
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Up, none)).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            encode_key(
                &mut t,
                &special(SpecialKey::Up, Mods { ctrl: true, ..none })
            )
            .unwrap(),
            b"\x1b[1;5A"
        );
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::F(5), none)).unwrap(),
            b"\x1b[15~"
        );
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::F(1), none)).unwrap(),
            b"\x1bOP"
        );
        assert_eq!(
            encode_key(
                &mut t,
                &special(
                    SpecialKey::PageUp,
                    Mods {
                        shift: true,
                        ..none
                    }
                )
            )
            .unwrap(),
            b"\x1b[5;2~"
        );
    }

    #[test]
    fn kitty_keyboard_protocol() {
        let mut t = term();
        let none = Mods::default();
        // Disambiguate (flag 1).
        t.modes.kitty_keyboard_stack.push(1);
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Escape, none)).unwrap(),
            b"\x1b[27u"
        );
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Enter, none)).unwrap(),
            b"\r"
        );
        assert_eq!(
            encode_key(&mut t, &key("i", Mods { ctrl: true, ..none })).unwrap(),
            b"\x1b[105;5u"
        );
        // Report all keys + report text + report events (flags 8|16|2).
        t.modes.kitty_keyboard_stack.clear();
        t.modes.kitty_keyboard_stack.push(8 | 16 | 2);
        assert_eq!(
            encode_key(&mut t, &key("i", none)).unwrap(),
            b"\x1b[105;1;105u"
        );
        assert_eq!(
            encode_key(
                &mut t,
                &key(
                    "I",
                    Mods {
                        shift: true,
                        ..none
                    }
                )
            )
            .unwrap(),
            b"\x1b[105;2;73u"
        );
        let mut rel = key("i", none);
        rel.kind = EventKind::Release;
        assert_eq!(encode_key(&mut t, &rel).unwrap(), b"\x1b[105;1:3;105u");
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Enter, none)).unwrap(),
            b"\x1b[13u"
        );
    }

    #[test]
    fn kitty_arrow_events_do_not_duplicate_press_as_ss3() {
        let mut t = term();
        let none = Mods::default();
        t.modes.app_cursor_keys = true;
        t.modes.kitty_keyboard_stack.push(3); // disambiguate + report key events
        let press = encode_key(&mut t, &special(SpecialKey::Up, none)).unwrap();
        assert_eq!(press, b"\x1b[A");
        let mut repeat = special(SpecialKey::Up, none);
        repeat.kind = EventKind::Repeat;
        assert_eq!(encode_key(&mut t, &repeat).unwrap(), b"\x1b[1;1:2A");
        let mut release = special(SpecialKey::Down, none);
        release.kind = EventKind::Release;
        assert_eq!(encode_key(&mut t, &release).unwrap(), b"\x1b[1;1:3B");
        // Without event reporting, arrows keep legacy SS3 in application mode
        // and releases are suppressed entirely.
        t.modes.kitty_keyboard_stack.clear();
        assert_eq!(
            encode_key(&mut t, &special(SpecialKey::Up, none)).unwrap(),
            b"\x1bOA"
        );
        assert!(encode_key(&mut t, &release).is_none());
    }
}
