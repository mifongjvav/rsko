//! VT parser glue: maps `vte` parser callbacks onto `Terminal` state.
//!
//! SPDX-License-Identifier: MPL-2.0

use base64::Engine;
use vte::{Params, Perform};

use super::cell::*;
use super::*;
use crate::theme::{
    format_osc_rgb, pack_indexed, pack_rgb, parse_osc_color, COLOR_DEFAULT_BG, COLOR_DEFAULT_FG,
};

/// Feed bytes from the PTY into the terminal using a persistent `vte::Parser`.
pub fn feed<const N: usize>(parser: &mut vte::Parser<N>, term: &mut Terminal, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        if term.dcs_raw_shader {
            // Collect shader DCS bytes raw: vte only passes 7-bit DCS data
            // through (UTF-8 bytes >= 0x80 are dropped and 0x9C terminates),
            // which breaks non-ASCII GLSL comments. Stop only at ST (ESC \\),
            // preserving arbitrary UTF-8 source bytes across feed chunks.
            const CAP: usize = 1024 * 1024;
            let mut consumed = 0usize;
            let mut done = false;
            for &b in bytes {
                consumed += 1;
                if term.dcs_shader_esc {
                    term.dcs_shader_esc = false;
                    if b == b'\\' {
                        done = true;
                        break;
                    }
                    if term.dcs_buf.len() < CAP {
                        term.dcs_buf.push(0x1b);
                    }
                }
                if b == 0x1b {
                    term.dcs_shader_esc = true;
                    continue;
                }
                if term.dcs_buf.len() < CAP {
                    term.dcs_buf.push(b);
                }
            }
            bytes = &bytes[consumed..];
            if done {
                // Let vte consume the terminator so its state returns to
                // Ground; unhook() handles the collected shader payload.
                let mut performer = Performer { term };
                parser.advance(&mut performer, b"\x1b\\");
            }
            continue;
        }
        let mut performer = Performer { term };
        let consumed = parser.advance_until_terminated(&mut performer, bytes);
        if consumed == 0 {
            break;
        }
        bytes = &bytes[consumed..];
    }
}

struct Performer<'a> {
    term: &'a mut Terminal,
}

#[inline]
fn p_at(params: &Params, i: usize) -> Option<usize> {
    params
        .iter()
        .nth(i)
        .and_then(|s| s.first())
        .map(|v| *v as usize)
}

/// Parameter with the "zero means default" convention.
#[inline]
fn p_def(params: &Params, i: usize, default: usize) -> usize {
    match p_at(params, i) {
        Some(0) | None => default,
        Some(v) => v,
    }
}

/// Parameter where zero is meaningful (e.g. ED/EL modes).
#[inline]
fn p_raw(params: &Params, i: usize, default: usize) -> usize {
    p_at(params, i).unwrap_or(default)
}

fn parse_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((b - b'0') as u32)?;
    }
    Some(v)
}

fn strip_controls(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    s.chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .collect()
}

fn join_osc(params: &[&[u8]], sep: u8) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push(sep);
        }
        out.extend_from_slice(p);
    }
    out
}

impl Terminal {
    fn reply(&mut self, bytes: &[u8]) {
        self.responses.extend_from_slice(bytes);
    }

    fn reply_str(&mut self, s: &str) {
        self.responses.extend_from_slice(s.as_bytes());
    }

    // ---------------------------------------------------------------------
    // C0 controls
    // ---------------------------------------------------------------------

    fn execute_c0(&mut self, byte: u8) {
        match byte {
            0x07 => self.bell = true,
            0x08 => {
                self.pending_wrap = false;
                self.join_next = false;
                if self.cursor_col > 0 {
                    self.cursor_col -= 1;
                }
            }
            0x09 => self.tab_forward(1),
            0x0A | 0x0B | 0x0C => {
                if self.modes.newline {
                    self.cursor_col = 0;
                }
                self.linefeed();
            }
            0x0D => {
                self.cursor_col = 0;
                self.pending_wrap = false;
                self.join_next = false;
            }
            0x0E => self.gl = 1,
            0x0F => self.gl = 0,
            _ => {}
        }
    }

    // ---------------------------------------------------------------------
    // SGR
    // ---------------------------------------------------------------------

    fn sgr(&mut self, params: &Params) {
        let items: Vec<&[u16]> = params.iter().collect();
        if items.is_empty() {
            self.pen.reset_sgr();
            return;
        }
        let mut i = 0usize;
        while i < items.len() {
            let sub = items[i];
            let p = sub[0];
            match p {
                0 => self.pen.reset_sgr(),
                1 => self.pen.attrs |= A_BOLD,
                2 => self.pen.attrs |= A_DIM,
                3 => self.pen.attrs |= A_ITALIC,
                4 => {
                    let style = if sub.len() > 1 {
                        let s = sub[1].min(5) as u8;
                        s
                    } else {
                        UNDERLINE_SINGLE
                    };
                    self.pen.set_underline(style);
                }
                5 => {
                    self.pen.attrs = (self.pen.attrs & !A_BLINK_FAST) | A_BLINK;
                }
                6 => self.pen.attrs |= A_BLINK | A_BLINK_FAST,
                7 => self.pen.attrs |= A_INVERSE,
                8 => self.pen.attrs |= A_HIDDEN,
                9 => self.pen.attrs |= A_STRIKE,
                21 => self.pen.set_underline(UNDERLINE_DOUBLE),
                22 => self.pen.attrs &= !(A_BOLD | A_DIM),
                23 => self.pen.attrs &= !A_ITALIC,
                24 => self.pen.set_underline(UNDERLINE_NONE),
                25 => self.pen.attrs &= !(A_BLINK | A_BLINK_FAST),
                27 => self.pen.attrs &= !A_INVERSE,
                28 => self.pen.attrs &= !A_HIDDEN,
                29 => self.pen.attrs &= !A_STRIKE,
                30..=37 => self.pen.fg = pack_indexed((p - 30) as u8),
                38 => {
                    if let Some(c) = parse_extended_color(&items, &mut i, sub) {
                        self.pen.fg = c;
                    }
                }
                39 => self.pen.fg = COLOR_DEFAULT_FG,
                40..=47 => self.pen.bg = pack_indexed((p - 40) as u8),
                48 => {
                    if let Some(c) = parse_extended_color(&items, &mut i, sub) {
                        self.pen.bg = c;
                    }
                }
                49 => self.pen.bg = COLOR_DEFAULT_BG,
                53 => self.pen.attrs |= A_OVERLINE,
                55 => self.pen.attrs &= !A_OVERLINE,
                73 => {
                    self.pen.attrs = (self.pen.attrs & !A_SUBSCRIPT) | A_SUPERSCRIPT;
                }
                74 => {
                    self.pen.attrs = (self.pen.attrs & !A_SUPERSCRIPT) | A_SUBSCRIPT;
                }
                75 => self.pen.attrs &= !(A_SUPERSCRIPT | A_SUBSCRIPT),
                58 => {
                    if let Some(c) = parse_extended_color(&items, &mut i, sub) {
                        self.pen.ul_color = Some(self.packed_ul_to_rgb(c));
                    }
                }
                59 => self.pen.ul_color = None,
                90..=97 => self.pen.fg = pack_indexed((p - 90 + 8) as u8),
                100..=107 => self.pen.bg = pack_indexed((p - 100 + 8) as u8),
                _ => {}
            }
            i += 1;
        }
    }

    fn packed_ul_to_rgb(&self, packed: u32) -> u32 {
        match packed & 0xFF00_0000 {
            crate::theme::COLOR_IDX_TAG => self.theme.palette[(packed & 0xFF) as usize],
            crate::theme::COLOR_RGB_TAG => packed & 0x00FF_FFFF,
            crate::theme::COLOR_DEFAULT_BG => self.theme.background,
            _ => self.theme.foreground,
        }
    }

    // ---------------------------------------------------------------------
    // CSI dispatch
    // ---------------------------------------------------------------------

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], action: char) {
        // Intermediates with special meaning first.
        match (intermediates, action) {
            (b"?", 'u') => {
                let flags = self.kitty_keyboard_flags();
                self.reply_str(&format!("\x1b[?{flags}u"));
                return;
            }
            (b">", 'u') => {
                // Push current flags, then set the new flags.
                let flags = (p_raw(params, 0, 0) & 0xFF) as u8;
                if self.modes.kitty_keyboard_stack.is_empty() {
                    self.modes.kitty_keyboard_stack.push(0);
                }
                if self.modes.kitty_keyboard_stack.len() < 64 {
                    self.modes.kitty_keyboard_stack.push(flags);
                } else if let Some(top) = self.modes.kitty_keyboard_stack.last_mut() {
                    *top = flags;
                }
                return;
            }
            (b"<", 'u') => {
                let count = p_def(params, 0, 1);
                for _ in 0..count.min(64) {
                    if self.modes.kitty_keyboard_stack.len() > 1 {
                        self.modes.kitty_keyboard_stack.pop();
                    } else if let Some(top) = self.modes.kitty_keyboard_stack.last_mut() {
                        *top = 0;
                    }
                }
                return;
            }
            (b"=", 'u') => {
                // Progressive enhancement: set/reset bits in the current flags
                // directly (mode 1 = replace, 2 = set bits, 3 = reset bits).
                let flags = (p_raw(params, 0, 0) & 0xFF) as u8;
                let mode = p_raw(params, 1, 1);
                if self.modes.kitty_keyboard_stack.is_empty() {
                    self.modes.kitty_keyboard_stack.push(0);
                }
                if let Some(top) = self.modes.kitty_keyboard_stack.last_mut() {
                    match mode {
                        2 => *top |= flags,
                        3 => *top &= !flags,
                        _ => *top = flags,
                    }
                }
                return;
            }
            (b" ", 'q') => {
                let ps = p_raw(params, 0, 0).min(u16::MAX as usize) as u16;
                self.set_cursor_style(ps);
                return;
            }
            (b"!", 'p') => {
                self.soft_reset();
                return;
            }
            (b"?$", 'p') => {
                // DECRQM with private marker (the `?` is an intermediate byte).
                let mode = p_raw(params, 0, 0) as u16;
                let status = self.private_mode_status(mode);
                let s = format!("\x1b[?{mode};{status}$y");
                self.reply_str(&s);
                return;
            }
            (b"$", 'p') => {
                // DECRQM for ANSI modes.
                let mode = p_raw(params, 0, 0) as u16;
                let status = self.ansi_mode_status(mode);
                let s = format!("\x1b[{mode};{status}$y");
                self.reply_str(&s);
                return;
            }
            (b">", 'c') => {
                self.reply(b"\x1b[>0;1;0c");
                return;
            }
            (b"=", 'c') => {
                // Tertiary device attributes.
                self.reply(b"\x1bP!|00000000\x1b\\");
                return;
            }
            (_, 'c') if intermediates.is_empty() => {
                // Primary device attributes: VT220 with ANSI color.
                self.reply(b"\x1b[?62;4;22c");
                return;
            }
            (b"?", 'n') => {
                // DECXCPR (private cursor position report)
                match p_raw(params, 0, 0) {
                    6 => {
                        let row = self.cursor_row + 1;
                        let col = self.cursor_col + 1;
                        self.reply_str(&format!("\x1b[?{row};{col}R"));
                    }
                    _ => {}
                }
                return;
            }
            (_, 'h') | (_, 'l') => {
                let enable = action == 'h';
                if intermediates == b"?" {
                    for sub in params.iter() {
                        if let Some(&mode) = sub.first() {
                            self.set_private_mode(mode, enable, intermediates);
                        }
                    }
                } else if intermediates.is_empty() {
                    for sub in params.iter() {
                        if let Some(&mode) = sub.first() {
                            self.set_ansi_mode(mode, enable);
                        }
                    }
                }
                return;
            }
            _ => {}
        }
        if !intermediates.is_empty() {
            return;
        }

        match action {
            '@' => self.insert_chars(p_def(params, 0, 1)),
            'A' => self.move_cursor_up(p_def(params, 0, 1)),
            'B' => self.move_cursor_down(p_def(params, 0, 1)),
            'C' => self.move_cursor_right(p_def(params, 0, 1)),
            'D' => self.move_cursor_left(p_def(params, 0, 1)),
            'E' => {
                self.move_cursor_down(p_def(params, 0, 1));
                self.cursor_col = 0;
            }
            'F' => {
                self.move_cursor_up(p_def(params, 0, 1));
                self.cursor_col = 0;
            }
            'G' | '`' => {
                let col = p_def(params, 0, 1) - 1;
                self.set_cursor(self.cursor_row, col);
            }
            'H' | 'f' => {
                let mut row = p_def(params, 0, 1) - 1;
                let col = p_def(params, 1, 1) - 1;
                if self.modes.origin {
                    row = (row + self.scroll_top).min(self.scroll_bottom);
                } else {
                    row = row.min(self.rows - 1);
                }
                self.set_cursor(row, col);
            }
            'I' => self.tab_forward(p_def(params, 0, 1)),
            'J' => self.erase_display(p_raw(params, 0, 0).min(3) as u16),
            'K' => self.erase_line(p_raw(params, 0, 0).min(2) as u16),
            'L' => self.insert_lines(p_def(params, 0, 1)),
            'M' => self.delete_lines(p_def(params, 0, 1)),
            'P' => self.delete_chars(p_def(params, 0, 1)),
            'S' => self.scroll_up(p_def(params, 0, 1)),
            'T' => {
                // SD when not part of a multi-parameter mouse highlight sequence.
                if params.len() <= 1 {
                    self.scroll_down(p_def(params, 0, 1));
                }
            }
            'X' => self.erase_chars(p_def(params, 0, 1)),
            'Z' => self.tab_backward(p_def(params, 0, 1)),
            'a' => self.move_cursor_right(p_def(params, 0, 1)),
            'b' => self.repeat_last_char(p_def(params, 0, 1)),
            'd' => {
                let mut row = p_def(params, 0, 1) - 1;
                if self.modes.origin {
                    row = (row + self.scroll_top).min(self.scroll_bottom);
                } else {
                    row = row.min(self.rows - 1);
                }
                self.set_cursor(row, self.cursor_col);
            }
            'e' => self.move_cursor_down(p_def(params, 0, 1)),
            'g' => match p_raw(params, 0, 0) {
                0 => {
                    let c = self.cursor_col;
                    self.tabs[c] = false;
                }
                3 => self.tabs.iter_mut().for_each(|t| *t = false),
                _ => {}
            },
            'm' => self.sgr(params),
            'n' => match p_raw(params, 0, 0) {
                5 => self.reply(b"\x1b[0n"),
                6 => {
                    let (mut row, col) = (self.cursor_row + 1, self.cursor_col + 1);
                    if self.modes.origin {
                        row = row.saturating_sub(self.scroll_top);
                    }
                    self.reply_str(&format!("\x1b[{row};{col}R"));
                }
                15 => self.reply(b"\x1b[?13n"),
                _ => {}
            },
            'r' => {
                let top = p_def(params, 0, 1);
                let bottom = p_raw(params, 1, self.rows).clamp(1, self.rows);
                if top == 1 && bottom == self.rows {
                    self.reset_scroll_region();
                    self.cursor_home();
                } else if top < bottom {
                    self.set_scroll_region(top, bottom);
                }
            }
            's' => {
                if params.is_empty() {
                    self.save_cursor();
                }
            }
            't' => self.xtwinops(params),
            'u' => {
                if params.is_empty() {
                    self.restore_saved_cursor();
                }
            }
            'x' => {
                // DECREQTPARM
                let p = p_raw(params, 0, 0);
                if p == 0 || p == 1 {
                    self.reply_str(&format!("\x1b[{};1;1;112;112;1;0x", p + 2));
                }
            }
            _ => {}
        }
    }

    fn xtwinops(&mut self, params: &Params) {
        match p_raw(params, 0, 0) {
            18 => {
                let (r, c) = (self.rows, self.cols);
                self.reply_str(&format!("\x1b[8;{r};{c}t"));
            }
            14 => {
                if self.pixel_width > 0 && self.pixel_height > 0 {
                    let (w, h) = (self.pixel_width, self.pixel_height);
                    self.reply_str(&format!("\x1b[4;{h};{w}t"));
                }
            }
            21 => {
                let title = self.title.clone();
                self.reply_str(&format!("\x1b]l{title}\x1b\\"));
            }
            // 22/23 push/pop the title stack; 22 is NOT a query. Replying to
            // it injects stray bytes into full-screen apps like less.
            _ => {}
        }
    }

    // ---------------------------------------------------------------------
    // OSC dispatch
    // ---------------------------------------------------------------------

    fn osc_dispatch(&mut self, params: &[&[u8]]) {
        if params.is_empty() {
            return;
        }
        let cmd = parse_u32(params[0]).unwrap_or(0);
        match cmd {
            0 | 2 => {
                let raw = join_osc(&params[1..], b';');
                let title = strip_controls(&raw);
                self.title = title;
                self.title_changed = true;
            }
            1 => {}
            4 => {
                let mut i = 1usize;
                while i + 1 < params.len() {
                    if let Some(idx) = parse_u32(params[i]) {
                        let spec = params[i + 1];
                        if idx < 256 {
                            if spec == b"?" {
                                let rgb = self.theme.palette[idx as usize];
                                self.reply_str(&format!(
                                    "\x1b]4;{idx};{}\x1b\\",
                                    format_osc_rgb(rgb)
                                ));
                            } else if let Some(rgb) =
                                parse_osc_color(&String::from_utf8_lossy(spec))
                            {
                                self.theme.palette[idx as usize] = rgb;
                            }
                        }
                    }
                    i += 2;
                }
            }
            7 => {
                if params.len() > 1 {
                    let cwd = strip_controls(&join_osc(&params[1..], b';'));
                    if !cwd.is_empty() {
                        self.cwd = Some(cwd);
                    }
                }
            }
            8 => {
                if params.len() >= 3 {
                    let uri = join_osc(&params[2..], b';');
                    if uri.is_empty() {
                        self.pen.link = None;
                    } else {
                        let link_params = String::from_utf8_lossy(params[1]).into_owned();
                        let uri_str = strip_controls(&uri);
                        if uri_str.is_empty() {
                            self.pen.link = None;
                        } else {
                            let id = self.intern_link(&link_params, &uri_str);
                            self.pen.link = Some(id);
                        }
                    }
                }
            }
            10 | 11 | 12 => {
                if params.len() > 1 {
                    let spec = params[1];
                    if spec == b"?" {
                        let rgb = match cmd {
                            10 => self.theme.foreground,
                            11 => self.theme.background,
                            _ => self.theme.cursor,
                        };
                        self.reply_str(&format!("\x1b]{cmd};{}\x1b\\", format_osc_rgb(rgb)));
                    } else if let Some(rgb) = parse_osc_color(&String::from_utf8_lossy(spec)) {
                        match cmd {
                            10 => self.theme.foreground = rgb,
                            11 => self.theme.background = rgb,
                            _ => self.theme.cursor = rgb,
                        }
                    }
                }
            }
            52 => {
                if params.len() >= 3 {
                    let sel = match params[1].first().copied().unwrap_or(b'c') {
                        b'p' => ClipboardSelection::Primary,
                        b's' => ClipboardSelection::Select,
                        _ => ClipboardSelection::Clipboard,
                    };
                    let data = params[2];
                    if data == b"?" {
                        self.clipboard_queries.push(sel);
                    } else if let Ok(decoded) =
                        base64::engine::general_purpose::STANDARD.decode(data)
                    {
                        if let Ok(text) = String::from_utf8(decoded) {
                            self.clipboard_sets.push((sel, text));
                        }
                    }
                }
            }
            104 => {
                if params.len() <= 1 {
                    self.theme.palette = self.base_theme.palette;
                } else {
                    for p in &params[1..] {
                        if let Some(idx) = parse_u32(p) {
                            if idx < 256 {
                                self.theme.palette[idx as usize] =
                                    self.base_theme.palette[idx as usize];
                            }
                        }
                    }
                }
            }
            110 => self.theme.foreground = self.base_theme.foreground,
            111 => self.theme.background = self.base_theme.background,
            112 => self.theme.cursor = self.base_theme.cursor,
            133 => match params.get(1).and_then(|p| p.first()).copied() {
                Some(b'A') => self.mark_prompt(),
                Some(b'B') => self.mark_command_line(),
                Some(b'C') => self.mark_command_output(),
                Some(b'D') => self.mark_command_end(),
                _ => {}
            },
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], byte: u8) {
        match intermediates {
            [] => match byte {
                b'7' => self.save_cursor(),
                b'8' => self.restore_saved_cursor(),
                b'D' => self.linefeed(),
                b'E' => {
                    self.cursor_col = 0;
                    self.linefeed();
                }
                b'H' => {
                    let c = self.cursor_col;
                    self.tabs[c] = true;
                }
                b'M' => self.reverse_index(),
                b'=' => self.modes.app_keypad = true,
                b'>' => self.modes.app_keypad = false,
                b'c' => self.hard_reset(),
                b'Z' => self.reply(b"\x1b[?62;22c"),
                b'N' | b'O' | b'\\' => {}
                _ => {}
            },
            [b'#'] => {
                if byte == b'8' {
                    // DECALN: screen alignment test.
                    let cols = self.cols;
                    let rows = self.rows;
                    let mut test = Row::blank(cols);
                    for c in &mut test.cells {
                        c.ch = 'E';
                    }
                    let grid = self.active_grid_mut();
                    for r in 0..rows {
                        grid[r] = test.clone();
                    }
                    self.reset_scroll_region();
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                    self.pending_wrap = false;
                    self.join_next = false;
                }
            }
            [b'('] => {
                self.charsets[0] = if byte == b'0' {
                    Charset::DecSpecial
                } else {
                    Charset::Ascii
                };
            }
            [b')'] => {
                self.charsets[1] = if byte == b'0' {
                    Charset::DecSpecial
                } else {
                    Charset::Ascii
                };
            }
            _ => {}
        }
    }
}

impl Perform for Performer<'_> {
    fn print(&mut self, c: char) {
        self.term.print_char(c);
    }

    fn execute(&mut self, byte: u8) {
        self.term.execute_c0(byte);
    }

    fn hook(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        self.term.in_dcs = true;
        self.term.dcs_is_query = intermediates == b"$" && action == 'q';
        self.term.dcs_is_sixel = intermediates.is_empty() && action == 'q';
        self.term.dcs_is_shader = intermediates == b"+" && action == 's';
        self.term.dcs_raw_shader = self.term.dcs_is_shader;
        self.term.dcs_shader_esc = false;
        // Sixel P2: 0/2 = opaque background, 1 = transparent. Most emitters
        // omit params and expect transparent background.
        self.term.dcs_sixel_bg = p_at(params, 1).unwrap_or(1).min(2) as u8;
        self.term.dcs_buf.clear();
    }

    fn terminated(&self) -> bool {
        self.term.dcs_raw_shader
    }

    fn put(&mut self, byte: u8) {
        if self.term.in_dcs {
            let cap = if self.term.dcs_is_sixel {
                32 * 1024 * 1024
            } else if self.term.dcs_is_shader {
                1024 * 1024
            } else {
                4096
            };
            if self.term.dcs_buf.len() < cap {
                self.term.dcs_buf.push(byte);
            }
        }
    }

    fn unhook(&mut self) {
        if self.term.in_dcs {
            if self.term.dcs_is_query {
                self.term.reply_dcs_status();
            } else if self.term.dcs_is_sixel {
                let data = std::mem::take(&mut self.term.dcs_buf);
                let bg = self.term.dcs_sixel_bg;
                let ctx = self.term.image_ctx();
                if let Some(rows) = self.term.images.sixel(&data, bg, ctx) {
                    self.term.advance_after_image(rows);
                }
            } else if self.term.dcs_is_shader {
                let data = std::mem::take(&mut self.term.dcs_buf);
                self.term.handle_shader_dcs(&data);
            }
        }
        self.term.in_dcs = false;
        self.term.dcs_is_query = false;
        self.term.dcs_is_sixel = false;
        self.term.dcs_is_shader = false;
        self.term.dcs_raw_shader = false;
        self.term.dcs_shader_esc = false;
        self.term.dcs_buf.clear();
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        self.term.osc_dispatch(params);
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        self.term.csi_dispatch(params, intermediates, action);
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        self.term.esc_dispatch(intermediates, byte);
    }
}

impl Terminal {
    /// Handle a custom shader DCS payload (`ESC P + s <header>\n<GLSL> ESC \\`).
    /// Header keys: cmd=set|delete|clear, id, cols, rows, mode=full|shadertoy.
    fn handle_shader_dcs(&mut self, payload: &[u8]) {
        let text = String::from_utf8_lossy(payload);
        let (header, source) = match text.split_once('\n') {
            Some((h, s)) => (h, s),
            None => (text.as_ref(), ""),
        };
        let mut cmd = "set";
        let mut mode = "";
        let mut id: u32 = 0;
        let mut cols: usize = 40;
        let mut rows: usize = 15;
        for tok in header.split_whitespace() {
            let Some((k, v)) = tok.split_once('=') else {
                continue;
            };
            match k {
                "cmd" => {
                    cmd = match v {
                        "delete" => "delete",
                        "clear" => "clear",
                        _ => "set",
                    }
                }
                "mode" => {
                    mode = match v {
                        "full" => "full",
                        "shadertoy" => "shadertoy",
                        _ => "",
                    }
                }
                "id" => id = v.parse().unwrap_or(0),
                "cols" => cols = v.parse().unwrap_or(cols),
                "rows" => rows = v.parse().unwrap_or(rows),
                _ => {}
            }
        }
        match cmd {
            "clear" => {
                self.shaders.clear();
                return;
            }
            "delete" => {
                self.shaders.delete(id);
                return;
            }
            _ => {}
        }
        let source = source.trim();
        if source.is_empty() {
            log::warn!("custom shader: empty shader source");
            return;
        }
        let cols = cols.clamp(1, self.cols.max(1));
        let rows = rows.clamp(1, (self.rows.max(1) * 4).min(200));
        let created = web_time::Instant::now();
        // Reserve the placement and advance the cursor immediately; the GLSL
        // compiler (glslangValidator/naga) runs off the UI thread so terminal
        // input and rendering do not stall.
        let (id, uid) = self.shaders.reserve(
            id,
            cols,
            rows,
            self.alt_active,
            self.history.len() + self.cursor_row,
            self.cursor_col,
            created,
        );
        self.pending_shader_compiles
            .push(super::shaders::ShaderCompileRequest {
                uid,
                source: source.to_string(),
                mode: mode.to_string(),
            });
        log::debug!("custom shader placed: id={id} cols={cols} rows={rows} (compiling)");
        self.advance_after_image(rows);
    }

    /// Reply to DECRQSS (Request Status String). Supporting SGR and cursor
    /// style queries keeps programs like tmux and editors happy.
    fn reply_dcs_status(&mut self) {
        let query = self.dcs_buf.clone();
        let payload: Option<String> = match query.as_slice() {
            b"m" => {
                // Report a conservative, valid SGR representation of the pen.
                let mut parts: Vec<String> = Vec::new();
                let attrs = self.pen.attrs;
                if attrs & A_BOLD != 0 {
                    parts.push("1".into());
                }
                if attrs & A_DIM != 0 {
                    parts.push("2".into());
                }
                if attrs & A_ITALIC != 0 {
                    parts.push("3".into());
                }
                let ul = self.pen.underline();
                if ul != 0 {
                    parts.push(format!("4:{ul}"));
                }
                if attrs & A_BLINK != 0 {
                    parts.push(if attrs & A_BLINK_FAST != 0 { "6" } else { "5" }.into());
                }
                if attrs & A_INVERSE != 0 {
                    parts.push("7".into());
                }
                if attrs & A_HIDDEN != 0 {
                    parts.push("8".into());
                }
                if attrs & A_STRIKE != 0 {
                    parts.push("9".into());
                }
                if attrs & A_OVERLINE != 0 {
                    parts.push("53".into());
                }
                if attrs & A_SUPERSCRIPT != 0 {
                    parts.push("73".into());
                }
                if attrs & A_SUBSCRIPT != 0 {
                    parts.push("74".into());
                }
                match self.pen.fg & 0xFF00_0000 {
                    crate::theme::COLOR_IDX_TAG => {
                        parts.push(format!("38:5:{}", self.pen.fg & 0xFF))
                    }
                    crate::theme::COLOR_RGB_TAG => parts.push(format!(
                        "38:2::{}:{}:{}",
                        (self.pen.fg >> 16) & 0xFF,
                        (self.pen.fg >> 8) & 0xFF,
                        self.pen.fg & 0xFF
                    )),
                    _ => {}
                }
                match self.pen.bg & 0xFF00_0000 {
                    crate::theme::COLOR_IDX_TAG => {
                        parts.push(format!("48:5:{}", self.pen.bg & 0xFF))
                    }
                    crate::theme::COLOR_RGB_TAG => parts.push(format!(
                        "48:2::{}:{}:{}",
                        (self.pen.bg >> 16) & 0xFF,
                        (self.pen.bg >> 8) & 0xFF,
                        self.pen.bg & 0xFF
                    )),
                    _ => {}
                }
                if parts.is_empty() {
                    parts.push("0".into());
                }
                Some(format!("0;{}", parts.join(";")))
            }
            b" q" => {
                let ps = match (self.cursor_shape, self.cursor_blink) {
                    (CursorShape::Block, true) => 1,
                    (CursorShape::Block, false) => 2,
                    (CursorShape::Underline, true) => 3,
                    (CursorShape::Underline, false) => 4,
                    (CursorShape::Bar, true) => 5,
                    (CursorShape::Bar, false) => 6,
                };
                Some(format!("{ps} q"))
            }
            b"r" => Some(format!(
                "{};{}r",
                self.scroll_top + 1,
                self.scroll_bottom + 1
            )),
            _ => None,
        };
        if let Some(data) = payload {
            self.responses.extend_from_slice(b"\x1bP1$r");
            self.responses.extend_from_slice(data.as_bytes());
            self.responses.extend_from_slice(b"\x1b\\");
        } else {
            self.responses.extend_from_slice(b"\x1bP0$r\x1b\\");
        }
    }
}

/// Parse the color portion of an SGR 38/48/58 sequence, supporting both the
/// semicolon form (`38;2;r;g;b`, `38;5;n`) and the colon form
/// (`38:2::r:g:b`, `38:5:n`).
fn parse_extended_color(items: &[&[u16]], i: &mut usize, sub: &[u16]) -> Option<u32> {
    let clamp8 = |v: u16| v.min(255) as u32;
    if sub.len() > 1 {
        match sub[1] {
            2 => {
                if sub.len() >= 6 {
                    let (r, g, b) = (clamp8(sub[3]), clamp8(sub[4]), clamp8(sub[5]));
                    return Some(pack_rgb((r << 16) | (g << 8) | b));
                } else if sub.len() >= 5 {
                    let (r, g, b) = (clamp8(sub[2]), clamp8(sub[3]), clamp8(sub[4]));
                    return Some(pack_rgb((r << 16) | (g << 8) | b));
                }
            }
            5 => {
                if sub.len() >= 3 {
                    return Some(pack_indexed(clamp8(sub[2]) as u8));
                }
            }
            _ => {}
        }
        return None;
    }

    // Semicolon-separated form: consume following parameters.
    let mode = items.get(*i + 1)?.first().copied()?;
    match mode {
        2 => {
            let r = items.get(*i + 2)?.first().copied()?;
            let g = items.get(*i + 3)?.first().copied()?;
            let b = items.get(*i + 4)?.first().copied()?;
            *i += 4;
            Some(pack_rgb((clamp8(r) << 16) | (clamp8(g) << 8) | clamp8(b)))
        }
        5 => {
            let idx = items.get(*i + 2)?.first().copied()?;
            *i += 2;
            Some(pack_indexed(clamp8(idx) as u8))
        }
        _ => None,
    }
}
