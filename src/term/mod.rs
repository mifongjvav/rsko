//! The terminal emulator core: grid, cursor, scrolling, modes and buffer logic.
//!
//! Parsing lives in `parser.rs`, input encoding in `input.rs`. Both are part of
//! the same `Terminal` type.
//!
//! SPDX-License-Identifier: MPL-2.0

#[cfg(not(target_arch = "wasm32"))]
mod transfer;

pub mod cell;
pub mod images;
pub mod input;
pub mod parser;
pub mod shaders;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use crate::config::CursorShapeConfig;
use crate::theme::Theme;
use cell::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Bar,
}

impl From<CursorShapeConfig> for CursorShape {
    fn from(c: CursorShapeConfig) -> Self {
        match c {
            CursorShapeConfig::Block => CursorShape::Block,
            CursorShapeConfig::Bar => CursorShape::Bar,
            CursorShapeConfig::Underline => CursorShape::Underline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charset {
    Ascii,
    DecSpecial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseMode {
    Off,
    /// Mode 9: X10 compatibility, press only.
    X10,
    /// Mode 1000: press and release.
    Button,
    /// Mode 1002: button-event tracking (drag).
    ButtonMotion,
    /// Mode 1003: any-event tracking (all motion).
    AnyMotion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseEncoding {
    X10,
    Utf8,
    Sgr,
    Urxvt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardSelection {
    Clipboard,
    Primary,
    Select,
}

/// Graphic rendition / pen state applied to newly printed cells.
#[derive(Debug, Clone)]
pub struct Pen {
    pub fg: u32,
    pub bg: u32,
    /// Attribute bits (low 12 bits of `Cell::meta`).
    pub attrs: u32,
    pub ul_color: Option<u32>,
    pub link: Option<u32>,
}

impl Default for Pen {
    fn default() -> Self {
        Self {
            fg: crate::theme::COLOR_DEFAULT_FG,
            bg: crate::theme::COLOR_DEFAULT_BG,
            attrs: 0,
            ul_color: None,
            link: None,
        }
    }
}

impl Pen {
    pub fn reset_sgr(&mut self) {
        self.fg = crate::theme::COLOR_DEFAULT_FG;
        self.bg = crate::theme::COLOR_DEFAULT_BG;
        self.attrs = 0;
        self.ul_color = None;
    }

    #[inline]
    pub fn set_underline(&mut self, style: u8) {
        self.attrs = (self.attrs & !UNDERLINE_MASK) | (((style as u32) & 0x7) << UNDERLINE_SHIFT);
    }

    #[inline]
    pub fn underline(&self) -> u8 {
        ((self.attrs & UNDERLINE_MASK) >> UNDERLINE_SHIFT) as u8
    }
}

#[derive(Debug, Clone)]
pub struct SavedCursor {
    pub row: usize,
    pub col: usize,
    pub pending_wrap: bool,
    pub pen: Pen,
    pub origin_mode: bool,
    pub autowrap: bool,
    pub charsets: [Charset; 2],
    pub gl: usize,
}

#[derive(Debug, Clone)]
pub struct Hyperlink {
    pub uri: String,
}

#[derive(Debug, Clone)]
pub struct Modes {
    pub autowrap: bool,
    pub origin: bool,
    pub insert: bool,
    pub newline: bool,
    pub app_cursor_keys: bool,
    pub app_keypad: bool,
    pub reverse_video: bool,
    pub focus_reporting: bool,
    pub bracketed_paste: bool,
    pub synchronized_output: bool,
    pub mouse_mode: MouseMode,
    pub mouse_encoding: MouseEncoding,
    pub kitty_keyboard_stack: Vec<u8>,
    pub modify_other_keys: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Self {
            autowrap: true,
            origin: false,
            insert: false,
            newline: false,
            app_cursor_keys: false,
            app_keypad: false,
            reverse_video: false,
            focus_reporting: false,
            bracketed_paste: false,
            synchronized_output: false,
            mouse_mode: MouseMode::Off,
            mouse_encoding: MouseEncoding::X10,
            kitty_keyboard_stack: Vec::new(),
            modify_other_keys: false,
        }
    }
}

/// One shell command block announced via OSC 133 (`A` prompt start, `B`
/// command input start, `C` output start, `D` command finished). All line
/// indices are absolute (from the top of scrollback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandBlock {
    pub prompt_line: usize,
    pub command_line: Option<usize>,
    pub output_line: Option<usize>,
    pub end_line: Option<usize>,
}

pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    /// Unlimited scrollback for the main screen. Only grows; never truncated
    /// by line count (only cleared explicitly, or rebuilt during column resize).
    pub history: Vec<Row>,
    pub main_screen: Vec<Row>,
    pub alt_screen: Vec<Row>,
    pub alt_active: bool,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub pending_wrap: bool,
    pub scroll_top: usize,
    pub scroll_bottom: usize,
    pub tabs: Vec<bool>,
    pub pen: Pen,
    pub saved_cursor: Option<SavedCursor>,
    /// Snapshot of the main screen's cursor/pen while the alt screen is active.
    pub alt_saved: Option<SavedCursor>,
    pub modes: Modes,
    pub cursor_visible: bool,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    pub default_cursor_shape: CursorShape,
    pub default_cursor_blink: bool,
    pub theme: Theme,
    pub base_theme: Theme,
    pub title: String,
    pub cwd: Option<String>,
    pub links: Vec<Hyperlink>,
    link_index: HashMap<(String, String), u32>,
    pub responses: Vec<u8>,
    pub bell: bool,
    pub title_changed: bool,
    pub clipboard_sets: Vec<(ClipboardSelection, String)>,
    pub clipboard_queries: Vec<ClipboardSelection>,
    /// Lines scrolled up from the live bottom (0 = live view).
    pub display_offset: usize,
    /// Absolute line indices (from top of scrollback) where shells announced a
    /// prompt via OSC 133;A.
    pub prompt_marks: Vec<usize>,
    /// Command blocks collected from OSC 133 A/B/C/D markers.
    pub command_blocks: Vec<CommandBlock>,
    /// Bumped whenever existing absolute line indices may change (resize,
    /// scrollback clear, alt-screen switch, reset). Selections/searches use it
    /// to know when to invalidate.
    pub buffer_epoch: u64,
    pub join_next: bool,
    pub last_char: Option<char>,
    /// G0/G1 charset designations and which one is shifted in (SO/SI).
    pub charsets: [Charset; 2],
    pub gl: usize,
    /// Keyboard stacks saved while the alt screen is active (kitty protocol
    /// keeps separate stacks per screen).
    pub(crate) main_kitty_saved: Vec<u8>,
    pub(crate) alt_kitty_saved: Vec<u8>,
    pub(crate) key_serial: u32,
    pub pixel_width: usize,
    pub pixel_height: usize,
    /// Pending DCS payload is ignored, but tracked for DECRQSS / XTGETTCAP later.
    pub(crate) in_dcs: bool,
    pub(crate) dcs_is_query: bool,
    pub(crate) dcs_buf: Vec<u8>,
    pub(crate) dcs_is_sixel: bool,
    pub(crate) dcs_sixel_bg: u8,
    pub(crate) dcs_is_shader: bool,
    /// Shader DCS payload is collected raw until ST (`ESC \\`) so UTF-8
    /// comments/source bytes are not mangled by vte's C1 control handling.
    pub(crate) dcs_raw_shader: bool,
    pub(crate) dcs_shader_esc: bool,
    /// Sixel images.
    pub images: images::Images,
    /// Custom GLSL shader placements.
    pub shaders: shaders::ShaderStore,
    /// Shader DCS requests waiting to be compiled off the UI thread.
    pub pending_shader_compiles: Vec<shaders::ShaderCompileRequest>,
}

impl Terminal {
    pub fn new(
        cols: usize,
        rows: usize,
        theme: Theme,
        default_shape: CursorShape,
        default_blink: bool,
    ) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut tabs = vec![false; cols];
        for (i, t) in tabs.iter_mut().enumerate() {
            if i > 0 && i % 8 == 0 {
                *t = true;
            }
        }
        Self {
            cols,
            rows,
            history: Vec::new(),
            main_screen: (0..rows).map(|_| Row::blank(cols)).collect(),
            alt_screen: Vec::new(),
            alt_active: false,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            tabs,
            pen: Pen::default(),
            saved_cursor: None,
            alt_saved: None,
            modes: Modes::default(),
            cursor_visible: true,
            cursor_shape: default_shape,
            cursor_blink: default_blink,
            default_cursor_shape: default_shape,
            default_cursor_blink: default_blink,
            base_theme: theme.clone(),
            theme,
            title: String::new(),
            cwd: None,
            links: Vec::new(),
            link_index: HashMap::new(),
            responses: Vec::new(),
            bell: false,
            title_changed: false,
            clipboard_sets: Vec::new(),
            clipboard_queries: Vec::new(),
            display_offset: 0,
            prompt_marks: Vec::new(),
            command_blocks: Vec::new(),
            buffer_epoch: 0,
            join_next: false,
            last_char: None,
            charsets: [Charset::Ascii, Charset::Ascii],
            gl: 0,
            main_kitty_saved: Vec::new(),
            alt_kitty_saved: Vec::new(),
            key_serial: 0,
            pixel_width: 0,
            pixel_height: 0,
            in_dcs: false,
            dcs_is_query: false,
            dcs_buf: Vec::new(),
            dcs_is_sixel: false,
            dcs_sixel_bg: 1,
            dcs_is_shader: false,
            dcs_raw_shader: false,
            dcs_shader_esc: false,
            images: images::Images::new(),
            shaders: shaders::ShaderStore::new(),
            pending_shader_compiles: Vec::new(),
        }
    }

    // ---------------------------------------------------------------------
    // Grid accessors
    // ---------------------------------------------------------------------

    #[inline]
    pub fn active_grid(&self) -> &[Row] {
        if self.alt_active {
            &self.alt_screen
        } else {
            &self.main_screen
        }
    }

    #[inline]
    pub fn active_grid_mut(&mut self) -> &mut Vec<Row> {
        if self.alt_active {
            &mut self.alt_screen
        } else {
            &mut self.main_screen
        }
    }

    /// Number of addressable lines in the active buffer:
    /// scrollback + main screen, or history + alt screen when the alt screen is
    /// active (history belongs to the main screen).
    #[inline]
    pub fn line_count(&self) -> usize {
        self.history.len() + self.active_grid().len()
    }

    /// Absolute line index of the first row on the active screen.
    #[inline]
    pub fn screen_start(&self) -> usize {
        self.history.len()
    }

    pub fn row_abs(&self, abs: usize) -> Option<&Row> {
        let h = self.history.len();
        if abs < h {
            self.history.get(abs)
        } else {
            self.active_grid().get(abs - h)
        }
    }

    /// Absolute index of the cursor line.
    #[inline]
    pub fn cursor_abs_line(&self) -> usize {
        self.history.len() + self.cursor_row
    }

    #[inline]
    pub fn max_display_offset(&self) -> usize {
        if self.alt_active {
            0
        } else {
            self.history.len()
        }
    }

    pub fn set_display_offset(&mut self, offset: usize) {
        self.display_offset = offset.min(self.max_display_offset());
    }

    pub fn scroll_to_bottom(&mut self) {
        self.display_offset = 0;
    }

    /// Whether any visible cell uses slow (SGR 5) / fast (SGR 6) text blink.
    pub fn has_blinking_cells(&self) -> (bool, bool) {
        let mut slow = false;
        let mut fast = false;
        let h = self.history.len();
        let start = h.saturating_sub(self.display_offset);
        let end = (start + self.rows).min(self.line_count());
        for abs in start..end {
            let Some(row) = self.row_abs(abs) else {
                continue;
            };
            for cell in &row.cells {
                if cell.meta & A_BLINK != 0 && cell.meta & A_HIDDEN == 0 {
                    if cell.meta & A_BLINK_FAST != 0 {
                        fast = true;
                    } else {
                        slow = true;
                    }
                    if slow && fast {
                        return (slow, fast);
                    }
                }
            }
        }
        (slow, fast)
    }

    // ---------------------------------------------------------------------
    // Cursor & movement
    // ---------------------------------------------------------------------

    /// Row bounds for cursor movement: inside scroll region when origin mode
    /// is set, otherwise the whole screen.
    fn vertical_bounds(&self) -> (usize, usize) {
        if self.modes.origin {
            (self.scroll_top, self.scroll_bottom)
        } else {
            (0, self.rows - 1)
        }
    }

    pub fn cursor_home(&mut self) {
        self.pending_wrap = false;
        self.join_next = false;
        if self.modes.origin {
            self.cursor_row = self.scroll_top;
            self.cursor_col = 0;
        } else {
            self.cursor_row = 0;
            self.cursor_col = 0;
        }
    }

    pub fn move_cursor_up(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        let (top, bottom) = self.vertical_bounds();
        let base = if self.cursor_row < top || self.cursor_row > bottom {
            // Outside the region: stop at screen top.
            self.cursor_row.saturating_sub(n).max(0)
        } else {
            self.cursor_row.saturating_sub(n).max(top)
        };
        self.cursor_row = base.min(self.rows - 1);
    }

    pub fn move_cursor_down(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        let (top, bottom) = self.vertical_bounds();
        let next = self.cursor_row.saturating_add(n);
        if self.cursor_row < top || self.cursor_row > bottom {
            self.cursor_row = next.min(self.rows - 1);
        } else {
            self.cursor_row = next.min(bottom).min(self.rows - 1);
        }
    }

    pub fn move_cursor_left(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        self.cursor_col = self.cursor_col.saturating_sub(n);
    }

    pub fn move_cursor_right(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        self.cursor_col = self.cursor_col.saturating_add(n).min(self.cols - 1);
    }

    pub fn set_cursor(&mut self, row: usize, col: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        self.cursor_row = row.min(self.rows - 1);
        self.cursor_col = col.min(self.cols - 1);
    }

    pub fn snapshot_cursor(&self) -> SavedCursor {
        SavedCursor {
            row: self.cursor_row,
            col: self.cursor_col,
            pending_wrap: self.pending_wrap,
            pen: self.pen.clone(),
            origin_mode: self.modes.origin,
            autowrap: self.modes.autowrap,
            charsets: self.charsets,
            gl: self.gl,
        }
    }

    pub fn restore_cursor(&mut self, s: &SavedCursor) {
        self.cursor_row = s.row.min(self.rows - 1);
        self.cursor_col = s.col.min(self.cols - 1);
        self.pending_wrap = s.pending_wrap && self.cursor_col == self.cols - 1;
        self.pen = s.pen.clone();
        self.modes.origin = s.origin_mode;
        self.modes.autowrap = s.autowrap;
        self.charsets = s.charsets;
        self.gl = s.gl.min(1);
        self.join_next = false;
    }

    pub fn save_cursor(&mut self) {
        self.saved_cursor = Some(self.snapshot_cursor());
    }

    pub fn restore_saved_cursor(&mut self) {
        if let Some(s) = self.saved_cursor.clone() {
            self.restore_cursor(&s);
        }
    }

    /// Select the cursor shape/blink per DECSCUSR. `ps == 0` restores defaults.
    pub fn set_cursor_style(&mut self, ps: u16) {
        match ps {
            0 => {
                self.cursor_shape = self.default_cursor_shape;
                self.cursor_blink = self.default_cursor_blink;
            }
            1 => {
                self.cursor_shape = CursorShape::Block;
                self.cursor_blink = true;
            }
            2 => {
                self.cursor_shape = CursorShape::Block;
                self.cursor_blink = false;
            }
            3 => {
                self.cursor_shape = CursorShape::Underline;
                self.cursor_blink = true;
            }
            4 => {
                self.cursor_shape = CursorShape::Underline;
                self.cursor_blink = false;
            }
            5 => {
                self.cursor_shape = CursorShape::Bar;
                self.cursor_blink = true;
            }
            6 => {
                self.cursor_shape = CursorShape::Bar;
                self.cursor_blink = false;
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------------
    // Tabs
    // ---------------------------------------------------------------------

    pub fn tab_forward(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        for _ in 0..n {
            let mut c = self.cursor_col + 1;
            while c < self.cols && !self.tabs[c] {
                c += 1;
            }
            self.cursor_col = if c < self.cols { c } else { self.cols - 1 };
        }
    }

    pub fn tab_backward(&mut self, n: usize) {
        self.pending_wrap = false;
        self.join_next = false;
        for _ in 0..n {
            let mut c = self.cursor_col;
            loop {
                if c == 0 {
                    break;
                }
                c -= 1;
                if self.tabs[c] {
                    break;
                }
            }
            self.cursor_col = c;
        }
    }

    // ---------------------------------------------------------------------
    // Scrolling
    // ---------------------------------------------------------------------

    fn region_bounds(&self) -> (usize, usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1).max(top);
        (top, bottom)
    }

    /// Scroll the active scrolling region up by `n` lines. When the region is
    /// the full main screen, lines leave the top of the screen and enter the
    /// unlimited scrollback.
    pub fn scroll_up(&mut self, n: usize) {
        let (top, bottom) = self.region_bounds();
        let height = bottom - top + 1;
        let n = n.min(height);
        if n == 0 {
            return;
        }
        let full_main = top == 0 && bottom == self.rows - 1 && !self.alt_active;
        let cols = self.cols;
        if full_main {
            let screen = &mut self.main_screen;
            let drained: Vec<Row> = screen.drain(..n).collect();
            self.history.extend(drained);
            for _ in 0..n {
                screen.push(Row::blank(cols));
            }
            if self.display_offset > 0 {
                self.display_offset = (self.display_offset + n).min(self.history.len());
            }
        } else {
            let grid = self.active_grid_mut();
            grid.drain(top..top + n);
            let blanks: Vec<Row> = (0..n).map(|_| Row::blank(cols)).collect();
            let insert_at = bottom + 1 - n;
            grid.splice(insert_at..insert_at, blanks);
        }
    }

    /// Scroll the scrolling region down by `n` lines.
    pub fn scroll_down(&mut self, n: usize) {
        let (top, bottom) = self.region_bounds();
        let height = bottom - top + 1;
        let n = n.min(height);
        if n == 0 {
            return;
        }
        let cols = self.cols;
        let grid = self.active_grid_mut();
        grid.drain(bottom + 1 - n..=bottom);
        let blanks: Vec<Row> = (0..n).map(|_| Row::blank(cols)).collect();
        grid.splice(top..top, blanks);
    }

    pub fn linefeed(&mut self) {
        self.pending_wrap = false;
        self.join_next = false;
        let (_, bottom) = self.region_bounds();
        if self.cursor_row == bottom {
            self.scroll_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        }
    }

    pub fn reverse_index(&mut self) {
        self.pending_wrap = false;
        self.join_next = false;
        let (top, _) = self.region_bounds();
        if self.cursor_row == top {
            self.scroll_down(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
    }

    /// Insert `n` blank lines at the cursor row (IL), within the scroll region.
    pub fn insert_lines(&mut self, n: usize) {
        let (top, bottom) = self.region_bounds();
        if self.cursor_row < top || self.cursor_row > bottom {
            return;
        }
        let count = n.min(bottom - self.cursor_row + 1);
        let cols = self.cols;
        self.pending_wrap = false;
        let row = self.cursor_row;
        let grid = self.active_grid_mut();
        grid.drain(bottom + 1 - count..=bottom);
        let blanks: Vec<Row> = (0..count).map(|_| Row::blank(cols)).collect();
        grid.splice(row..row, blanks);
        self.cursor_col = 0;
    }

    /// Delete `n` lines at the cursor row (DL), within the scroll region.
    pub fn delete_lines(&mut self, n: usize) {
        let (top, bottom) = self.region_bounds();
        if self.cursor_row < top || self.cursor_row > bottom {
            return;
        }
        let count = n.min(bottom - self.cursor_row + 1);
        let cols = self.cols;
        self.pending_wrap = false;
        let row = self.cursor_row;
        let grid = self.active_grid_mut();
        grid.drain(row..row + count);
        let blanks: Vec<Row> = (0..count).map(|_| Row::blank(cols)).collect();
        grid.splice(bottom + 1 - count..bottom + 1 - count, blanks);
        self.cursor_col = 0;
    }

    // ---------------------------------------------------------------------
    // Printing
    // ---------------------------------------------------------------------

    #[inline]
    fn current_charset(&self) -> Charset {
        self.charsets[self.gl & 1]
    }

    fn map_charset(&self, c: char) -> char {
        if self.current_charset() == Charset::DecSpecial {
            dec_special(c).unwrap_or(c)
        } else {
            c
        }
    }

    fn combining_target(&self) -> Option<usize> {
        let mut col = if self.pending_wrap {
            self.cols - 1
        } else if self.cursor_col > 0 {
            self.cursor_col - 1
        } else {
            return None;
        };
        let row = &self.active_grid()[self.cursor_row];
        if col < row.cells.len() && cell_width(&row.cells[col]) == 0 {
            if col > 0 {
                col -= 1;
            } else {
                return None;
            }
        }
        Some(col)
    }

    pub fn print_char(&mut self, c: char) {
        let c = self.map_charset(c);
        let width = char_cell_width(c);

        // Joiners and variation selectors extend the previous grapheme; a
        // ZWJ joins the following base character into the same cell as well.
        if width == 0 {
            if let Some(col) = self.combining_target() {
                let row_idx = self.cursor_row;
                let row = &mut self.active_grid_mut()[row_idx];
                row.append_grapheme(col, c);
            }
            if c == '\u{200D}' {
                self.join_next = true;
            }
            return;
        }
        if self.join_next {
            if let Some(col) = self.combining_target() {
                let row_idx = self.cursor_row;
                let row = &mut self.active_grid_mut()[row_idx];
                row.append_grapheme(col, c);
                self.join_next = false;
                return;
            }
            self.join_next = false;
        }

        self.put_base_char(c, width as usize);
    }

    fn put_base_char(&mut self, ch: char, width: usize) {
        // Auto-wrap handling (deferred wrap).
        if self.pending_wrap {
            if self.modes.autowrap {
                self.soft_wrap();
            } else {
                self.pending_wrap = false;
            }
        }
        // A double-width glyph needs two columns; if only the last column is
        // free, wrap first when auto-wrap is enabled.
        if width == 2 && self.cursor_col + 2 > self.cols {
            if self.modes.autowrap && self.cols >= 2 {
                let row = self.cursor_row;
                self.active_grid_mut()[row].wrapped = true;
                self.cursor_col = 0;
                self.linefeed();
            } else {
                // Cannot represent the glyph: write a space so the cell is not
                // left in an inconsistent state.
                return;
            }
        }
        if width == 2 && self.cols < 2 {
            return;
        }

        let row_idx = self.cursor_row;
        let cols = self.cols;
        if self.modes.insert {
            let col = self.cursor_col;
            let bg = self.pen.bg;
            self.active_grid_mut()[row_idx].insert_blank(col, width.max(1), bg);
        }

        let col = self.cursor_col;
        let pen = self.pen.clone();
        {
            let row = &mut self.active_grid_mut()[row_idx];
            row.clear_extras_at(col);
            if width == 2 && col + 1 < cols {
                row.clear_extras_at(col + 1);
            }
            let wmeta = if width == 2 { WIDTH_WIDE } else { WIDTH_NARROW };
            row.cells[col] = Cell {
                ch,
                fg: pen.fg,
                bg: pen.bg,
                meta: make_meta(pen.attrs, wmeta),
            };
            if let Some(ul) = pen.ul_color {
                row.set_ul_color(col, ul);
            }
            if let Some(link) = pen.link {
                row.set_link(col, link);
            }
            if width == 2 {
                row.cells[col + 1] = Cell::spacer();
            }
            row.sanitize_wide();
        }

        self.join_next = false;
        self.last_char = Some(ch);
        self.cursor_col = col + width;
        if self.cursor_col >= self.cols {
            if self.modes.autowrap {
                self.cursor_col = self.cols - 1;
                self.pending_wrap = true;
            } else {
                self.cursor_col = self.cols - 1;
            }
        }
    }

    fn soft_wrap(&mut self) {
        self.pending_wrap = false;
        let row_idx = self.cursor_row;
        self.active_grid_mut()[row_idx].wrapped = true;
        self.cursor_col = 0;
        self.join_next = false;
        self.linefeed();
    }

    pub fn repeat_last_char(&mut self, n: usize) {
        if let Some(c) = self.last_char {
            let width = char_cell_width(c) as usize;
            let n = n.min(self.cols * self.rows);
            for _ in 0..n {
                self.put_base_char(c, width.max(1));
            }
        }
    }

    // ---------------------------------------------------------------------
    // Erasing / editing
    // ---------------------------------------------------------------------

    fn blank_bg(&self) -> u32 {
        self.pen.bg
    }

    /// Erase display: 0 = cursor to end, 1 = start to cursor, 2 = all,
    /// 3 = scrollback (xterm). Wide chars on boundaries are erased completely.
    pub fn erase_display(&mut self, mode: u16) {
        let bg = self.blank_bg();
        let (r, c) = (self.cursor_row, self.cursor_col);
        let cols = self.cols;
        match mode {
            0 => {
                let grid = self.active_grid_mut();
                grid[r].erase(c, cols, bg);
                for row in &mut grid[r + 1..] {
                    *row = Row::blank_with_bg(cols, bg);
                }
            }
            1 => {
                let grid = self.active_grid_mut();
                for row in &mut grid[..r] {
                    *row = Row::blank_with_bg(cols, bg);
                }
                grid[r].erase(0, c + 1, bg);
            }
            2 => {
                let grid = self.active_grid_mut();
                for row in grid.iter_mut() {
                    *row = Row::blank_with_bg(cols, bg);
                }
                if self.alt_active {
                    self.images.clear_alt();
                    self.shaders.clear_alt();
                } else {
                    self.images.clear_main_display();
                    self.shaders.clear_main_display();
                }
            }
            3 => {
                // ED 3 erases saved lines (scrollback) only; the active screen
                // stays untouched (xterm/kitty/foot behaviour).
                self.clear_scrollback();
                return;
            }
            _ => {}
        }
        // Erasing the screen does not move the cursor, but clears deferred wrap.
        if mode != 3 {
            self.pending_wrap = false;
        }
    }

    pub fn erase_line(&mut self, mode: u16) {
        let bg = self.blank_bg();
        let (r, c) = (self.cursor_row, self.cursor_col);
        let cols = self.cols;
        let row = &mut self.active_grid_mut()[r];
        match mode {
            0 => row.erase(c, cols, bg),
            1 => row.erase(0, c + 1, bg),
            2 => row.erase(0, cols, bg),
            _ => {}
        }
        self.pending_wrap = false;
    }

    pub fn erase_chars(&mut self, n: usize) {
        let bg = self.blank_bg();
        let (r, c) = (self.cursor_row, self.cursor_col);
        let end = (c + n).min(self.cols);
        let row = &mut self.active_grid_mut()[r];
        row.erase(c, end, bg);
        self.pending_wrap = false;
    }

    pub fn insert_chars(&mut self, n: usize) {
        let bg = self.blank_bg();
        let (r, c) = (self.cursor_row, self.cursor_col);
        let row = &mut self.active_grid_mut()[r];
        row.insert_blank(c, n, bg);
        if self.modes.insert {
            // ICH is explicit; no change to IRM.
        }
        self.pending_wrap = false;
    }

    pub fn delete_chars(&mut self, n: usize) {
        let bg = self.blank_bg();
        let (r, c) = (self.cursor_row, self.cursor_col);
        let row = &mut self.active_grid_mut()[r];
        row.delete_cells(c, n, bg);
        self.pending_wrap = false;
    }

    pub fn clear_scrollback(&mut self) {
        self.history.clear();
        self.history.shrink_to_fit();
        self.display_offset = 0;
        self.prompt_marks.clear();
        self.command_blocks.clear();
        self.images.clear();
        self.shaders.clear();
        self.buffer_epoch = self.buffer_epoch.wrapping_add(1);
    }

    // ---------------------------------------------------------------------
    // Scroll region / modes / alt screen
    // ---------------------------------------------------------------------

    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        // top/bottom are 1-based inclusive
        if top == 0 || bottom == 0 || top >= bottom || bottom > self.rows {
            return;
        }
        self.scroll_top = top - 1;
        self.scroll_bottom = bottom - 1;
        self.cursor_home();
    }

    pub fn reset_scroll_region(&mut self) {
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
    }

    pub fn enter_alt(&mut self, clear: bool, home: bool) {
        if self.alt_active {
            if clear {
                self.alt_screen = (0..self.rows).map(|_| Row::blank(self.cols)).collect();
                self.reset_scroll_region();
                if home {
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                    self.pending_wrap = false;
                }
            }
            return;
        }
        self.alt_saved = Some(self.snapshot_cursor());
        self.main_kitty_saved = std::mem::take(&mut self.modes.kitty_keyboard_stack);
        self.modes.kitty_keyboard_stack = std::mem::take(&mut self.alt_kitty_saved);
        self.alt_active = true;
        self.images.clear_alt();
        self.shaders.clear_alt();
        self.alt_screen = (0..self.rows).map(|_| Row::blank(self.cols)).collect();
        self.display_offset = 0;
        self.reset_scroll_region();
        self.buffer_epoch = self.buffer_epoch.wrapping_add(1);
        if home {
            self.cursor_row = 0;
            self.cursor_col = 0;
            self.pending_wrap = false;
            self.join_next = false;
        }
    }

    pub fn leave_alt(&mut self, _clear: bool, restore_cursor: bool) {
        if !self.alt_active {
            return;
        }
        self.alt_active = false;
        self.images.clear_alt();
        self.shaders.clear_alt();
        self.alt_screen.clear();
        self.alt_kitty_saved = std::mem::take(&mut self.modes.kitty_keyboard_stack);
        self.modes.kitty_keyboard_stack = std::mem::take(&mut self.main_kitty_saved);
        self.display_offset = 0;
        self.reset_scroll_region();
        self.buffer_epoch = self.buffer_epoch.wrapping_add(1);
        if let Some(s) = self.alt_saved.take() {
            if restore_cursor {
                self.restore_cursor(&s);
            } else {
                // Still restore the main cursor position; alt-screen cursor
                // movement must not leak into the main screen.
                self.cursor_row = s.row.min(self.rows - 1);
                self.cursor_col = s.col.min(self.cols - 1);
                self.pending_wrap = false;
            }
        }
    }

    /// Save cursor for the `CSI ? 1048 h/l` sequences.
    pub fn save_cursor_1048(&mut self) {
        self.save_cursor();
    }

    pub fn restore_cursor_1048(&mut self) {
        self.restore_saved_cursor();
    }

    pub fn kitty_keyboard_flags(&self) -> u8 {
        self.modes.kitty_keyboard_stack.last().copied().unwrap_or(0)
    }

    /// DEC private mode status for DECRQM: 1 set, 2 reset, 0 unknown.
    pub fn private_mode_status(&self, mode: u16) -> u8 {
        let b = |v: bool| if v { 1 } else { 2 };
        match mode {
            1 => b(self.modes.app_cursor_keys),
            5 => b(self.modes.reverse_video),
            6 => b(self.modes.origin),
            7 => b(self.modes.autowrap),
            25 => b(self.cursor_visible),
            47 | 1047 | 1049 => b(self.alt_active),
            1000 => b(self.modes.mouse_mode == MouseMode::Button),
            1002 => b(self.modes.mouse_mode == MouseMode::ButtonMotion),
            1003 => b(self.modes.mouse_mode == MouseMode::AnyMotion),
            1004 => b(self.modes.focus_reporting),
            1005 => b(self.modes.mouse_encoding == MouseEncoding::Utf8),
            1006 => b(self.modes.mouse_encoding == MouseEncoding::Sgr),
            1015 => b(self.modes.mouse_encoding == MouseEncoding::Urxvt),
            2004 => b(self.modes.bracketed_paste),
            2026 => b(self.modes.synchronized_output),
            2048 => b(self.modes.modify_other_keys),
            // Modes we accept as permanently reset.
            9 | 12 | 1007 | 1016 | 1034 | 1036 | 1039 => 2,
            _ => 0,
        }
    }

    pub fn ansi_mode_status(&self, mode: u16) -> u8 {
        let b = |v: bool| if v { 1 } else { 2 };
        match mode {
            4 => b(self.modes.insert),
            20 => b(self.modes.newline),
            _ => 0,
        }
    }

    pub fn set_private_mode(&mut self, mode: u16, enable: bool, _intermediates: &[u8]) -> bool {
        match mode {
            1 => self.modes.app_cursor_keys = enable,
            5 => self.modes.reverse_video = enable,
            6 => {
                self.modes.origin = enable;
                self.cursor_home();
            }
            7 => {
                self.modes.autowrap = enable;
                if !enable {
                    self.pending_wrap = false;
                }
            }
            12 => {
                // Cursor blink (att610). Keep the configured default.
            }
            25 => self.cursor_visible = enable,
            47 => {
                if enable {
                    self.enter_alt(false, false);
                } else {
                    self.leave_alt(false, true);
                }
            }
            1047 => {
                if enable {
                    self.enter_alt(true, false);
                } else {
                    self.leave_alt(true, true);
                }
            }
            1048 => {
                if enable {
                    self.save_cursor_1048();
                } else {
                    self.restore_cursor_1048();
                }
            }
            1049 => {
                if enable {
                    self.enter_alt(true, true);
                } else {
                    self.leave_alt(true, true);
                }
            }
            9 => {
                if enable {
                    self.modes.mouse_mode = MouseMode::X10;
                } else if self.modes.mouse_mode == MouseMode::X10 {
                    self.modes.mouse_mode = MouseMode::Off;
                }
            }
            1000 => {
                if enable {
                    self.modes.mouse_mode = MouseMode::Button;
                } else if self.modes.mouse_mode == MouseMode::Button {
                    self.modes.mouse_mode = MouseMode::Off;
                }
            }
            1002 => {
                if enable {
                    self.modes.mouse_mode = MouseMode::ButtonMotion;
                } else if self.modes.mouse_mode == MouseMode::ButtonMotion {
                    self.modes.mouse_mode = MouseMode::Off;
                }
            }
            1003 => {
                if enable {
                    self.modes.mouse_mode = MouseMode::AnyMotion;
                } else if self.modes.mouse_mode == MouseMode::AnyMotion {
                    self.modes.mouse_mode = MouseMode::Off;
                }
            }
            1004 => self.modes.focus_reporting = enable,
            1005 => {
                if enable {
                    self.modes.mouse_encoding = MouseEncoding::Utf8;
                } else if self.modes.mouse_encoding == MouseEncoding::Utf8 {
                    self.modes.mouse_encoding = MouseEncoding::X10;
                }
            }
            1006 => {
                if enable {
                    self.modes.mouse_encoding = MouseEncoding::Sgr;
                } else if self.modes.mouse_encoding == MouseEncoding::Sgr {
                    self.modes.mouse_encoding = MouseEncoding::X10;
                }
            }
            1015 => {
                if enable {
                    self.modes.mouse_encoding = MouseEncoding::Urxvt;
                } else if self.modes.mouse_encoding == MouseEncoding::Urxvt {
                    self.modes.mouse_encoding = MouseEncoding::X10;
                }
            }
            2004 => self.modes.bracketed_paste = enable,
            2026 => self.modes.synchronized_output = enable,
            2048 => self.modes.modify_other_keys = enable,
            // Accepted no-ops so apps probing them don't get confused.
            1007 | 1016 | 1034 | 1036 | 1039 => {}
            _ => return false,
        }
        true
    }

    pub fn set_ansi_mode(&mut self, mode: u16, enable: bool) -> bool {
        match mode {
            4 => self.modes.insert = enable,
            20 => self.modes.newline = enable,
            _ => return false,
        }
        true
    }

    // ---------------------------------------------------------------------
    // Reset
    // ---------------------------------------------------------------------

    /// DECSTR soft terminal reset.
    pub fn soft_reset(&mut self) {
        self.cursor_visible = true;
        self.pen.reset_sgr();
        self.saved_cursor = None;
        self.modes.autowrap = true;
        self.modes.origin = false;
        self.modes.insert = false;
        self.modes.newline = false;
        self.modes.app_cursor_keys = false;
        self.modes.app_keypad = false;
        self.modes.bracketed_paste = false;
        self.modes.synchronized_output = false;
        self.modes.mouse_mode = MouseMode::Off;
        self.reset_scroll_region();
        self.pending_wrap = false;
        self.join_next = false;
        self.cursor_shape = self.default_cursor_shape;
        self.cursor_blink = self.default_cursor_blink;
    }

    /// RIS hard terminal reset.
    pub fn hard_reset(&mut self) {
        let default_shape = self.default_cursor_shape;
        let default_blink = self.default_cursor_blink;
        let base_theme = self.base_theme.clone();
        let cols = self.cols;
        let rows = self.rows;
        // Never reuse an old epoch value: the app compares epochs to detect
        // invalidated selections/searches.
        let epoch = self.buffer_epoch.wrapping_add(1);
        *self = Terminal::new(cols, rows, base_theme, default_shape, default_blink);
        self.buffer_epoch = epoch;
    }

    // ---------------------------------------------------------------------
    // Resize & reflow
    // ---------------------------------------------------------------------

    /// Resize the terminal grid. Main screen content is reflowed when columns
    /// change (soft-wrapped lines are rewrapped); history is preserved.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);
        if new_cols == self.cols && new_rows == self.rows {
            return;
        }
        let old_cols = self.cols;
        let mut main_cursor = if self.alt_active {
            self.alt_saved
                .as_ref()
                .map(|s| (s.row, s.col, s.pending_wrap))
                .unwrap_or((self.cursor_row, self.cursor_col, self.pending_wrap))
        } else {
            (self.cursor_row, self.cursor_col, self.pending_wrap)
        };

        if new_cols != old_cols {
            let (nr, nc) = self.reflow_main(new_cols, new_rows, main_cursor.0, main_cursor.1);
            main_cursor.0 = nr;
            main_cursor.1 = nc;
            main_cursor.2 = false;

            if self.alt_active {
                for row in &mut self.alt_screen {
                    row.resize_width(new_cols);
                }
                if new_rows < self.alt_screen.len() {
                    self.alt_screen.truncate(new_rows);
                    self.cursor_row = self.cursor_row.min(new_rows - 1);
                } else {
                    while self.alt_screen.len() < new_rows {
                        self.alt_screen.push(Row::blank(new_cols));
                    }
                }
                self.cursor_col = self.cursor_col.min(new_cols - 1);
                self.cursor_row = self.cursor_row.min(new_rows - 1);
            }

            // Update tab stops for the new width.
            let old_cols_for_tabs = old_cols;
            self.tabs.resize(new_cols, false);
            for (i, t) in self.tabs.iter_mut().enumerate() {
                if i >= old_cols_for_tabs && i > 0 && i % 8 == 0 {
                    *t = true;
                }
            }
            self.tabs.truncate(new_cols);
            self.prompt_marks.clear();
            self.command_blocks.clear();
        } else {
            // Rows-only resize. Ignore empty padding rows below the cursor,
            // then (if the remaining content still doesn't fit) push the
            // oldest top rows into scrollback so the cursor stays visible.
            while self.main_screen.len() > main_cursor.0 + 1
                && self.main_screen.last().is_some_and(|r| r.is_blank())
            {
                self.main_screen.pop();
            }
            if new_rows < self.main_screen.len() {
                let removed = self.main_screen.len() - new_rows;
                let drained: Vec<Row> = self.main_screen.drain(..removed).collect();
                self.history.extend(drained);
                main_cursor.0 = main_cursor.0.saturating_sub(removed);
            } else {
                while self.main_screen.len() < new_rows {
                    self.main_screen.push(Row::blank(self.cols));
                }
            }
            main_cursor.0 = main_cursor.0.min(new_rows - 1);
            if self.alt_active {
                if new_rows < self.alt_screen.len() {
                    let removed = self.alt_screen.len() - new_rows;
                    self.alt_screen.drain(..removed);
                    self.cursor_row = self.cursor_row.saturating_sub(removed);
                } else {
                    while self.alt_screen.len() < new_rows {
                        self.alt_screen.push(Row::blank(self.cols));
                    }
                }
                self.cursor_row = self.cursor_row.min(new_rows - 1);
            }
        }

        self.cols = new_cols;
        self.rows = new_rows;
        if self.alt_active {
            if let Some(s) = &mut self.alt_saved {
                s.row = main_cursor.0.min(new_rows - 1);
                s.col = main_cursor.1.min(new_cols - 1);
                s.pending_wrap = false;
            }
        } else {
            self.cursor_row = main_cursor.0.min(new_rows - 1);
            self.cursor_col = main_cursor.1.min(new_cols - 1);
            self.pending_wrap = main_cursor.2 && self.cursor_col == new_cols - 1;
        }
        self.cursor_row = self.cursor_row.min(new_rows - 1);
        self.cursor_col = self.cursor_col.min(new_cols - 1);
        self.pending_wrap = false;
        self.join_next = false;
        self.reset_scroll_region();
        self.display_offset = 0;
        self.buffer_epoch = self.buffer_epoch.wrapping_add(1);
    }

    /// Reflow the main buffer (history + main screen) to `new_cols` columns and
    /// `new_rows` visible rows. `cursor_row` is relative to the main screen.
    /// Returns the new cursor position relative to the new main screen.
    fn reflow_main(
        &mut self,
        new_cols: usize,
        new_rows: usize,
        cursor_row: usize,
        cursor_col: usize,
    ) -> (usize, usize) {
        let h = self.history.len();
        let mut all = std::mem::take(&mut self.history);
        all.append(&mut self.main_screen);
        if all.is_empty() {
            self.main_screen = (0..new_rows).map(|_| Row::blank(new_cols)).collect();
            return (0, 0);
        }
        // When the alt screen is active, main_screen still keeps the main
        // buffer, so `h + cursor_row` is the absolute main cursor line.
        let cursor_row_abs = (h + cursor_row).min(all.len() - 1);
        // Trailing blank padding rows below the cursor are not scrollback
        // content: reflowing them must not push older real lines into history.
        while all.len() > cursor_row_abs + 1 && all.last().is_some_and(|r| r.is_blank()) {
            all.pop();
        }

        let mut out_rows: Vec<Row> = Vec::with_capacity(all.len() + new_rows);
        let mut cursor_new_abs = 0usize;
        let mut cursor_new_col = 0usize;
        let mut cursor_found = false;

        let mut line_start = 0usize;
        while line_start < all.len() {
            let mut line_end = line_start;
            while line_end + 1 < all.len() && all[line_end].wrapped {
                line_end += 1;
            }

            // Gather the logical line's cells, dropping wide spacers and trimming
            // trailing default blanks from the final physical row.
            let mut lcells: Vec<Cell> = Vec::new();
            let mut l_graphemes: Vec<(usize, Box<str>)> = Vec::new();
            let mut l_ul_colors: Vec<(usize, u32)> = Vec::new();
            let mut l_links: Vec<(usize, u32)> = Vec::new();
            let mut cursor_offset: Option<usize> = None;
            let mut display_pos = 0usize;

            for ridx in line_start..=line_end {
                let is_last = ridx == line_end;
                let row = &all[ridx];
                let row_cols = row.len();
                let mut content_end = row_cols;
                if is_last {
                    while content_end > 0 {
                        let c = content_end - 1;
                        let cell = &row.cells[c];
                        let has_extra = row.grapheme(c).is_some()
                            || row.ul_color(c).is_some()
                            || row.link(c).is_some();
                        if cell.is_default_blank() && !has_extra {
                            content_end -= 1;
                        } else {
                            break;
                        }
                    }
                }
                let mut c = 0usize;
                while c < content_end {
                    if ridx == cursor_row_abs && c == cursor_col && cursor_offset.is_none() {
                        cursor_offset = Some(display_pos);
                    }
                    let cell = row.cells[c];
                    let w = cell_width(&cell);
                    if w == 0 {
                        // Spacer: not a logical cell. Map a cursor sitting on it
                        // to the start of its wide lead.
                        if ridx == cursor_row_abs && c == cursor_col && cursor_offset.is_none() {
                            cursor_offset = Some(display_pos.saturating_sub(1));
                        }
                        c += 1;
                        continue;
                    }
                    let logical_idx = lcells.len();
                    lcells.push(cell);
                    if let Some(g) = row.grapheme(c) {
                        l_graphemes.push((logical_idx, g.into()));
                    }
                    if let Some(u) = row.ul_color(c) {
                        l_ul_colors.push((logical_idx, u));
                    }
                    if let Some(l) = row.link(c) {
                        l_links.push((logical_idx, l));
                    }
                    display_pos += w.max(1) as usize;
                    c += 1;
                }
                if ridx == cursor_row_abs && cursor_offset.is_none() {
                    // Cursor is in trailing trimmed blanks or at the end.
                    cursor_offset = Some(display_pos);
                }
            }
            if cursor_offset.is_none() && cursor_row_abs >= line_start && cursor_row_abs <= line_end
            {
                cursor_offset = Some(display_pos);
            }

            // Wrap the logical cells into rows of new_cols.
            let mut pos = 0usize;
            let mut logical_col = 0usize;
            loop {
                let mut row = Row::blank(new_cols);
                let mut col = 0usize;
                let row_start = logical_col;
                while pos < lcells.len() {
                    let cell = lcells[pos];
                    let w = cell_width(&cell).max(1) as usize;
                    if col + w > new_cols {
                        if col == 0 && w == 2 {
                            // new_cols == 1: degrade a wide glyph to narrow.
                            let mut degraded = cell;
                            degraded.meta = make_meta(meta_attrs(degraded.meta), WIDTH_NARROW);
                            row.cells[0] = degraded;
                            apply_logical_extras(
                                &mut row,
                                0,
                                pos,
                                &l_graphemes,
                                &l_ul_colors,
                                &l_links,
                            );
                            pos += 1;
                            logical_col += 1;
                        }
                        break;
                    }
                    row.cells[col] = cell;
                    apply_logical_extras(&mut row, col, pos, &l_graphemes, &l_ul_colors, &l_links);
                    if w == 2 {
                        row.cells[col + 1] = Cell::spacer();
                    }
                    col += w;
                    logical_col += w;
                    pos += 1;
                }
                row.wrapped = pos < lcells.len();
                row.cleanup_extras();

                if !cursor_found {
                    if let Some(off) = cursor_offset {
                        let row_end = logical_col;
                        if off >= row_start && (off < row_end || (!row.wrapped && off <= row_end)) {
                            cursor_new_abs = out_rows.len();
                            cursor_new_col = off.saturating_sub(row_start).min(new_cols - 1);
                            cursor_found = true;
                        }
                    }
                }
                out_rows.push(row);
                if pos >= lcells.len() {
                    break;
                }
            }

            line_start = line_end + 1;
        }

        if !cursor_found {
            cursor_new_abs = cursor_new_abs.min(out_rows.len().saturating_sub(1));
            cursor_new_col = 0;
        }

        let total = out_rows.len();
        let mut hist_len = total.saturating_sub(new_rows);
        if cursor_new_abs < hist_len {
            hist_len = cursor_new_abs;
        }
        let mut screen: Vec<Row> = out_rows.split_off(hist_len);
        screen.truncate(new_rows);
        while screen.len() < new_rows {
            screen.push(Row::blank(new_cols));
        }
        let cursor_row_new = cursor_new_abs.saturating_sub(hist_len).min(new_rows - 1);
        let cursor_col_new = cursor_new_col.min(new_cols - 1);
        self.history = out_rows;
        self.main_screen = screen;
        (cursor_row_new, cursor_col_new)
    }

    /// Record an OSC 133;A prompt start at the cursor's absolute line.
    pub fn mark_prompt(&mut self) {
        if self.alt_active {
            return;
        }
        let abs = self.history.len() + self.cursor_row;
        if self.prompt_marks.last() != Some(&abs) {
            self.prompt_marks.push(abs);
        }
        if self
            .command_blocks
            .last()
            .is_none_or(|b| b.prompt_line != abs)
        {
            self.command_blocks.push(CommandBlock {
                prompt_line: abs,
                command_line: None,
                output_line: None,
                end_line: None,
            });
        }
    }

    /// Record an OSC 133;B command input start.
    pub fn mark_command_line(&mut self) {
        if self.alt_active {
            return;
        }
        let abs = self.history.len() + self.cursor_row;
        match self.command_blocks.last_mut() {
            Some(block) => {
                if block.command_line.is_none() {
                    block.command_line = Some(abs);
                }
            }
            None => self.command_blocks.push(CommandBlock {
                prompt_line: abs,
                command_line: Some(abs),
                output_line: None,
                end_line: None,
            }),
        }
    }

    /// Record an OSC 133;C command output start.
    pub fn mark_command_output(&mut self) {
        if self.alt_active {
            return;
        }
        let abs = self.history.len() + self.cursor_row;
        match self.command_blocks.last_mut() {
            Some(block) => {
                if block.output_line.is_none() {
                    block.output_line = Some(abs);
                }
            }
            None => self.command_blocks.push(CommandBlock {
                prompt_line: abs,
                command_line: None,
                output_line: Some(abs),
                end_line: None,
            }),
        }
    }

    /// Record an OSC 133;D command finished marker.
    pub fn mark_command_end(&mut self) {
        if self.alt_active {
            return;
        }
        let abs = self.history.len() + self.cursor_row;
        if let Some(block) = self.command_blocks.last_mut() {
            if block.end_line.is_none() {
                block.end_line = Some(abs);
            }
        }
    }

    /// Register or reuse an OSC 8 hyperlink, returning its id.
    pub fn intern_link(&mut self, params: &str, uri: &str) -> u32 {
        let key = (params.to_string(), uri.to_string());
        if let Some(&id) = self.link_index.get(&key) {
            return id;
        }
        let id = self.links.len() as u32;
        self.links.push(Hyperlink {
            uri: uri.to_string(),
        });
        self.link_index.insert(key, id);
        id
    }

    pub fn hyperlink_uri(&self, id: u32) -> Option<&str> {
        self.links.get(id as usize).map(|h| h.uri.as_str())
    }

    pub fn set_pixel_size(&mut self, width: usize, height: usize) {
        self.pixel_width = width;
        self.pixel_height = height;
    }

    /// Context needed by image protocol handlers (cursor + cell geometry).
    pub fn image_ctx(&self) -> images::ImageCtx {
        let cell_h = if self.rows > 0 && self.pixel_height > 0 {
            self.pixel_height as f32 / self.rows as f32
        } else {
            16.0
        };
        images::ImageCtx {
            cursor_col: self.cursor_col,
            cell_h: cell_h.max(1.0),
            anchor_abs: self.history.len() + self.cursor_row,
            alt: self.alt_active,
        }
    }

    /// Move the cursor to column 0 of the line below a displayed Sixel image
    /// (`rows` terminal rows tall, scrolling the screen as needed).
    /// Drain pending shader compile requests whose placeholder still exists
    /// (deleted/cleared placements are skipped).
    pub fn take_pending_shader_compiles(&mut self) -> Vec<shaders::ShaderCompileRequest> {
        let mut out = std::mem::take(&mut self.pending_shader_compiles);
        out.retain(|r| self.shaders.has_uid(r.uid));
        out
    }

    pub fn advance_after_image(&mut self, rows: usize) {
        let rows = rows.min(self.rows.saturating_mul(16).max(1));
        for _ in 0..rows {
            self.linefeed();
        }
        self.cursor_col = 0;
        self.pending_wrap = false;
    }
}

/// Binary-search helper for logical-line extras during reflow.
fn apply_logical_extras(
    row: &mut Row,
    col: usize,
    logical_idx: usize,
    graphemes: &[(usize, Box<str>)],
    ul_colors: &[(usize, u32)],
    links: &[(usize, u32)],
) {
    if let Ok(i) = graphemes.binary_search_by_key(&logical_idx, |(k, _)| *k) {
        row.set_grapheme(col, graphemes[i].1.clone());
    }
    if let Ok(i) = ul_colors.binary_search_by_key(&logical_idx, |(k, _)| *k) {
        row.set_ul_color(col, ul_colors[i].1);
    }
    if let Ok(i) = links.binary_search_by_key(&logical_idx, |(k, _)| *k) {
        row.set_link(col, links[i].1);
    }
}

/// Display width of a single char as used by the terminal grid.
/// Zero-width chars (combining marks, ZWJ, variation selectors, emoji
/// modifiers) return 0 and are merged into the preceding cell.
pub fn char_cell_width(c: char) -> u8 {
    let cp = c as u32;
    // Emoji modifiers (skin tones), variation selectors, ZWJ, tag characters.
    if (0x1F3FB..=0x1F3FF).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
        || (0xE0100..=0xE01EF).contains(&cp)
        || cp == 0x200D
        || (0xE0020..=0xE007F).contains(&cp)
        || cp == 0x20E3
    {
        return 0;
    }
    use unicode_width::UnicodeWidthChar;
    match c.width() {
        Some(0) => 0,
        Some(1) => 1,
        Some(_) => 2,
        None => 0,
    }
}

/// DEC Special Graphics character set mapping.
fn dec_special(c: char) -> Option<char> {
    Some(match c {
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        _ => return None,
    })
}
