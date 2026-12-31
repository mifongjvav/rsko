//! Input handling: keyboard, IME, mouse, selection, overlays and scrolling.
//!
//! SPDX-License-Identifier: MPL-2.0

use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key as WinitKey, KeyCode, KeyLocation, NamedKey, PhysicalKey};
#[cfg(not(target_arch = "wasm32"))]
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
use winit::window::CursorIcon;

use super::links;
use super::*;
use crate::config::LinkClickMode;
use crate::extensions::ExtensionKeyEvent;
use crate::keybindings::{normalize_winit_key, KeyAction, ShortcutStyle};
use crate::search::word_span;
use crate::term::cell::cell_width;
use crate::term::input::{encode_key, EventKind, Key as TermKey, KeyInput, SpecialKey};
use crate::term::{MouseEncoding, MouseMode};

fn key_char_lower(key: &WinitKey) -> Option<char> {
    match key {
        WinitKey::Character(s) => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    }
}

fn is_named(key: &WinitKey, named: NamedKey) -> bool {
    matches!(key, WinitKey::Named(n) if *n == named)
}

fn ext_mods(mods: Mods) -> u32 {
    (mods.shift as u32)
        | ((mods.ctrl as u32) << 1)
        | ((mods.alt as u32) << 2)
        | ((mods.super_key as u32) << 3)
}

fn ext_mouse_button(button: MouseButton) -> i32 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
        _ => 5,
    }
}

fn is_plain_ctrl_c(mods: Mods, key: &str) -> bool {
    mods.ctrl && !mods.shift && !mods.alt && !mods.super_key && key.eq_ignore_ascii_case("c")
}

/// Map winit physical key codes to Linux evdev keycodes (for nested Wayland
/// keyboard clients). Returns 0 when unknown.
fn evdev_keycode(physical: PhysicalKey) -> u32 {
    let PhysicalKey::Code(code) = physical else {
        return 0;
    };
    match code {
        KeyCode::Escape => 1,
        KeyCode::Digit1 => 2,
        KeyCode::Digit2 => 3,
        KeyCode::Digit3 => 4,
        KeyCode::Digit4 => 5,
        KeyCode::Digit5 => 6,
        KeyCode::Digit6 => 7,
        KeyCode::Digit7 => 8,
        KeyCode::Digit8 => 9,
        KeyCode::Digit9 => 10,
        KeyCode::Digit0 => 11,
        KeyCode::Minus => 12,
        KeyCode::Equal => 13,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::KeyQ => 16,
        KeyCode::KeyW => 17,
        KeyCode::KeyE => 18,
        KeyCode::KeyR => 19,
        KeyCode::KeyT => 20,
        KeyCode::KeyY => 21,
        KeyCode::KeyU => 22,
        KeyCode::KeyI => 23,
        KeyCode::KeyO => 24,
        KeyCode::KeyP => 25,
        KeyCode::BracketLeft => 26,
        KeyCode::BracketRight => 27,
        KeyCode::Enter => 28,
        KeyCode::ControlLeft => 29,
        KeyCode::KeyA => 30,
        KeyCode::KeyS => 31,
        KeyCode::KeyD => 32,
        KeyCode::KeyF => 33,
        KeyCode::KeyG => 34,
        KeyCode::KeyH => 35,
        KeyCode::KeyJ => 36,
        KeyCode::KeyK => 37,
        KeyCode::KeyL => 38,
        KeyCode::Semicolon => 39,
        KeyCode::Quote => 40,
        KeyCode::Backquote => 41,
        KeyCode::ShiftLeft => 42,
        KeyCode::Backslash => 43,
        KeyCode::KeyZ => 44,
        KeyCode::KeyX => 45,
        KeyCode::KeyC => 46,
        KeyCode::KeyV => 47,
        KeyCode::KeyB => 48,
        KeyCode::KeyN => 49,
        KeyCode::KeyM => 50,
        KeyCode::Comma => 51,
        KeyCode::Period => 52,
        KeyCode::Slash => 53,
        KeyCode::ShiftRight => 54,
        KeyCode::NumpadMultiply => 55,
        KeyCode::AltLeft => 56,
        KeyCode::Space => 57,
        KeyCode::CapsLock => 58,
        KeyCode::F1 => 59,
        KeyCode::F2 => 60,
        KeyCode::F3 => 61,
        KeyCode::F4 => 62,
        KeyCode::F5 => 63,
        KeyCode::F6 => 64,
        KeyCode::F7 => 65,
        KeyCode::F8 => 66,
        KeyCode::F9 => 67,
        KeyCode::F10 => 68,
        KeyCode::NumLock => 69,
        KeyCode::ScrollLock => 70,
        KeyCode::Numpad7 => 71,
        KeyCode::Numpad8 => 72,
        KeyCode::Numpad9 => 73,
        KeyCode::NumpadSubtract => 74,
        KeyCode::Numpad4 => 75,
        KeyCode::Numpad5 => 76,
        KeyCode::Numpad6 => 77,
        KeyCode::NumpadAdd => 78,
        KeyCode::Numpad1 => 79,
        KeyCode::Numpad2 => 80,
        KeyCode::Numpad3 => 81,
        KeyCode::Numpad0 => 82,
        KeyCode::NumpadDecimal => 83,
        KeyCode::F11 => 87,
        KeyCode::F12 => 88,
        KeyCode::NumpadEnter => 96,
        KeyCode::ControlRight => 97,
        KeyCode::NumpadDivide => 98,
        KeyCode::PrintScreen => 99,
        KeyCode::AltRight => 100,
        KeyCode::Home => 102,
        KeyCode::ArrowUp => 103,
        KeyCode::PageUp => 104,
        KeyCode::ArrowLeft => 105,
        KeyCode::ArrowRight => 106,
        KeyCode::End => 107,
        KeyCode::ArrowDown => 108,
        KeyCode::PageDown => 109,
        KeyCode::Insert => 110,
        KeyCode::Delete => 111,
        KeyCode::SuperLeft => 125,
        KeyCode::SuperRight => 126,
        KeyCode::ContextMenu => 127,
        KeyCode::Pause => 119,
        _ => 0,
    }
}

fn printable_text(text: Option<&str>) -> Option<String> {
    let t = text?;
    if t.is_empty() {
        return None;
    }
    let mut out = String::new();
    for c in t.chars() {
        let v = c as u32;
        if v >= 0x20 && v != 0x7f && !(0x80..=0x9f).contains(&v) {
            out.push(c);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Normalize pasted text: CRLF / LF / CR all become CR; NUL bytes are dropped.
pub fn normalize_paste_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\r');
            }
            '\n' => out.push('\r'),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

fn map_special(key: &WinitKey) -> Option<SpecialKey> {
    let WinitKey::Named(n) = key else {
        return None;
    };
    Some(match n {
        NamedKey::ArrowUp => SpecialKey::Up,
        NamedKey::ArrowDown => SpecialKey::Down,
        NamedKey::ArrowLeft => SpecialKey::Left,
        NamedKey::ArrowRight => SpecialKey::Right,
        NamedKey::Home => SpecialKey::Home,
        NamedKey::End => SpecialKey::End,
        NamedKey::PageUp => SpecialKey::PageUp,
        NamedKey::PageDown => SpecialKey::PageDown,
        NamedKey::Insert => SpecialKey::Insert,
        NamedKey::Delete => SpecialKey::Delete,
        NamedKey::Backspace => SpecialKey::Backspace,
        NamedKey::Enter => SpecialKey::Enter,
        NamedKey::Tab => SpecialKey::Tab,
        NamedKey::Escape => SpecialKey::Escape,
        NamedKey::F1 => SpecialKey::F(1),
        NamedKey::F2 => SpecialKey::F(2),
        NamedKey::F3 => SpecialKey::F(3),
        NamedKey::F4 => SpecialKey::F(4),
        NamedKey::F5 => SpecialKey::F(5),
        NamedKey::F6 => SpecialKey::F(6),
        NamedKey::F7 => SpecialKey::F(7),
        NamedKey::F8 => SpecialKey::F(8),
        NamedKey::F9 => SpecialKey::F(9),
        NamedKey::F10 => SpecialKey::F(10),
        NamedKey::F11 => SpecialKey::F(11),
        NamedKey::F12 => SpecialKey::F(12),
        _ => return None,
    })
}

impl App {
    // ---------------------------------------------------------------------
    // Keyboard
    // ---------------------------------------------------------------------

    fn dispatch_key_action(
        &mut self,
        action: KeyAction,
        mods: Mods,
        key: &str,
        now: Instant,
    ) -> bool {
        match action {
            KeyAction::Copy => {
                let plain_ctrl_c = is_plain_ctrl_c(mods, key);
                let copied = self.copy_selection();
                if plain_ctrl_c && !copied {
                    return false;
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                true
            }
            KeyAction::Overview => {
                self.toggle_cube(now);
                true
            }
            KeyAction::Paste => {
                self.paste_clipboard(false);
                true
            }
            KeyAction::SelectAll => {
                self.close_find();
                if let Some(st) = self.state.as_mut() {
                    st.select_all();
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                true
            }
            KeyAction::OpenLink => {
                self.open_link_action();
                true
            }
            KeyAction::CopyPath => {
                self.copy_path_action();
                true
            }
            KeyAction::CopyOutput => {
                self.copy_command_output_action();
                true
            }
            KeyAction::Find => {
                self.toggle_find(now);
                true
            }
            KeyAction::Menu => {
                self.open_menu_at_cursor(now);
                true
            }
            KeyAction::PrevTab => {
                self.switch_tab_rotate(-1);
                true
            }
            KeyAction::NextTab => {
                self.switch_tab_rotate(1);
                true
            }
            KeyAction::PageUp => {
                self.scroll_page(-1.0, now);
                true
            }
            KeyAction::PageDown => {
                self.scroll_page(1.0, now);
                true
            }
            KeyAction::ScrollTop => {
                self.scroll_to_edge(true, now);
                true
            }
            KeyAction::ScrollBottom => {
                self.scroll_to_edge(false, now);
                true
            }
            KeyAction::PromptPrev => {
                self.jump_to_prompt(false, now);
                true
            }
            KeyAction::PromptNext => {
                self.jump_to_prompt(true, now);
                true
            }
            KeyAction::CommandPrev => {
                self.jump_to_command_block(false, now);
                true
            }
            KeyAction::CommandNext => {
                self.jump_to_command_block(true, now);
                true
            }
            KeyAction::NewTab => {
                if let Some(id) = self.create_tab() {
                    self.activate_tab(id);
                }
                true
            }
            KeyAction::CloseTab => {
                let id = self.active_tab;
                self.close_tab(id);
                true
            }
        }
    }

    pub(super) fn handle_keyboard(&mut self, event: KeyEvent, _event_loop: &ActiveEventLoop) {
        let Some(mods) = self.state.as_ref().map(|st| st.mods) else {
            return;
        };
        let now = Instant::now();
        let kind = match event.state {
            ElementState::Pressed => {
                if event.repeat {
                    EventKind::Repeat
                } else {
                    EventKind::Press
                }
            }
            ElementState::Released => EventKind::Release,
        };
        let active = kind != EventKind::Release;
        let logical = event.logical_key.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let base_key = event.key_without_modifiers();
        #[cfg(target_arch = "wasm32")]
        let base_key = event.logical_key.clone();
        let event_key = normalize_winit_key(&base_key).or_else(|| normalize_winit_key(&logical));

        // Modifier-only keys never reach the terminal encoder.
        let is_modifier_key = matches!(
            logical,
            WinitKey::Named(
                NamedKey::Shift
                    | NamedKey::Control
                    | NamedKey::Alt
                    | NamedKey::Super
                    | NamedKey::Meta
                    | NamedKey::Hyper
                    | NamedKey::CapsLock
                    | NamedKey::NumLock
                    | NamedKey::ScrollLock
                    | NamedKey::Fn
                    | NamedKey::FnLock
                    | NamedKey::AltGraph
                    | NamedKey::Symbol
                    | NamedKey::SymbolLock
            )
        );
        if is_modifier_key {
            return;
        }

        // Modal restart confirmation after background extension install.
        if self.restart_prompt.is_some() {
            if active {
                let choice = if is_named(&logical, NamedKey::Escape) {
                    Some(false)
                } else if is_named(&logical, NamedKey::Enter) {
                    Some(true)
                } else {
                    match key_char_lower(&logical) {
                        Some('y') => Some(true),
                        Some('n') => Some(false),
                        _ => None,
                    }
                };
                match choice {
                    Some(true) => {
                        self.restart_rsko();
                    }
                    Some(false) => {
                        self.restart_prompt = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    None => {}
                }
            }
            return;
        }

        // Extensions get first refusal on every non-modifier key event, so
        // they can implement global shortcuts, remapping or macros.
        let key_mods = ext_mods(mods);
        let ext_kind = match kind {
            EventKind::Press => 0,
            EventKind::Repeat => 1,
            EventKind::Release => 2,
        };
        let ext_key = match &logical {
            WinitKey::Character(s) => s.to_string(),
            WinitKey::Named(n) => format!("{:?}", n),
            other => format!("{:?}", other),
        };
        let ext_event = ExtensionKeyEvent {
            mods: key_mods,
            kind: ext_kind,
            keypad: event.location == KeyLocation::Numpad,
            key: ext_key,
            text: event.text.as_deref().map(|s| s.to_string()),
            keycode: evdev_keycode(event.physical_key),
        };
        if self.extension_on_key(&ext_event) {
            return;
        }

        // Global configurable shortcuts (overview / copy / tab rotation).
        if active {
            if let Some(key_name) = event_key.as_deref() {
                if let Some(action) = self.config.keybindings.action_for(mods, key_name, true) {
                    if self.dispatch_key_action(action, mods, key_name, now) {
                        return;
                    }
                } else if self.config.keybindings.style == ShortcutStyle::Windows
                    && is_plain_ctrl_c(mods, key_name)
                    && self.copy_selection()
                {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
            }
        }
        if self.cube.open {
            self.cube_handle_key(&logical, active, now);
            return;
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };

        // Context menu has priority for navigation keys.
        if let Some(menu) = st.menu.as_mut() {
            if active {
                if is_named(&logical, NamedKey::Escape) {
                    st.menu = None;
                    st.menu_anim = 0.0;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                if is_named(&logical, NamedKey::ArrowDown) {
                    menu.step(true);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                if is_named(&logical, NamedKey::ArrowUp) {
                    menu.step(false);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }
                if is_named(&logical, NamedKey::Enter) || is_named(&logical, NamedKey::Space) {
                    if let Some(idx) = menu.hover {
                        if let Some(entry) = menu.entries.get(idx) {
                            if entry.enabled {
                                if let Some(action) = entry.action {
                                    let link = menu.link.clone();
                                    let block_line = menu.block_line;
                                    st.menu = None;
                                    st.menu_anim = 0.0;
                                    self.execute_menu_action(action, link, block_line, now);
                                    return;
                                }
                            }
                        }
                    }
                    return;
                }
            }
            // Any other key closes the menu and continues to its normal action.
            if active {
                st.menu = None;
                st.menu_anim = 0.0;
            }
        }

        // App-level configurable shortcuts (find / paste / menu / scroll / tabs).
        if active {
            if let Some(key_name) = event_key.as_deref() {
                if let Some(action) = self.config.keybindings.action_for(mods, key_name, false) {
                    if self.dispatch_key_action(action, mods, key_name, now) {
                        return;
                    }
                }
            }
        }
        // Browsers expect Ctrl+V to paste; winit-web prevents the DOM keydown
        // default, so route it to the async clipboard reader here.
        #[cfg(target_arch = "wasm32")]
        if active
            && mods.ctrl
            && !mods.shift
            && !mods.alt
            && !mods.super_key
            && event_key.as_deref() == Some("v")
            && self.state.as_ref().is_some_and(|st| !st.search.open)
        {
            self.paste_clipboard(false);
            return;
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };

        // Find bar text input captures all remaining keys.
        if st.search.open {
            if active && st.search.preedit.is_empty() {
                self.handle_search_key(&event, &logical, mods, now);
            } else if active && is_named(&logical, NamedKey::Escape) {
                self.close_find();
            }
            return;
        }

        // While an IME composition is in progress, the input method owns keys.
        if active && !st.ime_preedit.is_empty() {
            return;
        }

        // Build the encoder input.
        let keypad = event.location == KeyLocation::Numpad;
        let key = if let WinitKey::Named(NamedKey::Space) = logical {
            TermKey::Char(" ".to_string())
        } else if let Some(sk) = map_special(&logical) {
            TermKey::Special(sk)
        } else if let WinitKey::Character(s) = &logical {
            if s.is_empty() {
                return;
            }
            TermKey::Char(s.to_string())
        } else {
            return;
        };

        let base_char = match &base_key {
            WinitKey::Character(s) => s.chars().next().map(|c| {
                if c.is_ascii_alphabetic() {
                    c.to_ascii_lowercase()
                } else {
                    c
                }
            }),
            WinitKey::Named(NamedKey::Space) => Some(' '),
            _ => None,
        };
        let shifted_char = match &logical {
            WinitKey::Character(s) => s.chars().next(),
            WinitKey::Named(NamedKey::Space) => Some(' '),
            _ => None,
        };
        let text = match &key {
            TermKey::Special(_) => None,
            TermKey::Char(_) => {
                // winit-web always puts the printable key in `event.text`,
                // even for Ctrl/Alt chords. Drop it for single-modifier chords
                // (keep Ctrl+Alt for AltGr text input).
                #[cfg(target_arch = "wasm32")]
                let raw_text = if mods.super_key || (mods.ctrl ^ mods.alt) {
                    None
                } else {
                    event.text.as_deref()
                };
                #[cfg(not(target_arch = "wasm32"))]
                let raw_text = event.text.as_deref();
                let mut t = printable_text(raw_text);
                if t.is_none() && !mods.ctrl && !mods.alt && !mods.super_key {
                    match &logical {
                        WinitKey::Character(s) => t = Some(s.to_string()),
                        WinitKey::Named(NamedKey::Space) => t = Some(" ".to_string()),
                        _ => {}
                    }
                }
                t
            }
        };
        let input = KeyInput {
            key,
            mods,
            kind,
            text,
            shifted: if mods.shift { shifted_char } else { None },
            base: base_char,
            keypad,
        };

        if kind != EventKind::Release {
            // Typing takes you back to the live view and dismisses transient UI.
            if st.term.display_offset > 0 {
                st.term.scroll_to_bottom();
                st.scroll.target = 0.0;
                st.scroll.vel = 0.0;
                st.scroll.elastic = false;
                if !self.config.scrolling.smooth {
                    st.scroll.visual = 0.0;
                }
                st.last_scroll_activity = now;
            }
            st.selection = None;
            st.drag = None;
            st.hover_url = None;
            st.blink_origin = now;
        }

        let bytes = encode_key(&mut st.term, &input);
        if let Some(bytes) = bytes {
            if !bytes.is_empty() {
                let _ = st.pty.write_all(&bytes);
            }
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn handle_search_key(
        &mut self,
        event: &KeyEvent,
        logical: &WinitKey,
        mods: Mods,
        now: Instant,
    ) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let mut query_changed = false;
        let mut navigate: i32 = 0;
        let mut close = false;
        let ctrl = mods.ctrl;
        let plain = !mods.ctrl && !mods.alt && !mods.super_key;

        match logical {
            WinitKey::Named(NamedKey::Escape) => close = true,
            WinitKey::Named(NamedKey::Enter) => {
                navigate = if mods.shift { -1 } else { 1 };
            }
            WinitKey::Named(NamedKey::ArrowDown) => navigate = 1,
            WinitKey::Named(NamedKey::ArrowUp) | WinitKey::Named(NamedKey::PageUp) => navigate = -1,
            WinitKey::Named(NamedKey::PageDown) | WinitKey::Named(NamedKey::Tab) => {
                navigate = if mods.shift { -1 } else { 1 };
            }
            WinitKey::Named(NamedKey::ArrowLeft) if plain => st.search.move_left(),
            WinitKey::Named(NamedKey::ArrowRight) if plain => st.search.move_right(),
            WinitKey::Named(NamedKey::Home) => st.search.move_home(),
            WinitKey::Named(NamedKey::End) => st.search.move_end(),
            WinitKey::Character(c) if ctrl && c.as_str().eq_ignore_ascii_case("a") => {
                st.search.move_home();
            }
            WinitKey::Character(c) if ctrl && c.as_str().eq_ignore_ascii_case("e") => {
                st.search.move_end();
            }
            WinitKey::Character(c)
                if mods.alt && !ctrl && !mods.super_key && c.eq_ignore_ascii_case("r") =>
            {
                st.search.regex = !st.search.regex;
                query_changed = true;
            }
            WinitKey::Character(c)
                if mods.alt && !ctrl && !mods.super_key && c.eq_ignore_ascii_case("c") =>
            {
                st.search.case_sensitive = !st.search.case_sensitive;
                query_changed = true;
            }
            WinitKey::Character(c)
                if mods.alt && !ctrl && !mods.super_key && c.eq_ignore_ascii_case("w") =>
            {
                st.search.whole_word = !st.search.whole_word;
                query_changed = true;
            }
            WinitKey::Character(c)
                if mods.alt && !ctrl && !mods.super_key && c.eq_ignore_ascii_case("f") =>
            {
                st.search.scope = st.search.scope.next();
                query_changed = true;
            }
            WinitKey::Named(NamedKey::Backspace) => {
                if ctrl {
                    // Delete the previous word.
                    let q = &st.search.query;
                    let cur = st.search.cursor.min(q.len());
                    let head = q[..cur].trim_end();
                    let new_len = head
                        .rfind(|c: char| c.is_whitespace())
                        .map(|i| i + 1)
                        .unwrap_or(0);
                    st.search.query.replace_range(new_len..cur, "");
                    st.search.cursor = new_len;
                } else {
                    st.search.backspace();
                }
                query_changed = true;
            }
            WinitKey::Named(NamedKey::Delete) => {
                st.search.delete();
                query_changed = true;
            }
            WinitKey::Character(s) if ctrl && s.as_str().eq_ignore_ascii_case("u") => {
                st.search.clear_query();
                query_changed = true;
            }
            WinitKey::Character(s) if ctrl && s.as_str().eq_ignore_ascii_case("w") => {
                let q = &st.search.query;
                let cur = st.search.cursor.min(q.len());
                let head = q[..cur].trim_end();
                let new_len = head
                    .rfind(|c: char| c.is_whitespace())
                    .map(|i| i + 1)
                    .unwrap_or(0);
                st.search.query.replace_range(new_len..cur, "");
                st.search.cursor = new_len;
                query_changed = true;
            }
            WinitKey::Named(NamedKey::Space) if plain => {
                st.search.insert_str(" ");
                query_changed = true;
            }
            WinitKey::Character(_) if plain => {
                if let Some(text) = printable_text(event.text.as_deref()) {
                    st.search.insert_str(&text);
                    query_changed = true;
                } else if let WinitKey::Character(s) = logical {
                    if s.chars().all(|c| !c.is_control()) {
                        st.search.insert_str(s);
                        query_changed = true;
                    }
                }
            }
            _ => {}
        }

        if close {
            self.close_find();
            return;
        }
        if query_changed {
            st.search.recompute(&st.term, true);
            st.search_blink_origin = now;
            self.jump_to_search_match(now);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if navigate != 0 {
            if navigate > 0 {
                st.search.next();
            } else {
                st.search.prev();
            }
            st.search_blink_origin = now;
            self.jump_to_search_match(now);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn handle_ime(&mut self, ime: winit::event::Ime) {
        if self.restart_prompt.is_some() {
            return;
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let now = Instant::now();
        match ime {
            winit::event::Ime::Preedit(text, _range) => {
                log::debug!("IME preedit: {text:?}");
                if st.search.open {
                    st.search.preedit = text;
                    st.search_blink_origin = now;
                } else {
                    if text.is_empty() {
                        st.ime_preedit.clear();
                    } else {
                        st.ime_preedit = text;
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            winit::event::Ime::Commit(text) => {
                log::debug!("IME commit: {text:?}");
                if st.search.open {
                    st.search.preedit.clear();
                    st.search.insert_str(&text);
                    st.search.recompute(&st.term, true);
                    st.search_blink_origin = now;
                    self.jump_to_search_match(now);
                } else {
                    st.ime_preedit.clear();
                    if st.term.display_offset > 0 {
                        st.term.scroll_to_bottom();
                        st.scroll.target = 0.0;
                        st.scroll.vel = 0.0;
                        st.scroll.elastic = false;
                        if !self.config.scrolling.smooth {
                            st.scroll.visual = 0.0;
                        }
                    }
                    st.selection = None;
                    st.drag = None;
                    st.blink_origin = now;
                    if !text.is_empty() {
                        let _ = st.pty.write_all(text.as_bytes());
                    }
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            winit::event::Ime::Enabled | winit::event::Ime::Disabled => {}
        }
    }

    // ---------------------------------------------------------------------
    // Find / menu actions
    // ---------------------------------------------------------------------

    pub(super) fn toggle_find(&mut self, now: Instant) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        if st.search.open {
            self.close_find();
        } else {
            self.open_find(now);
        }
    }

    pub(super) fn open_find(&mut self, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        st.menu = None;
        st.menu_anim = 0.0;
        st.search.open(&st.term);
        st.search_anim = if self.config.ui.animations { 0.0 } else { 1.0 };
        st.search_hover = SearchHover::None;
        st.search_hits = SearchHits::default();
        st.search_blink_origin = now;
        st.blink_origin = now;
        self.jump_to_search_match(now);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn close_find(&mut self) {
        if let Some(st) = self.state.as_mut() {
            st.search.close();
            st.search_anim = 0.0;
            st.search_hover = SearchHover::None;
            st.search_hits = SearchHits::default();
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    pub(super) fn jump_to_search_match(&mut self, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let Some(m) = st.search.current_match() else {
            return;
        };
        let h = st.term.history.len();
        let rows = st.term.rows;
        let target = if st.term.alt_active || m.line >= h {
            0.0
        } else {
            let cur_top = h.saturating_sub(st.term.display_offset);
            if m.line >= cur_top && m.line < cur_top + rows {
                st.scroll.target
            } else {
                let top = m.line.saturating_sub(rows / 3);
                h.saturating_sub(top) as f32
            }
        };
        self.set_scroll_target(target, now, true);
        let _ = now;
    }

    pub(super) fn open_menu_at_cursor(&mut self, now: Instant) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let v_off = if st.term.alt_active {
            0.0
        } else {
            st.scroll.visual
        };
        let x = st.pad_x + st.term.cursor_col as f32 * st.font.cell_w;
        let y = st.pad_y + (st.term.cursor_row as f32 + v_off) * st.font.cell_h;
        self.open_menu(x, y, now);
    }

    pub(super) fn open_menu(&mut self, x: f32, y: f32, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        st.search.close();
        st.search_anim = 0.0;
        let has_sel = st.selection.is_some();
        let pos = st.grid_pos_at(x, y);
        let link = pos.and_then(|p| links::find_link_at(&st.term, p));
        let block_line = pos
            .map(|p| p.line)
            .unwrap_or_else(|| st.term.cursor_abs_line());
        let has_output = links::command_output_range(&st.term, block_line).is_some();
        let entries = menu_entries(
            has_sel,
            link.as_ref(),
            self.config.behavior.open_urls,
            has_output,
            &self.config.keybindings,
        );
        st.menu = Some(ContextMenu {
            anchor_x: x,
            anchor_y: y,
            entries,
            link,
            block_line,
            hover: None,
            rects: Vec::new(),
        });
        st.menu_anim = if self.config.ui.animations { 0.0 } else { 1.0 };
        st.blink_origin = now;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn execute_menu_action(
        &mut self,
        action: MenuAction,
        link: Option<HoverLink>,
        block_line: usize,
        now: Instant,
    ) {
        match action {
            MenuAction::Copy => {
                self.copy_selection();
            }
            MenuAction::Paste => {
                self.paste_clipboard(false);
            }
            MenuAction::SelectAll => {
                if let Some(st) = self.state.as_mut() {
                    st.select_all();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            MenuAction::OpenLink => {
                if let Some(link) = link {
                    self.open_url_external(&link.url);
                }
            }
            MenuAction::CopyPath => {
                if let Some(link) = link {
                    if let Some(st) = self.state.as_mut() {
                        st.set_clipboard(link.raw, false);
                    }
                }
            }
            MenuAction::CopyOutput => {
                self.copy_command_output_at(block_line);
            }
            MenuAction::Find => {
                self.open_find(now);
            }
            MenuAction::Overview => {
                self.toggle_cube(now);
            }
            MenuAction::ClearScrollback => {
                if let Some(st) = self.state.as_mut() {
                    st.term.clear_scrollback();
                    st.sync_epoch();
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
        }
    }

    fn action_target_pos(st: &State) -> GridPos {
        st.last_mouse_pos
            .and_then(|(x, y)| st.grid_pos_at(x, y))
            .unwrap_or(GridPos {
                line: st.term.cursor_abs_line(),
                col: st.term.cursor_col,
            })
    }

    fn open_link_action(&mut self) {
        if !self.config.behavior.open_urls {
            return;
        }
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let pos = Self::action_target_pos(st);
        let Some(link) = links::find_link_at(&st.term, pos) else {
            return;
        };
        self.open_url_external(&link.url);
    }

    fn copy_path_action(&mut self) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let pos = Self::action_target_pos(st);
        let text = if let Some(link) = links::find_link_at(&st.term, pos) {
            link.raw
        } else if let Some(word) = links::word_at(&st.term, pos) {
            word
        } else {
            return;
        };
        if !text.is_empty() {
            st.set_clipboard(text, false);
        }
    }

    fn copy_command_output_at(&mut self, line: usize) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let Some((start, end, text)) = links::command_output_for_line(&st.term, line) else {
            return;
        };
        let cols = st.term.cols.max(1);
        st.selection = Some(Selection {
            anchor: GridPos {
                line: start,
                col: 0,
            },
            head: GridPos {
                line: end,
                col: cols - 1,
            },
        });
        st.set_clipboard(text, false);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn copy_command_output_action(&mut self) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let pos = Self::action_target_pos(st);
        let line = pos.line;
        self.copy_command_output_at(line);
    }

    // ---------------------------------------------------------------------
    // Paste
    // ---------------------------------------------------------------------

    pub(super) fn send_paste_text(&mut self, text: &str, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let normalized = normalize_paste_text(text);
        if normalized.is_empty() {
            return;
        }
        let bracketed = st.term.modes.bracketed_paste;
        let mut data = Vec::with_capacity(normalized.len() + 12);
        if bracketed {
            data.extend_from_slice(b"\x1b[200~");
        }
        data.extend_from_slice(normalized.as_bytes());
        if bracketed {
            data.extend_from_slice(b"\x1b[201~");
        }
        // Snap view to the live bottom.
        st.term.scroll_to_bottom();
        st.scroll.target = 0.0;
        st.scroll.vel = 0.0;
        st.scroll.elastic = false;
        if !self.config.scrolling.smooth {
            st.scroll.visual = 0.0;
        }
        st.last_scroll_activity = now;
        st.selection = None;
        st.drag = None;
        st.blink_origin = now;
        st.ime_preedit.clear();
        let _ = st.pty.write_all(&data);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    // ---------------------------------------------------------------------
    // Scrolling helpers
    // ---------------------------------------------------------------------

    /// Set the logical scroll offset (in lines, fractional allowed for smooth
    /// trackpad scrolling) and start the smooth animation.
    pub(super) fn set_scroll_target(&mut self, offset: f32, now: Instant, show_bar: bool) {
        let (smooth, show_scrollbar) = (self.config.scrolling.smooth, self.config.ui.scrollbar);
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let max = st.term.max_display_offset() as f32;
        let off = offset.clamp(0.0, max);
        st.term
            .set_display_offset(off.round().clamp(0.0, max) as usize);
        st.scroll.target = off;
        // Manual wheel/keyboard scrolling stays non-bouncing (dizzy otherwise);
        // only automatic output scrolling enables the elastic scroll spring.
        st.scroll.elastic = false;
        st.scroll.vel = 0.0;
        if !smooth {
            st.scroll.visual = off;
        }
        if show_bar && show_scrollbar {
            st.last_scroll_activity = now;
            st.scrollbar_alpha = 1.0;
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn scroll_page(&mut self, direction: f32, now: Instant) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let page = (st.term.rows.saturating_sub(1).max(1)) as f32;
        let target = st.scroll.target - direction * page;
        self.set_scroll_target(target, now, true);
    }

    pub(super) fn scroll_to_edge(&mut self, top: bool, now: Instant) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let h = st.term.history.len() as f32;
        self.set_scroll_target(if top { h } else { 0.0 }, now, true);
    }

    pub(super) fn jump_to_prompt(&mut self, forward: bool, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let h = st.term.history.len();
        let marks = st.term.prompt_marks.clone();
        if marks.is_empty() {
            return;
        }
        let top_abs = h.saturating_sub(st.term.display_offset);
        let target_mark = if forward {
            marks.iter().copied().find(|&m| m > top_abs)
        } else {
            marks.iter().rev().copied().find(|&m| m < top_abs)
        };
        let Some(mark) = target_mark else {
            return;
        };
        let offset = if mark >= h {
            0.0
        } else {
            // Put the prompt at the top of the viewport.
            (h - mark) as f32
        };
        self.set_scroll_target(offset, now, true);
    }

    /// Jump to the previous/next OSC 133 command block. Prefers the output
    /// start (C marker), then the command input (B) or prompt (A); falls back
    /// to plain prompt marks when the shell emits only `133;A`.
    pub(super) fn jump_to_command_block(&mut self, forward: bool, now: Instant) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let h = st.term.history.len();
        let mut targets: Vec<usize> = st
            .term
            .command_blocks
            .iter()
            .map(|b| b.output_line.or(b.command_line).unwrap_or(b.prompt_line))
            .collect();
        if targets.is_empty() {
            targets = st.term.prompt_marks.clone();
        }
        targets.sort_unstable();
        targets.dedup();
        if targets.is_empty() {
            return;
        }
        let top_abs = h.saturating_sub(st.term.display_offset);
        let target = if forward {
            targets.iter().copied().find(|&m| m > top_abs)
        } else {
            targets.iter().rev().copied().find(|&m| m < top_abs)
        };
        let Some(mark) = target else {
            return;
        };
        let offset = if mark >= h { 0.0 } else { (h - mark) as f32 };
        self.set_scroll_target(offset, now, true);
    }

    // ---------------------------------------------------------------------
    // Mouse
    // ---------------------------------------------------------------------

    pub(super) fn handle_cursor_moved(&mut self, x: f32, y: f32) {
        if self.restart_prompt.is_some() {
            let mut changed = false;
            if let Some(st) = self.state.as_mut() {
                st.last_mouse_pos = Some((x, y));
            }
            if let Some(prompt) = self.restart_prompt.as_mut() {
                let hit = prompt.hit(x, y);
                if prompt.hover != hit {
                    prompt.hover = hit;
                    changed = true;
                }
            }
            if changed {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
        if !self.cube.open {
            let (in_titlebar, mods) = self
                .state
                .as_ref()
                .map(|st| {
                    (
                        st.titlebar_h > 0.0 && y >= 0.0 && y < st.titlebar_h,
                        ext_mods(st.mods),
                    )
                })
                .unwrap_or((false, 0));
            if !in_titlebar && self.extension_on_mouse_move(x, y, mods) {
                if let Some(st) = self.state.as_mut() {
                    st.last_mouse_pos = Some((x, y));
                }
                return;
            }
        }
        #[cfg(unix)]
        if !self.cube.open {
            self.maybe_claim_drop(Instant::now(), false);
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        st.last_mouse_pos = Some((x, y));
        if st.titlebar_h > 0.0 && y >= 0.0 && y < st.titlebar_h {
            let hover = st.titlebar_button_at(x, y);
            if st.titlebar_hover != hover {
                st.titlebar_hover = hover;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            if let Some(w) = &self.window {
                let icon = if hover.is_some() {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                };
                w.set_cursor(icon);
            }
            return;
        }
        if st.titlebar_hover.take().is_some() {
            st.cursor_icon = CursorIcon::Text;
            if let Some(w) = &self.window {
                w.set_cursor(CursorIcon::Text);
                w.request_redraw();
            }
        }
        if self.cube.open {
            self.cube_cursor_moved(x, y);
            return;
        }

        let mut need_redraw = false;

        // Local selection drag.
        if st.drag.is_some() {
            if let Some(pos) = st.grid_pos_at(x, y) {
                if let Some(drag) = st.drag.as_mut() {
                    if drag.head != pos {
                        drag.head = pos;
                        if pos != drag.anchor {
                            drag.has_range = true;
                        }
                        let anchor = drag.anchor;
                        st.selection = Some(Selection { anchor, head: pos });
                        need_redraw = true;
                    }
                }
            }
        }

        // Motion reporting to the application.
        let mouse_mode = st.term.modes.mouse_mode;
        if mouse_mode != MouseMode::Off && !st.mods.shift {
            let report = match mouse_mode {
                MouseMode::AnyMotion => true,
                MouseMode::ButtonMotion => st.reported_buttons != 0,
                _ => false,
            };
            if report {
                if let Some(pos) = st.grid_pos_at(x, y) {
                    let cell = (pos.line, pos.col);
                    if st.last_motion_cell != Some(cell) {
                        st.last_motion_cell = Some(cell);
                        if let Some(seq) =
                            encode_mouse_motion(&st.term, pos, st.reported_buttons, st.mods)
                        {
                            let _ = st.pty.write_all(&seq);
                        }
                    }
                }
            }
        }

        let hover_links = self.config.behavior.open_urls
            && (self.config.behavior.link_click == LinkClickMode::Direct || st.mods.ctrl);
        if st.update_hover_at(x, y, hover_links, self.window.as_ref()) {
            need_redraw = true;
        }
        if need_redraw {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    pub(super) fn handle_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        // Modal restart confirmation after background extension install.
        if self.restart_prompt.is_some() {
            if state == ElementState::Pressed && button == MouseButton::Left {
                let hit = self
                    .state
                    .as_ref()
                    .and_then(|st| st.last_mouse_pos)
                    .and_then(|(x, y)| self.restart_prompt.as_ref().and_then(|p| p.hit(x, y)));
                match hit {
                    Some(0) => {
                        self.restart_rsko();
                    }
                    Some(1) => {
                        self.restart_prompt = None;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if !self.cube.open {
            if let Some((x, y)) = self.state.as_ref().and_then(|st| st.last_mouse_pos) {
                let in_titlebar = self
                    .state
                    .as_ref()
                    .is_some_and(|st| st.titlebar_h > 0.0 && y >= 0.0 && y < st.titlebar_h);
                if !in_titlebar {
                    let mods = self.state.as_ref().map(|st| ext_mods(st.mods)).unwrap_or(0);
                    let btn = ext_mouse_button(button);
                    let pressed = state == ElementState::Pressed;
                    if self.extension_on_mouse_button(x, y, btn, pressed, mods) {
                        return;
                    }
                }
            }
        }
        // Client-side titlebar (Windows 10 Acrylic fallback).
        let titlebar_hit = self.state.as_ref().and_then(|st| {
            if st.titlebar_h <= 0.0 {
                return None;
            }
            let (x, y) = st.last_mouse_pos?;
            if y < 0.0 || y >= st.titlebar_h {
                return None;
            }
            Some(st.titlebar_button_at(x, y))
        });
        if let Some(btn) = titlebar_hit {
            if button == MouseButton::Left {
                if state == ElementState::Pressed {
                    match btn {
                        Some(2) => {
                            self.quit_requested = true;
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                        }
                        Some(1) => {
                            if let Some(w) = &self.window {
                                let max = w.is_maximized();
                                w.set_maximized(!max);
                            }
                        }
                        Some(0) => {
                            if let Some(w) = &self.window {
                                w.set_minimized(true);
                            }
                        }
                        Some(_) => {}
                        None => {
                            let now = Instant::now();
                            let double = self.last_titlebar_click.is_some_and(|t| {
                                now.saturating_duration_since(t)
                                    <= std::time::Duration::from_millis(400)
                            });
                            if double {
                                self.last_titlebar_click = None;
                                if let Some(w) = &self.window {
                                    let max = w.is_maximized();
                                    w.set_maximized(!max);
                                }
                            } else {
                                self.last_titlebar_click = Some(now);
                                if let Some(w) = &self.window {
                                    let _ = w.drag_window();
                                }
                            }
                        }
                    }
                }
            }
            return;
        }
        if self.cube.open {
            self.cube_mouse_button(state, button);
            return;
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let now = Instant::now();
        let Some((x, y)) = st.last_mouse_pos else {
            return;
        };
        let mods = st.mods;
        let shift = mods.shift;
        let cfg_snapshot = self.config.clone();

        match state {
            ElementState::Pressed => {
                // Context menu clicks.
                if let Some(menu) = st.menu.as_ref() {
                    let mut action = None;
                    for &(rx, ry, rw, rh, idx) in &menu.rects {
                        if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                            if let Some(entry) = menu.entries.get(idx) {
                                if entry.enabled {
                                    action = entry.action;
                                }
                            }
                            break;
                        }
                    }
                    let link = st.menu.as_ref().and_then(|m| m.link.clone());
                    let block_line = st
                        .menu
                        .as_ref()
                        .map(|m| m.block_line)
                        .unwrap_or_else(|| st.term.cursor_abs_line());
                    st.menu = None;
                    st.menu_anim = 0.0;
                    if let Some(act) = action {
                        self.execute_menu_action(act, link, block_line, now);
                    } else if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    return;
                }

                // Search bar hits.
                if st.search.open {
                    if button == MouseButton::Left {
                        if let Some(hit) = st.search_hits.hit(x, y) {
                            match hit {
                                SearchHover::Prev => {
                                    if let Some(st) = self.state.as_mut() {
                                        st.search.prev();
                                        st.search_blink_origin = now;
                                    }
                                    self.jump_to_search_match(now);
                                    if let Some(w) = &self.window {
                                        w.request_redraw();
                                    }
                                    return;
                                }
                                SearchHover::Next => {
                                    if let Some(st) = self.state.as_mut() {
                                        st.search.next();
                                        st.search_blink_origin = now;
                                    }
                                    self.jump_to_search_match(now);
                                    if let Some(w) = &self.window {
                                        w.request_redraw();
                                    }
                                    return;
                                }
                                SearchHover::Close => {
                                    self.close_find();
                                    return;
                                }
                                SearchHover::Regex
                                | SearchHover::Case
                                | SearchHover::WholeWord
                                | SearchHover::Scope => {
                                    if let Some(st) = self.state.as_mut() {
                                        match hit {
                                            SearchHover::Regex => {
                                                st.search.regex = !st.search.regex;
                                            }
                                            SearchHover::Case => {
                                                st.search.case_sensitive =
                                                    !st.search.case_sensitive;
                                            }
                                            SearchHover::WholeWord => {
                                                st.search.whole_word = !st.search.whole_word;
                                            }
                                            SearchHover::Scope => {
                                                st.search.scope = st.search.scope.next();
                                            }
                                            _ => {}
                                        }
                                        st.search.recompute(&st.term, true);
                                        st.search_blink_origin = now;
                                    }
                                    self.jump_to_search_match(now);
                                    if let Some(w) = &self.window {
                                        w.request_redraw();
                                    }
                                    return;
                                }
                                SearchHover::None => {
                                    // Click inside the text area: wake the caret.
                                    if let Some(st) = self.state.as_mut() {
                                        st.search_blink_origin = now;
                                    }
                                    if let Some(w) = &self.window {
                                        w.request_redraw();
                                    }
                                    return;
                                }
                            }
                        }
                        // Click outside closes the find bar and continues as a click.
                        self.close_find();
                        let Some(st) = self.state.as_mut() else {
                            return;
                        };
                        let _ = st;
                    } else if !st.search_hits.in_bar(x, y) {
                        self.close_find();
                    }
                }
                let Some(st) = self.state.as_mut() else {
                    return;
                };

                // Mouse reporting to the running application.
                let btn_code: Option<u8> = match button {
                    MouseButton::Left => Some(0),
                    MouseButton::Middle => Some(1),
                    MouseButton::Right => Some(2),
                    _ => None,
                };
                if st.term.modes.mouse_mode != MouseMode::Off && !shift {
                    if let Some(code) = btn_code {
                        st.reported_buttons |= 1u8 << code;
                        if let Some(pos) = st.grid_pos_at(x, y) {
                            if let Some(seq) = encode_mouse_button(&st.term, code, pos, true, mods)
                            {
                                let _ = st.pty.write_all(&seq);
                            }
                        }
                    }
                    return;
                }

                match button {
                    MouseButton::Left => {
                        // Open links/paths according to behavior.link_click.
                        let direct_click =
                            cfg_snapshot.behavior.link_click == LinkClickMode::Direct;
                        let click_opens_link = cfg_snapshot.behavior.open_urls
                            && if direct_click { !shift } else { mods.ctrl };
                        if click_opens_link {
                            let link = st.hover_url.clone().or_else(|| {
                                st.grid_pos_at(x, y)
                                    .and_then(|p| links::find_link_at(&st.term, p))
                            });
                            if let Some(link) = link {
                                self.open_url_external(&link.url);
                                return;
                            }
                        }
                        let Some(pos) = st.grid_pos_at(x, y) else {
                            st.selection = None;
                            st.drag = None;
                            if let Some(w) = &self.window {
                                w.request_redraw();
                            }
                            return;
                        };
                        // Multi-click detection.
                        let mut count = 1u8;
                        if let Some((t, px, py, btn, c)) = st.last_click {
                            if btn == button
                                && now.duration_since(t) < Duration::from_millis(450)
                                && (x - px).hypot(y - py) <= 8.0 * st.scale_factor
                            {
                                count = (c % 3) + 1;
                            }
                        }
                        st.last_click = Some((now, x, y, button, count));
                        let cols = st.term.cols;
                        match count {
                            2 => {
                                let span = st.term.row_abs(pos.line).map(|row| {
                                    let (s, e) = word_span(row, pos.col, cols);
                                    (s, e)
                                });
                                if let Some((s, e)) = span {
                                    st.selection = Some(Selection {
                                        anchor: GridPos {
                                            line: pos.line,
                                            col: s,
                                        },
                                        head: GridPos {
                                            line: pos.line,
                                            col: e,
                                        },
                                    });
                                    st.drag = None;
                                    if cfg_snapshot.behavior.copy_on_select {
                                        self.copy_selection();
                                    }
                                }
                            }
                            3 => {
                                let (start_line, end_line) =
                                    logical_line_bounds(&st.term, pos.line);
                                st.selection = Some(Selection {
                                    anchor: GridPos {
                                        line: start_line,
                                        col: 0,
                                    },
                                    head: GridPos {
                                        line: end_line,
                                        col: cols - 1,
                                    },
                                });
                                st.drag = None;
                                if cfg_snapshot.behavior.copy_on_select {
                                    self.copy_selection();
                                }
                            }
                            _ => {
                                if shift {
                                    if let Some(sel) = st.selection {
                                        st.selection = Some(Selection {
                                            anchor: sel.anchor,
                                            head: pos,
                                        });
                                    } else {
                                        st.drag = Some(DragSel {
                                            anchor: pos,
                                            head: pos,
                                            has_range: false,
                                        });
                                    }
                                } else {
                                    st.selection = None;
                                    st.drag = Some(DragSel {
                                        anchor: pos,
                                        head: pos,
                                        has_range: false,
                                    });
                                }
                            }
                        }
                        // Clicking the terminal gives it keyboard focus for IME.
                        if let Some(w) = &self.window {
                            w.focus_window();
                            w.request_redraw();
                        }
                    }
                    MouseButton::Middle => {
                        // Primary selection paste.
                        let text = st.clipboard_text(true);
                        if !text.is_empty() {
                            self.send_paste_text(&text, now);
                        }
                    }
                    MouseButton::Right => {
                        self.open_menu(x, y, now);
                    }
                    _ => {}
                }
            }
            ElementState::Released => {
                let btn_code: Option<u8> = match button {
                    MouseButton::Left => Some(0),
                    MouseButton::Middle => Some(1),
                    MouseButton::Right => Some(2),
                    _ => None,
                };
                if let Some(code) = btn_code {
                    let bit = 1u8 << code;
                    if st.reported_buttons & bit != 0 {
                        st.reported_buttons &= !bit;
                        if let Some(pos) = st.grid_pos_at(x, y) {
                            if let Some(seq) = encode_mouse_button(&st.term, code, pos, false, mods)
                            {
                                let _ = st.pty.write_all(&seq);
                            }
                        }
                    }
                }
                if button == MouseButton::Left {
                    if let Some(drag) = st.drag.take() {
                        if drag.has_range {
                            st.selection = Some(Selection {
                                anchor: drag.anchor,
                                head: drag.head,
                            });
                            if cfg_snapshot.behavior.copy_on_select {
                                self.copy_selection();
                            }
                        } else {
                            // A plain click only places the cursor; no highlight.
                            st.selection = None;
                        }
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
            }
        }
    }

    pub(super) fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        if self.restart_prompt.is_some() {
            return;
        }
        let (dx_raw, dy_lines, from_pixels) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x, y, false),
            MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32, true),
        };
        if !self.cube.open {
            if let Some((x, y)) = self.state.as_ref().and_then(|st| st.last_mouse_pos) {
                let mods = self.state.as_ref().map(|st| ext_mods(st.mods)).unwrap_or(0);
                let (dx, dy) = if from_pixels {
                    (dx_raw / 60.0, dy_lines / 60.0)
                } else {
                    (dx_raw, dy_lines)
                };
                if self.extension_on_mouse_wheel(x, y, dx, dy, mods) {
                    return;
                }
            }
        }
        if self.cube.open {
            let zoom_delta = if from_pixels {
                dy_lines / 60.0
            } else {
                dy_lines
            };
            if self.cube_via_wheel(zoom_delta) {
                return;
            }
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let now = Instant::now();
        if dy_lines == 0.0 {
            return;
        }
        // Ctrl+wheel zooms the font instead of scrolling/mouse reporting.
        if st.mods.ctrl {
            let zoom_delta = if from_pixels {
                dy_lines / 60.0
            } else {
                dy_lines
            };
            st.zoom_accum += zoom_delta;
            let steps = st.zoom_accum.trunc();
            st.zoom_accum -= steps;
            if steps != 0.0 {
                self.zoom_font(steps);
            }
            return;
        }
        st.zoom_accum = 0.0;
        let wheel_lines = self.config.scrolling.wheel_lines;
        let cell_h = st.font.cell_h.max(1.0);

        // Wheel reporting when the application captured the mouse.
        if st.term.modes.mouse_mode != MouseMode::Off && !st.mods.shift {
            let (button, dir) = if dy_lines > 0.0 {
                (64u8, 1.0f32)
            } else {
                (65u8, -1.0f32)
            };
            if let Some(pos) = st.grid_pos_at(
                st.last_mouse_pos.map(|p| p.0).unwrap_or(st.pad_x + 1.0),
                st.last_mouse_pos.map(|p| p.1).unwrap_or(st.pad_y + 1.0),
            ) {
                if let Some(seq) = encode_mouse_button(&st.term, button, pos, true, st.mods) {
                    let _ = st.pty.write_all(&seq);
                }
            }
            let _ = dir;
            return;
        }

        // Alternate screen without mouse tracking (less, man, editors):
        // translate wheel motion into cursor up/down keys so paging apps scroll.
        if st.term.alt_active {
            let up = dy_lines > 0.0;
            let steps = if from_pixels {
                (dy_lines.abs() / cell_h).ceil() as usize
            } else {
                (dy_lines.abs() * wheel_lines).round() as usize
            }
            .clamp(1, 40);
            let seq: &[u8] = match (up, st.term.modes.app_cursor_keys) {
                (true, true) => b"\x1bOA",
                (false, true) => b"\x1bOB",
                (true, false) => b"\x1b[A",
                (false, false) => b"\x1b[B",
            };
            let mut data = Vec::with_capacity(seq.len() * steps);
            for _ in 0..steps {
                data.extend_from_slice(seq);
            }
            let _ = st.pty.write_all(&data);
            st.blink_origin = now;
            return;
        }

        let delta_off = if from_pixels {
            // Winit: positive y means content should move down, i.e. reveal
            // earlier lines (increase our scrollback offset).
            st.scroll_accum += dy_lines / cell_h;
            let whole = st.scroll_accum.trunc();
            st.scroll_accum -= whole;
            whole
        } else {
            // LineDelta: positive y = content moves down (wheel up).
            st.scroll_accum = 0.0;
            dy_lines * wheel_lines
        };
        if delta_off == 0.0 {
            return;
        }
        let max = st.term.max_display_offset() as f32;
        let target = (st.scroll.target + delta_off).clamp(0.0, max);
        self.set_scroll_target(target, now, true);
    }
}

// -------------------------------------------------------------------------
// Grid / selection / link helpers on State
// -------------------------------------------------------------------------

fn logical_line_bounds(term: &Terminal, line: usize) -> (usize, usize) {
    let total = term.line_count();
    if total == 0 {
        return (line, line);
    }
    let mut start = line.min(total - 1);
    while start > 0 {
        if let Some(prev) = term.row_abs(start - 1) {
            if prev.wrapped {
                start -= 1;
                continue;
            }
        }
        break;
    }
    let mut end = line.min(total - 1);
    // Do not cross the alt-screen boundary into history.
    let limit = if term.alt_active {
        term.screen_start() + term.alt_screen.len()
    } else {
        total
    };
    while end + 1 < limit {
        if let Some(cur) = term.row_abs(end) {
            if cur.wrapped {
                end += 1;
                continue;
            }
        }
        break;
    }
    (start, end)
}

impl State {
    /// Update hover state (find bar buttons, menu items, link hover) and the
    /// window cursor icon. Returns true if a redraw is needed.
    pub fn update_hover_at(
        &mut self,
        x: f32,
        y: f32,
        hover_links: bool,
        window: Option<&Arc<Window>>,
    ) -> bool {
        let mut need_redraw = false;
        let mut icon = CursorIcon::Default;
        let mut new_link: Option<HoverLink> = None;

        // Menu hover (highest priority).
        let mut menu_hover_changed = false;
        let mut over_menu = false;
        if let Some(menu) = self.menu.as_mut() {
            let mut found = None;
            for &(rx, ry, rw, rh, idx) in &menu.rects {
                if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    if let Some(e) = menu.entries.get(idx) {
                        if e.enabled {
                            found = Some(idx);
                            over_menu = true;
                        }
                    }
                    break;
                }
            }
            if found != menu.hover {
                menu.hover = found;
                menu_hover_changed = true;
            }
            if over_menu {
                icon = CursorIcon::Pointer;
            }
        }
        if menu_hover_changed {
            need_redraw = true;
        }

        // Find bar hover.
        let mut search_hover_new = SearchHover::None;
        let mut over_search_ui = false;
        if self.search.open {
            if let Some(hit) = self.search_hits.hit(x, y) {
                if self.search_hits.in_bar(x, y) {
                    over_search_ui = true;
                    search_hover_new = hit;
                    if hit != SearchHover::None {
                        icon = CursorIcon::Pointer;
                    } else {
                        icon = CursorIcon::Text;
                    }
                }
            }
            if search_hover_new != self.search_hover {
                self.search_hover = search_hover_new;
                need_redraw = true;
            }
        }

        // Terminal grid link/path hover.
        if !over_menu && !over_search_ui && self.menu.is_none() {
            if let Some(pos) = self.grid_pos_at(x, y) {
                if icon == CursorIcon::Default {
                    icon = CursorIcon::Text;
                }
                if hover_links {
                    new_link = links::find_link_at(&self.term, pos);
                    if new_link.is_some() {
                        icon = CursorIcon::Pointer;
                    }
                }
            }
        }

        if new_link != self.hover_url {
            self.hover_url = new_link;
            need_redraw = true;
        }
        let prev_icon = self.cursor_icon;
        if let Some(w) = window {
            if icon != prev_icon {
                self.cursor_icon = icon;
                w.set_cursor(icon);
            }
        } else {
            self.cursor_icon = icon;
        }
        need_redraw
    }
}

// -------------------------------------------------------------------------
// Mouse reporting encoding
// -------------------------------------------------------------------------

fn mouse_coords(term: &Terminal, pos: GridPos) -> (usize, usize) {
    let screen_start = term.screen_start();
    let row = pos
        .line
        .saturating_sub(screen_start)
        .min(term.rows.saturating_sub(1));
    let mut col = pos.col.min(term.cols.saturating_sub(1));
    if let Some(r) = term.active_grid().get(row) {
        if col < r.cells.len() && cell_width(&r.cells[col]) == 0 && col > 0 {
            col -= 1;
        }
    }
    (col + 1, row + 1)
}

fn modifier_bits(mods: Mods) -> u8 {
    (if mods.shift { 4 } else { 0 })
        | (if mods.alt { 8 } else { 0 })
        | (if mods.ctrl { 16 } else { 0 })
}

fn encode_mouse_event(
    term: &Terminal,
    button_code: u8,
    pos: GridPos,
    press: bool,
    motion: bool,
    mods: Mods,
) -> Option<Vec<u8>> {
    let enc = term.modes.mouse_encoding;
    let (cx, cy) = mouse_coords(term, pos);
    let mod_bits = modifier_bits(mods);
    let mut cb = button_code + mod_bits;
    if motion {
        cb += 32;
    }
    if !press && enc != MouseEncoding::Sgr {
        // Legacy release: button 3 ("no button") with modifiers preserved.
        cb = 3 + mod_bits + if motion { 32 } else { 0 };
    }
    match enc {
        MouseEncoding::Sgr => {
            Some(format!("\x1b[<{cb};{cx};{cy}{}", if press { 'M' } else { 'm' }).into_bytes())
        }
        MouseEncoding::X10 => {
            if !press {
                return None;
            }
            let vals = [32u32 + cb as u32, 32 + cx as u32, 32 + cy as u32];
            if vals.iter().any(|&v| v > 255) {
                return None;
            }
            Some(vec![
                0x1b,
                b'[',
                b'M',
                vals[0] as u8,
                vals[1] as u8,
                vals[2] as u8,
            ])
        }
        MouseEncoding::Utf8 => {
            if !press {
                return None;
            }
            let mut out = vec![0x1b, b'[', b'M'];
            for v in [32u32 + cb as u32, 32 + cx as u32, 32 + cy as u32] {
                let ch = char::from_u32(v.min(0x10FFFF)).unwrap_or('?');
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
        MouseEncoding::Urxvt => Some(format!("\x1b[{};{};{}M", cb + 32, cx, cy).into_bytes()),
    }
}

fn encode_mouse_button(
    term: &Terminal,
    button: u8,
    pos: GridPos,
    press: bool,
    mods: Mods,
) -> Option<Vec<u8>> {
    encode_mouse_event(term, button, pos, press, false, mods)
}

fn encode_mouse_motion(
    term: &Terminal,
    pos: GridPos,
    reported_buttons: u8,
    mods: Mods,
) -> Option<Vec<u8>> {
    let button = if reported_buttons & 1 != 0 {
        0
    } else if reported_buttons & 2 != 0 {
        1
    } else if reported_buttons & 4 != 0 {
        2
    } else {
        3
    };
    encode_mouse_event(term, button, pos, true, true, mods)
}
