//! Terminal snapshot serialization used when moving a live tab between rsko
//! windows. The PTY file descriptor is transferred separately; this preserves
//! the visible grid, scrollback, modes and colors.

use anyhow::{bail, Result};

use super::cell::{Cell, Row, RowExtras};
use super::*;

const MAGIC: &[u8] = b"RTAB2";

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self {
            out: Vec::with_capacity(4096),
        }
    }
    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    fn u16(&mut self, v: u16) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }
    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            Some(v) => {
                self.u8(1);
                self.u32(v);
            }
            None => self.u8(0),
        }
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.out.extend_from_slice(s.as_bytes());
    }
    fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
            None => self.u8(0),
        }
    }
    fn u32_slice(&mut self, v: &[u32]) {
        self.u32(v.len() as u32);
        for &x in v {
            self.u32(x);
        }
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.out.extend_from_slice(v);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.data.len().saturating_sub(self.pos) {
            bail!("truncated terminal snapshot");
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            x => bail!("invalid snapshot bool {x}"),
        }
    }
    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
    fn opt_u32(&mut self) -> Result<Option<u32>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u32()?)),
            x => bail!("invalid snapshot option {x}"),
        }
    }
    fn str(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        if len > 8 * 1024 * 1024 {
            bail!("snapshot string too large");
        }
        let bytes = self.take(len)?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
    fn opt_str(&mut self) -> Result<Option<String>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.str()?)),
            x => bail!("invalid snapshot option {x}"),
        }
    }
    fn u32_vec(&mut self) -> Result<Vec<u32>> {
        let len = self.u32()? as usize;
        if len > 1_000_000 {
            bail!("snapshot array too large");
        }
        let mut v = Vec::with_capacity(len);
        for _ in 0..len {
            v.push(self.u32()?);
        }
        Ok(v)
    }
    fn bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.u32()? as usize;
        if len > 16 * 1024 * 1024 {
            bail!("snapshot blob too large");
        }
        Ok(self.take(len)?.to_vec())
    }
}

fn write_theme(w: &mut Writer, t: &Theme) {
    for v in [
        t.background,
        t.foreground,
        t.cursor,
        t.cursor_text,
        t.selection_bg,
        t.selection_fg,
        t.match_bg,
        t.match_fg,
        t.current_match_bg,
        t.current_match_fg,
        t.overlay_surface,
        t.overlay_border,
        t.muted,
        t.accent,
    ] {
        w.u32(v);
    }
    w.u32_slice(&t.palette);
}

fn read_theme(r: &mut Reader) -> Result<Theme> {
    let mut vals = [0u32; 14];
    for v in &mut vals {
        *v = r.u32()?;
    }
    let pal = r.u32_vec()?;
    if pal.len() != 256 {
        bail!("invalid snapshot palette length");
    }
    let mut palette = [0u32; 256];
    palette.copy_from_slice(&pal);
    Ok(Theme {
        background: vals[0],
        foreground: vals[1],
        cursor: vals[2],
        cursor_text: vals[3],
        selection_bg: vals[4],
        selection_fg: vals[5],
        match_bg: vals[6],
        match_fg: vals[7],
        current_match_bg: vals[8],
        current_match_fg: vals[9],
        overlay_surface: vals[10],
        overlay_border: vals[11],
        muted: vals[12],
        accent: vals[13],
        palette,
    })
}

fn write_pen(w: &mut Writer, p: &Pen) {
    w.u32(p.fg);
    w.u32(p.bg);
    w.u32(p.attrs);
    w.opt_u32(p.ul_color);
    w.opt_u32(p.link);
}

fn read_pen(r: &mut Reader) -> Result<Pen> {
    Ok(Pen {
        fg: r.u32()?,
        bg: r.u32()?,
        attrs: r.u32()?,
        ul_color: r.opt_u32()?,
        link: r.opt_u32()?,
    })
}

fn charset_id(c: Charset) -> u8 {
    match c {
        Charset::Ascii => 0,
        Charset::DecSpecial => 1,
    }
}

fn read_charset(v: u8) -> Result<Charset> {
    match v {
        0 => Ok(Charset::Ascii),
        1 => Ok(Charset::DecSpecial),
        _ => bail!("invalid snapshot charset"),
    }
}

fn write_saved_cursor(w: &mut Writer, c: &SavedCursor) {
    w.u32(c.row as u32);
    w.u32(c.col as u32);
    w.bool(c.pending_wrap);
    write_pen(w, &c.pen);
    w.bool(c.origin_mode);
    w.bool(c.autowrap);
    w.u8(charset_id(c.charsets[0]));
    w.u8(charset_id(c.charsets[1]));
    w.u32(c.gl as u32);
}

fn read_saved_cursor(r: &mut Reader) -> Result<SavedCursor> {
    Ok(SavedCursor {
        row: r.u32()? as usize,
        col: r.u32()? as usize,
        pending_wrap: r.bool()?,
        pen: read_pen(r)?,
        origin_mode: r.bool()?,
        autowrap: r.bool()?,
        charsets: [read_charset(r.u8()?)?, read_charset(r.u8()?)?],
        gl: r.u32()? as usize,
    })
}

fn write_row(w: &mut Writer, row: &Row) {
    w.bool(row.wrapped);
    w.u32(row.cells.len() as u32);
    for c in &row.cells {
        w.u32(c.ch as u32);
        w.u32(c.fg);
        w.u32(c.bg);
        w.u32(c.meta);
    }
    match &row.extras {
        Some(e) => {
            w.u8(1);
            w.u32(e.graphemes.len() as u32);
            for (col, text) in &e.graphemes {
                w.u16(*col);
                w.str(text);
            }
            w.u32(e.ul_colors.len() as u32);
            for (col, rgb) in &e.ul_colors {
                w.u16(*col);
                w.u32(*rgb);
            }
            w.u32(e.links.len() as u32);
            for (col, id) in &e.links {
                w.u16(*col);
                w.u32(*id);
            }
        }
        None => w.u8(0),
    }
}

fn read_row(r: &mut Reader) -> Result<Row> {
    let wrapped = r.bool()?;
    let len = r.u32()? as usize;
    if len > 100_000 {
        bail!("snapshot row too large");
    }
    let mut cells = Vec::with_capacity(len);
    for _ in 0..len {
        let ch_u = r.u32()?;
        let ch = char::from_u32(ch_u).unwrap_or(' ');
        let fg = r.u32()?;
        let bg = r.u32()?;
        let meta = r.u32()?;
        cells.push(Cell { ch, fg, bg, meta });
    }
    let extras = match r.u8()? {
        0 => None,
        1 => {
            let mut ex = RowExtras::default();
            let ng = r.u32()? as usize;
            if ng > 1_000_000 {
                bail!("snapshot grapheme list too large");
            }
            for _ in 0..ng {
                let col = r.u16()?;
                let text = r.str()?;
                ex.graphemes.push((col, text.into_boxed_str()));
            }
            let nu = r.u32()? as usize;
            if nu > 1_000_000 {
                bail!("snapshot underline color list too large");
            }
            for _ in 0..nu {
                let col = r.u16()?;
                let rgb = r.u32()?;
                ex.ul_colors.push((col, rgb));
            }
            let nl = r.u32()? as usize;
            if nl > 1_000_000 {
                bail!("snapshot link list too large");
            }
            for _ in 0..nl {
                let col = r.u16()?;
                let id = r.u32()?;
                ex.links.push((col, id));
            }
            Some(Box::new(ex))
        }
        x => bail!("invalid snapshot extras tag {x}"),
    };
    Ok(Row {
        cells,
        wrapped,
        extras,
    })
}

fn write_rows(w: &mut Writer, rows: &[Row]) {
    w.u32(rows.len() as u32);
    for row in rows {
        write_row(w, row);
    }
}

fn read_rows(r: &mut Reader) -> Result<Vec<Row>> {
    let n = r.u32()? as usize;
    if n > 2_000_000 {
        bail!("snapshot row count too large");
    }
    let mut rows = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        rows.push(read_row(r)?);
    }
    Ok(rows)
}

fn write_modes(w: &mut Writer, m: &Modes) {
    w.bool(m.autowrap);
    w.bool(m.origin);
    w.bool(m.insert);
    w.bool(m.newline);
    w.bool(m.app_cursor_keys);
    w.bool(m.app_keypad);
    w.bool(m.reverse_video);
    w.bool(m.focus_reporting);
    w.bool(m.bracketed_paste);
    w.bool(m.synchronized_output);
    w.u8(match m.mouse_mode {
        MouseMode::Off => 0,
        MouseMode::X10 => 1,
        MouseMode::Button => 2,
        MouseMode::ButtonMotion => 3,
        MouseMode::AnyMotion => 4,
    });
    w.u8(match m.mouse_encoding {
        MouseEncoding::X10 => 0,
        MouseEncoding::Utf8 => 1,
        MouseEncoding::Sgr => 2,
        MouseEncoding::Urxvt => 3,
    });
    w.bytes(&m.kitty_keyboard_stack);
    w.bool(m.modify_other_keys);
}

fn read_modes(r: &mut Reader) -> Result<Modes> {
    let autowrap = r.bool()?;
    let origin = r.bool()?;
    let insert = r.bool()?;
    let newline = r.bool()?;
    let app_cursor_keys = r.bool()?;
    let app_keypad = r.bool()?;
    let reverse_video = r.bool()?;
    let focus_reporting = r.bool()?;
    let bracketed_paste = r.bool()?;
    let synchronized_output = r.bool()?;
    let mouse_mode = match r.u8()? {
        0 => MouseMode::Off,
        1 => MouseMode::X10,
        2 => MouseMode::Button,
        3 => MouseMode::ButtonMotion,
        4 => MouseMode::AnyMotion,
        _ => bail!("invalid snapshot mouse mode"),
    };
    let mouse_encoding = match r.u8()? {
        0 => MouseEncoding::X10,
        1 => MouseEncoding::Utf8,
        2 => MouseEncoding::Sgr,
        3 => MouseEncoding::Urxvt,
        _ => bail!("invalid snapshot mouse encoding"),
    };
    let stack = r.bytes()?;
    let modify_other_keys = r.bool()?;
    Ok(Modes {
        autowrap,
        origin,
        insert,
        newline,
        app_cursor_keys,
        app_keypad,
        reverse_video,
        focus_reporting,
        bracketed_paste,
        synchronized_output,
        mouse_mode,
        mouse_encoding,
        kitty_keyboard_stack: stack,
        modify_other_keys,
    })
}

fn cursor_shape_id(s: CursorShape) -> u8 {
    match s {
        CursorShape::Block => 0,
        CursorShape::Underline => 1,
        CursorShape::Bar => 2,
    }
}

fn read_cursor_shape(v: u8) -> Result<CursorShape> {
    match v {
        0 => Ok(CursorShape::Block),
        1 => Ok(CursorShape::Underline),
        2 => Ok(CursorShape::Bar),
        _ => bail!("invalid snapshot cursor shape"),
    }
}

impl Terminal {
    /// Serialize the terminal screen/scrollback/modes for transferring a live
    /// tab to another rsko window (the PTY fd is sent alongside).
    pub fn encode_state(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.out.extend_from_slice(MAGIC);
        w.u32(self.cols as u32);
        w.u32(self.rows as u32);
        write_theme(&mut w, &self.base_theme);
        write_theme(&mut w, &self.theme);
        w.u8(cursor_shape_id(self.default_cursor_shape));
        w.bool(self.default_cursor_blink);
        w.u8(cursor_shape_id(self.cursor_shape));
        w.bool(self.cursor_blink);
        w.bool(self.cursor_visible);
        w.u32(self.cursor_row as u32);
        w.u32(self.cursor_col as u32);
        w.bool(self.pending_wrap);
        w.u32(self.scroll_top as u32);
        w.u32(self.scroll_bottom as u32);
        w.u32(self.display_offset as u32);
        w.u32(self.buffer_epoch as u32);
        w.u64(self.buffer_epoch);
        w.bool(self.join_next);
        match self.last_char {
            Some(c) => {
                w.u8(1);
                w.u32(c as u32);
            }
            None => w.u8(0),
        }
        w.bool(self.alt_active);
        write_pen(&mut w, &self.pen);
        match &self.saved_cursor {
            Some(c) => {
                w.u8(1);
                write_saved_cursor(&mut w, c);
            }
            None => w.u8(0),
        }
        match &self.alt_saved {
            Some(c) => {
                w.u8(1);
                write_saved_cursor(&mut w, c);
            }
            None => w.u8(0),
        }
        write_modes(&mut w, &self.modes);
        w.u32(self.tabs.len() as u32);
        for &t in &self.tabs {
            w.bool(t);
        }
        w.str(&self.title);
        w.opt_str(self.cwd.as_deref());
        w.u32(self.links.len() as u32);
        for l in &self.links {
            w.str(&l.uri);
        }
        w.u32(self.prompt_marks.len() as u32);
        for &m in &self.prompt_marks {
            w.u32(m as u32);
        }
        w.u32(self.command_blocks.len() as u32);
        for b in &self.command_blocks {
            w.u32(b.prompt_line as u32);
            w.opt_u32(b.command_line.map(|v| v as u32));
            w.opt_u32(b.output_line.map(|v| v as u32));
            w.opt_u32(b.end_line.map(|v| v as u32));
        }
        w.bytes(&self.main_kitty_saved);
        w.bytes(&self.alt_kitty_saved);
        w.u32(self.key_serial);
        w.u32(self.pixel_width as u32);
        w.u32(self.pixel_height as u32);
        w.u8(charset_id(self.charsets[0]));
        w.u8(charset_id(self.charsets[1]));
        w.u32(self.gl as u32);
        write_rows(&mut w, &self.history);
        write_rows(&mut w, &self.main_screen);
        write_rows(&mut w, &self.alt_screen);
        w.out
    }

    pub fn decode_state(data: &[u8]) -> Result<Terminal> {
        let mut r = Reader::new(data);
        if r.take(MAGIC.len())? != MAGIC {
            bail!("bad terminal snapshot magic");
        }
        let cols = r.u32()? as usize;
        let rows = r.u32()? as usize;
        if cols == 0 || cols > 10_000 || rows == 0 || rows > 10_000 {
            bail!("invalid snapshot dimensions");
        }
        let base_theme = read_theme(&mut r)?;
        let theme = read_theme(&mut r)?;
        let default_shape = read_cursor_shape(r.u8()?)?;
        let default_blink = r.bool()?;
        let cursor_shape = read_cursor_shape(r.u8()?)?;
        let cursor_blink = r.bool()?;
        let cursor_visible = r.bool()?;
        let mut term = Terminal::new(cols, rows, base_theme, default_shape, default_blink);
        term.theme = theme;
        term.cursor_shape = cursor_shape;
        term.cursor_blink = cursor_blink;
        term.cursor_visible = cursor_visible;
        term.cursor_row = (r.u32()? as usize).min(rows - 1);
        term.cursor_col = (r.u32()? as usize).min(cols - 1);
        term.pending_wrap = r.bool()?;
        term.scroll_top = (r.u32()? as usize).min(rows - 1);
        term.scroll_bottom = (r.u32()? as usize).min(rows - 1);
        term.display_offset = r.u32()? as usize;
        let _buffer_epoch32 = r.u32()?;
        term.buffer_epoch = r.u64()?;
        term.join_next = r.bool()?;
        term.last_char = match r.u8()? {
            0 => None,
            1 => Some(char::from_u32(r.u32()?).unwrap_or(' ')),
            x => bail!("invalid snapshot option {x}"),
        };
        term.alt_active = r.bool()?;
        term.pen = read_pen(&mut r)?;
        term.saved_cursor = match r.u8()? {
            0 => None,
            1 => Some(read_saved_cursor(&mut r)?),
            x => bail!("invalid snapshot option {x}"),
        };
        term.alt_saved = match r.u8()? {
            0 => None,
            1 => Some(read_saved_cursor(&mut r)?),
            x => bail!("invalid snapshot option {x}"),
        };
        term.modes = read_modes(&mut r)?;
        let ntabs = r.u32()? as usize;
        if ntabs > 100_000 {
            bail!("snapshot tab list too large");
        }
        term.tabs.clear();
        for _ in 0..ntabs {
            term.tabs.push(r.bool()?);
        }
        term.title = r.str()?;
        term.cwd = r.opt_str()?;
        let nlinks = r.u32()? as usize;
        if nlinks > 1_000_000 {
            bail!("snapshot hyperlink list too large");
        }
        term.links.clear();
        for _ in 0..nlinks {
            term.links.push(Hyperlink { uri: r.str()? });
        }
        term.link_index.clear();
        let nprompts = r.u32()? as usize;
        if nprompts > 1_000_000 {
            bail!("snapshot prompt list too large");
        }
        term.prompt_marks.clear();
        for _ in 0..nprompts {
            term.prompt_marks.push(r.u32()? as usize);
        }
        let nblocks = r.u32()? as usize;
        if nblocks > 1_000_000 {
            bail!("snapshot command block list too large");
        }
        term.command_blocks.clear();
        for _ in 0..nblocks {
            term.command_blocks.push(CommandBlock {
                prompt_line: r.u32()? as usize,
                command_line: r.opt_u32()?.map(|v| v as usize),
                output_line: r.opt_u32()?.map(|v| v as usize),
                end_line: r.opt_u32()?.map(|v| v as usize),
            });
        }
        term.main_kitty_saved = r.bytes()?;
        term.alt_kitty_saved = r.bytes()?;
        term.key_serial = r.u32()?;
        term.pixel_width = r.u32()? as usize;
        term.pixel_height = r.u32()? as usize;
        term.charsets = [read_charset(r.u8()?)?, read_charset(r.u8()?)?];
        term.gl = r.u32()? as usize;
        term.history = read_rows(&mut r)?;
        term.main_screen = read_rows(&mut r)?;
        term.alt_screen = read_rows(&mut r)?;
        if term.main_screen.is_empty() {
            term.main_screen = (0..rows).map(|_| Row::blank(cols)).collect();
        }
        Ok(term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::parser::feed;
    use crate::theme::Theme;

    #[test]
    fn terminal_state_roundtrip() {
        let mut t = Terminal::new(12, 3, Theme::one_half_dark(), CursorShape::Bar, true);
        let mut p = vte::Parser::new();
        feed(
            &mut p,
            &mut t,
            b"line1\r\nline2\r\nline3\r\n\x1b[1;38;2;10;20;30mRGB\x1b[0m\r\n\x1b]2;Transferred title\x1b\\\x1b[?25l\x1b[4:3mX",
        );
        let data = t.encode_state();
        let t2 = Terminal::decode_state(&data).expect("decode snapshot");
        assert_eq!(t2.cols, t.cols);
        assert_eq!(t2.rows, t.rows);
        assert_eq!(t2.history.len(), t.history.len());
        assert_eq!(t2.cursor_row, t.cursor_row);
        assert_eq!(t2.cursor_col, t.cursor_col);
        assert_eq!(t2.title, "Transferred title");
        assert!(!t2.cursor_visible);
        assert!(t2.base_theme.palette == t.base_theme.palette);
        for (a, b) in t2.main_screen.iter().zip(t.main_screen.iter()) {
            assert_eq!(a.cells, b.cells);
            assert_eq!(a.wrapped, b.wrapped);
        }
        for (a, b) in t2.history.iter().zip(t.history.iter()) {
            assert_eq!(a.cells, b.cells);
        }
        assert_eq!(t2.pen.attrs, t.pen.attrs);
        assert_eq!(t2.modes.autowrap, t.modes.autowrap);
    }
}
