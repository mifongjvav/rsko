//! Compact terminal grid storage: 16-byte cells, rows, and rare per-row extras.
//!
//! SPDX-License-Identifier: MPL-2.0

use crate::theme::{COLOR_DEFAULT_BG, COLOR_DEFAULT_FG};

// Cell `meta` bit layout:
//   bits 0..=11  attributes (flags + underline style; bit 11 = fast blink)
//   bits 12..=13 cell width: 0 = continuation of a wide char, 1 = normal, 2 = wide lead
//   bits 14..=15 superscript / subscript (SGR 73/74)
pub const A_BOLD: u32 = 1 << 0;
pub const A_ITALIC: u32 = 1 << 1;
pub const A_DIM: u32 = 1 << 2;
pub const A_BLINK: u32 = 1 << 3;
pub const A_INVERSE: u32 = 1 << 4;
pub const A_HIDDEN: u32 = 1 << 5;
pub const A_STRIKE: u32 = 1 << 6;
pub const A_OVERLINE: u32 = 1 << 7;
pub const UNDERLINE_SHIFT: u32 = 8;
pub const UNDERLINE_MASK: u32 = 0x7 << UNDERLINE_SHIFT;
pub const A_BLINK_FAST: u32 = 1 << 11;
pub const A_SUPERSCRIPT: u32 = 1 << 14;
pub const A_SUBSCRIPT: u32 = 1 << 15;
pub const ATTRS_MASK: u32 = 0x0FFF | A_SUPERSCRIPT | A_SUBSCRIPT;
pub const WIDTH_SHIFT: u32 = 12;
pub const WIDTH_MASK: u32 = 0x3 << WIDTH_SHIFT;
pub const WIDTH_SPACER: u32 = 0 << WIDTH_SHIFT;
pub const WIDTH_NARROW: u32 = 1 << WIDTH_SHIFT;
pub const WIDTH_WIDE: u32 = 2 << WIDTH_SHIFT;

pub const UNDERLINE_NONE: u8 = 0;
pub const UNDERLINE_SINGLE: u8 = 1;
pub const UNDERLINE_DOUBLE: u8 = 2;
pub const UNDERLINE_CURLY: u8 = 3;
pub const UNDERLINE_DOTTED: u8 = 4;
pub const UNDERLINE_DASHED: u8 = 5;

#[inline]
pub const fn make_meta(attrs: u32, width: u32) -> u32 {
    (attrs & ATTRS_MASK) | (width & WIDTH_MASK)
}

#[inline]
pub const fn meta_attrs(meta: u32) -> u32 {
    meta & ATTRS_MASK
}

#[inline]
pub const fn underline_style(meta: u32) -> u8 {
    ((meta & UNDERLINE_MASK) >> UNDERLINE_SHIFT) as u8
}

#[inline]
pub const fn cell_width(cell: &Cell) -> u8 {
    ((cell.meta & WIDTH_MASK) >> WIDTH_SHIFT) as u8
}

/// A single grid cell. Exactly 16 bytes so scrollback stays compact.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub fg: u32,
    pub bg: u32,
    pub meta: u32,
}

const _: () = assert!(std::mem::size_of::<Cell>() == 16);

impl Cell {
    #[inline]
    pub const fn blank() -> Self {
        Self {
            ch: ' ',
            fg: COLOR_DEFAULT_FG,
            bg: COLOR_DEFAULT_BG,
            meta: WIDTH_NARROW,
        }
    }

    /// Blank cell erased with the given background (BCE).
    #[inline]
    pub const fn blank_with_bg(bg: u32) -> Self {
        Self {
            ch: ' ',
            fg: COLOR_DEFAULT_FG,
            bg,
            meta: WIDTH_NARROW,
        }
    }

    #[inline]
    pub const fn spacer() -> Self {
        Self {
            ch: ' ',
            fg: COLOR_DEFAULT_FG,
            bg: COLOR_DEFAULT_BG,
            meta: WIDTH_SPACER,
        }
    }

    #[inline]
    pub fn is_default_blank(&self) -> bool {
        self.ch == ' '
            && self.fg == COLOR_DEFAULT_FG
            && self.bg == COLOR_DEFAULT_BG
            && self.meta == WIDTH_NARROW
    }
}

/// Rare per-cell data kept out of the hot `Cell` struct.
#[derive(Clone, Debug, Default)]
pub struct RowExtras {
    /// Full grapheme cluster for multi-codepoint cells (keyed by cell column).
    pub graphemes: Vec<(u16, Box<str>)>,
    /// Explicit underline color (0xRRGGBB), keyed by cell column.
    pub ul_colors: Vec<(u16, u32)>,
    /// OSC 8 hyperlink id, keyed by cell column.
    pub links: Vec<(u16, u32)>,
}

impl RowExtras {
    fn is_empty(&self) -> bool {
        self.graphemes.is_empty() && self.ul_colors.is_empty() && self.links.is_empty()
    }
}

fn sorted_get<'a, T>(v: &'a [(u16, T)], col: u16) -> Option<&'a T> {
    v.binary_search_by_key(&col, |(c, _)| *c)
        .ok()
        .map(|i| &v[i].1)
}

fn sorted_set<T>(v: &mut Vec<(u16, T)>, col: u16, value: T) {
    match v.binary_search_by_key(&col, |(c, _)| *c) {
        Ok(i) => v[i].1 = value,
        Err(i) => v.insert(i, (col, value)),
    }
}

fn sorted_remove(v: &mut Vec<(u16, u32)>, col: u16) {
    if let Ok(i) = v.binary_search_by_key(&col, |(c, _)| *c) {
        v.remove(i);
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// True when the next row is a soft-wrapped continuation of this row.
    pub wrapped: bool,
    pub extras: Option<Box<RowExtras>>,
}

impl Row {
    pub fn blank(cols: usize) -> Self {
        Self {
            cells: vec![Cell::blank(); cols],
            wrapped: false,
            extras: None,
        }
    }

    pub fn blank_with_bg(cols: usize, bg: u32) -> Self {
        Self {
            cells: vec![Cell::blank_with_bg(bg); cols],
            wrapped: false,
            extras: None,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    pub fn extra_mut(&mut self) -> &mut RowExtras {
        self.extras
            .get_or_insert_with(|| Box::new(RowExtras::default()))
    }

    /// True when every cell is the default blank and there are no extras.
    pub fn is_blank(&self) -> bool {
        self.cells.iter().all(|c| c.is_default_blank())
            && self.extras.as_ref().is_none_or(|e| e.is_empty())
    }

    pub fn cleanup_extras(&mut self) {
        if let Some(e) = &self.extras {
            if e.is_empty() {
                self.extras = None;
            }
        }
    }

    pub fn grapheme(&self, col: usize) -> Option<&str> {
        let e = self.extras.as_deref()?;
        sorted_get(&e.graphemes, col as u16).map(|s| s.as_ref())
    }

    pub fn set_grapheme(&mut self, col: usize, text: Box<str>) {
        sorted_set(&mut self.extra_mut().graphemes, col as u16, text);
    }

    pub fn ul_color(&self, col: usize) -> Option<u32> {
        let e = self.extras.as_deref()?;
        sorted_get(&e.ul_colors, col as u16).copied()
    }

    pub fn set_ul_color(&mut self, col: usize, rgb: u32) {
        sorted_set(&mut self.extra_mut().ul_colors, col as u16, rgb);
    }

    pub fn link(&self, col: usize) -> Option<u32> {
        let e = self.extras.as_deref()?;
        sorted_get(&e.links, col as u16).copied()
    }

    pub fn set_link(&mut self, col: usize, id: u32) {
        sorted_set(&mut self.extra_mut().links, col as u16, id);
    }

    pub fn clear_extras_at(&mut self, col: usize) {
        if let Some(e) = self.extras.as_deref_mut() {
            let c = col as u16;
            if let Ok(i) = e.graphemes.binary_search_by_key(&c, |(k, _)| *k) {
                e.graphemes.remove(i);
            }
            sorted_remove(&mut e.ul_colors, c);
            sorted_remove(&mut e.links, c);
        }
    }

    /// Text of a cell: the full grapheme if present, else its base character.
    pub fn cell_text(&self, col: usize) -> String {
        if let Some(e) = self.extras.as_deref() {
            if let Some(g) = sorted_get(&e.graphemes, col as u16) {
                return g.to_string();
            }
        }
        self.cells
            .get(col)
            .map(|c| c.ch.to_string())
            .unwrap_or_default()
    }

    /// Ensure wide-char lead/spacer pairs are consistent after edits.
    pub fn sanitize_wide(&mut self) {
        let cols = self.cells.len();
        let mut i = 0;
        while i < cols {
            let w = cell_width(&self.cells[i]);
            if w == 0 {
                // Orphan spacer: turn into a blank, narrow cell.
                let bg = self.cells[i].bg;
                self.cells[i] = Cell::blank_with_bg(bg);
                self.clear_extras_at(i);
                i += 1;
            } else if w == 2 {
                if i + 1 >= cols || cell_width(&self.cells[i + 1]) != 0 {
                    // Wide lead without a spacer: degrade to a narrow blank.
                    let bg = self.cells[i].bg;
                    self.cells[i] = Cell::blank_with_bg(bg);
                    self.clear_extras_at(i);
                    i += 1;
                } else {
                    i += 2;
                }
            } else {
                // A narrow cell followed by a spacer means the lead was overwritten.
                if i + 1 < cols && cell_width(&self.cells[i + 1]) == 0 {
                    let bg = self.cells[i + 1].bg;
                    self.cells[i + 1] = Cell::blank_with_bg(bg);
                }
                i += 1;
            }
        }
        self.cleanup_extras();
    }

    fn shift_extras_right(&mut self, at: usize, n: usize, cols: usize) {
        let Some(e) = self.extras.as_deref_mut() else {
            return;
        };
        let at = at as u16;
        let n = n as u16;
        let cols = cols as u16;
        let shift = |vec: &mut Vec<(u16, u32)>| {
            let mut out = Vec::with_capacity(vec.len());
            for &(c, v) in vec.iter() {
                if c >= at {
                    if c.saturating_add(n) < cols {
                        out.push((c + n, v));
                    }
                } else {
                    out.push((c, v));
                }
            }
            out.sort_unstable_by_key(|(c, _)| *c);
            *vec = out;
        };
        shift(&mut e.ul_colors);
        shift(&mut e.links);
        let mut new_g = Vec::with_capacity(e.graphemes.len());
        for (c, v) in e.graphemes.drain(..) {
            if c >= at {
                if c + n < cols {
                    new_g.push((c + n, v));
                }
            } else {
                new_g.push((c, v));
            }
        }
        e.graphemes = new_g;
        e.graphemes.sort_unstable_by_key(|(c, _)| *c);
        self.cleanup_extras();
    }

    /// Insert `n` blank cells at column `at` (IRM / ICH), shifting right.
    pub fn insert_blank(&mut self, at: usize, n: usize, bg: u32) {
        let cols = self.cells.len();
        if at >= cols || n == 0 {
            return;
        }
        let n = n.min(cols - at);
        self.shift_extras_right(at, n, cols);
        for i in (at + n..cols).rev() {
            self.cells[i] = self.cells[i - n];
        }
        for c in &mut self.cells[at..at + n] {
            *c = Cell::blank_with_bg(bg);
        }
        self.sanitize_wide();
    }

    /// Delete `n` cells at `at` (DCH), shifting left and padding with blanks.
    pub fn delete_cells(&mut self, at: usize, n: usize, bg: u32) {
        let cols = self.cells.len();
        if at >= cols || n == 0 {
            return;
        }
        let n = n.min(cols - at);
        for i in at..cols - n {
            self.cells[i] = self.cells[i + n];
        }
        for c in &mut self.cells[cols - n..cols] {
            *c = Cell::blank_with_bg(bg);
        }
        if let Some(e) = self.extras.as_deref_mut() {
            let uat = at as u16;
            let un = n as u16;
            let ucols = cols as u16;
            let mut out = Vec::with_capacity(e.ul_colors.len());
            for &(c, v) in &e.ul_colors {
                if c < uat {
                    out.push((c, v));
                } else if c >= uat + un && c - un < ucols {
                    out.push((c - un, v));
                }
            }
            e.ul_colors = out;
            let mut out = Vec::with_capacity(e.links.len());
            for &(c, v) in &e.links {
                if c < uat {
                    out.push((c, v));
                } else if c >= uat + un && c - un < ucols {
                    out.push((c - un, v));
                }
            }
            e.links = out;
            let mut out = Vec::with_capacity(e.graphemes.len());
            for (c, v) in e.graphemes.drain(..) {
                if c < uat {
                    out.push((c, v));
                } else if c >= uat + un && c - un < ucols {
                    out.push((c - un, v));
                }
            }
            e.graphemes = out;
        }
        self.cleanup_extras();
        self.sanitize_wide();
    }

    /// Erase cells in `[start, end)` using the given background (BCE).
    /// Wide characters cut by the boundary are erased completely.
    pub fn erase(&mut self, mut start: usize, mut end: usize, bg: u32) {
        let cols = self.cells.len();
        start = start.min(cols);
        end = end.min(cols);
        if start >= end {
            return;
        }
        if start > 0 && cell_width(&self.cells[start]) == 0 {
            start -= 1;
        }
        if end < cols && cell_width(&self.cells[end - 1]) == 2 {
            end += 1;
        }
        for col in start..end {
            self.cells[col] = Cell::blank_with_bg(bg);
            self.clear_extras_at(col);
        }
        self.cleanup_extras();
    }

    pub fn resize_width(&mut self, new_cols: usize) {
        let old = self.cells.len();
        if new_cols < old {
            self.cells.truncate(new_cols);
            if let Some(e) = self.extras.as_deref_mut() {
                let n = new_cols as u16;
                e.graphemes.retain(|(c, _)| *c < n);
                e.ul_colors.retain(|(c, _)| *c < n);
                e.links.retain(|(c, _)| *c < n);
            }
            self.sanitize_wide();
        } else if new_cols > old {
            self.cells.resize(new_cols, Cell::blank());
            // A wide lead at the old right edge lost its spacer if it was clipped earlier.
            self.sanitize_wide();
        }
        self.cleanup_extras();
    }
}

// Fix sorted removal for graphemes (Box<str> is not u32). We implement this as a
// separate impl block to keep the generic helpers simple.
impl Row {
    pub fn append_grapheme(&mut self, col: usize, ch: char) -> &mut Self {
        let c = col as u16;
        if let Some(e) = self.extras.as_deref_mut() {
            if let Ok(i) = e.graphemes.binary_search_by_key(&c, |(k, _)| *k) {
                let mut s = e.graphemes[i].1.to_string();
                s.push(ch);
                e.graphemes[i].1 = s.into_boxed_str();
                return self;
            }
        }
        let base = self.cells.get(col).map(|c| c.ch).unwrap_or(' ');
        let mut s = String::with_capacity(8);
        s.push(base);
        s.push(ch);
        self.set_grapheme(col, s.into_boxed_str());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_is_compact() {
        assert_eq!(std::mem::size_of::<Cell>(), 16);
    }

    #[test]
    fn insert_and_delete_keep_extras_aligned() {
        let mut row = Row::blank(6);
        for (i, ch) in "abcdef".chars().enumerate() {
            row.cells[i].ch = ch;
        }
        row.set_link(2, 7);
        row.set_grapheme(3, "c\u{301}".into());
        row.insert_blank(1, 2, COLOR_DEFAULT_BG);
        assert_eq!(row.cells[0].ch, 'a');
        assert_eq!(row.cells[1].ch, ' ');
        assert_eq!(row.cells[3].ch, 'b');
        assert_eq!(row.link(4), Some(7));
        assert_eq!(row.grapheme(5), Some("c\u{301}"));
        row.delete_cells(1, 2, COLOR_DEFAULT_BG);
        assert_eq!(row.cells[2].ch, 'c');
        assert_eq!(row.link(2), Some(7));
        assert_eq!(row.grapheme(3), Some("c\u{301}"));
        assert_eq!(row.cells[3].ch, 'd');
    }

    #[test]
    fn erase_expands_over_wide_chars() {
        let mut row = Row::blank(6);
        row.cells[1] = Cell {
            ch: '中',
            fg: COLOR_DEFAULT_FG,
            bg: COLOR_DEFAULT_BG,
            meta: WIDTH_WIDE,
        };
        row.cells[2] = Cell::spacer();
        row.erase(2, 3, 0x112233);
        assert_eq!(cell_width(&row.cells[1]), 1);
        assert_eq!(cell_width(&row.cells[2]), 1);
        assert_eq!(row.cells[1].ch, ' ');
    }
}
