use super::cell::*;
use super::parser::feed;
use super::*;
use crate::theme::{pack_indexed, pack_rgb, Theme};

fn new_term(cols: usize, rows: usize) -> (Terminal, vte::Parser) {
    (
        Terminal::new(
            cols,
            rows,
            Theme::one_half_dark(),
            CursorShape::Block,
            false,
        ),
        vte::Parser::new(),
    )
}

fn feed_str(t: &mut Terminal, p: &mut vte::Parser, s: &str) {
    feed(p, t, s.as_bytes());
}

fn compile_pending_shaders(t: &mut Terminal) {
    for req in t.take_pending_shader_compiles() {
        let result = super::shaders::compile_glsl_with_mode(&req.source, &req.mode);
        let _ = t.shaders.finish_compile(req.uid, result);
    }
}

fn row_text(t: &Terminal, abs: usize) -> String {
    let Some(row) = t.row_abs(abs) else {
        return String::new();
    };
    let mut s = String::new();
    let mut c = 0;
    while c < row.cells.len() {
        let w = cell_width(&row.cells[c]);
        if w == 0 {
            c += 1;
            continue;
        }
        s.push_str(&row.cell_text(c));
        c += 1;
    }
    s.trim_end().to_string()
}

#[test]
fn plain_text_wrap_and_pending_wrap() {
    let (mut t, mut p) = new_term(5, 3);
    feed_str(&mut t, &mut p, "abcde");
    assert_eq!(t.cursor_col, 4);
    assert!(t.pending_wrap);
    assert_eq!(row_text(&t, 0), "abcde");
    feed_str(&mut t, &mut p, "f");
    assert_eq!(t.history.len(), 0);
    assert!(t.main_screen[0].wrapped);
    assert_eq!(row_text(&t, 0), "abcde");
    assert_eq!(row_text(&t, 1), "f");
    assert_eq!(t.cursor_row, 1);
    assert_eq!(t.cursor_col, 1);
    // Wrapping at the bottom of the screen pushes the oldest row into history.
    feed_str(&mut t, &mut p, "g\r\nh\r\ni\r\nj\r\nk");
    assert!(t.history.len() >= 2);
    assert!(t.history[0].wrapped);
}

#[test]
fn scrollback_is_unlimited() {
    let (mut t, mut p) = new_term(20, 5);
    let mut input = String::new();
    for i in 0..5000 {
        if i > 0 {
            input.push_str("\r\n");
        }
        input.push_str(&format!("line {i}"));
    }
    feed_str(&mut t, &mut p, &input);
    assert_eq!(t.history.len(), 4995);
    // Oldest and newest lines are both intact.
    assert_eq!(row_text(&t, 0), "line 0");
    assert_eq!(row_text(&t, 4999), "line 4999");
    // Scrollback is addressable up to its full length.
    t.set_display_offset(4995);
    assert_eq!(t.display_offset, 4995);
    t.set_display_offset(usize::MAX);
    assert_eq!(t.display_offset, 4995);
}

#[test]
fn sgr_colors_and_underlines() {
    let (mut t, mut p) = new_term(40, 4);
    feed_str(
        &mut t,
        &mut p,
        "\x1b[1;3;4:3;38;2;10;20;30;48;5;200;58:2::1:2:3mA\x1b[0;4:4;38:5:9mB\x1b[mC",
    );
    let r = &t.main_screen[0];
    let a = r.cells[0];
    assert_eq!(a.ch, 'A');
    assert_eq!(a.fg, pack_rgb(0x0a141e));
    assert_eq!(a.bg, pack_indexed(200));
    assert_eq!(a.meta & A_BOLD, A_BOLD);
    assert_eq!(a.meta & A_ITALIC, A_ITALIC);
    assert_eq!(underline_style(a.meta), UNDERLINE_CURLY);
    assert_eq!(r.ul_color(0), Some(0x010203));
    let b = r.cells[1];
    assert_eq!(b.ch, 'B');
    assert_eq!(b.fg, pack_indexed(9));
    assert_eq!(underline_style(b.meta), UNDERLINE_DOTTED);
    assert_eq!(b.meta & A_BOLD, 0);
    let c = r.cells[2];
    assert_eq!(c.ch, 'C');
    assert_eq!(c.fg, crate::theme::COLOR_DEFAULT_FG);
    assert_eq!(underline_style(c.meta), 0);
}

#[test]
fn sgr_blink_slow_fast_and_superscript_subscript() {
    let (mut t, mut p) = new_term(20, 2);
    feed_str(&mut t, &mut p, "\x1b[5;73mA\x1b[6;74mB\x1b[5mC\x1b[75;25mD");
    let r = &t.main_screen[0];
    let a = r.cells[0];
    assert_eq!(a.ch, 'A');
    assert_ne!(a.meta & A_BLINK, 0);
    assert_eq!(a.meta & A_BLINK_FAST, 0);
    assert_ne!(a.meta & A_SUPERSCRIPT, 0);
    assert_eq!(a.meta & A_SUBSCRIPT, 0);
    let b = r.cells[1];
    assert_ne!(b.meta & A_BLINK, 0);
    assert_ne!(b.meta & A_BLINK_FAST, 0);
    assert_eq!(b.meta & A_SUPERSCRIPT, 0);
    assert_ne!(b.meta & A_SUBSCRIPT, 0);
    let c = r.cells[2];
    assert_ne!(c.meta & A_BLINK, 0);
    assert_eq!(c.meta & A_BLINK_FAST, 0);
    assert_eq!(c.meta & A_SUPERSCRIPT, 0);
    assert_ne!(c.meta & A_SUBSCRIPT, 0);
    let d = r.cells[3];
    assert_eq!(
        d.meta & (A_BLINK | A_BLINK_FAST | A_SUPERSCRIPT | A_SUBSCRIPT),
        0
    );
    assert_eq!(t.has_blinking_cells(), (true, true));
}

#[test]
fn synchronized_output_mode_2026_and_blink_scan() {
    let (mut t, mut p) = new_term(10, 2);
    feed_str(&mut t, &mut p, "\x1b[5mX");
    assert_eq!(t.has_blinking_cells(), (true, false));
    assert_eq!(t.private_mode_status(2026), 2);
    feed_str(&mut t, &mut p, "\x1b[?2026h");
    assert!(t.modes.synchronized_output);
    assert_eq!(t.private_mode_status(2026), 1);
    feed_str(&mut t, &mut p, "\x1b[?2026l");
    assert!(!t.modes.synchronized_output);
    assert_eq!(t.private_mode_status(2026), 2);
}

#[test]
fn erase_and_insert_delete() {
    let (mut t, mut p) = new_term(8, 3);
    feed_str(&mut t, &mut p, "abcdefgh\x1b[1;3H\x1b[2P");
    assert_eq!(row_text(&t, 0), "abefgh");
    feed_str(&mut t, &mut p, "\x1b[1;2H\x1b[3@");
    assert_eq!(row_text(&t, 0), "a   befg");
    feed_str(&mut t, &mut p, "\x1b[2J\x1b[1;1H\x1b[1;41m\x1b[K");
    assert_eq!(t.main_screen[0].cells[0].bg, pack_indexed(1));
    assert!(t.main_screen[0]
        .cells
        .iter()
        .all(|c| c.bg == pack_indexed(1)));
    // Erase display 3 clears history and scrollback offset.
    feed_str(&mut t, &mut p, "\r\nx\r\ny\r\nz");
    let h = t.history.len();
    assert!(h > 0);
    t.set_display_offset(1);
    feed_str(&mut t, &mut p, "\x1b[3J");
    assert_eq!(t.history.len(), 0);
    assert_eq!(t.display_offset, 0);
}

#[test]
fn scroll_region_keeps_lines_local() {
    let (mut t, mut p) = new_term(10, 5);
    feed_str(&mut t, &mut p, "a\r\nb\r\nc\r\nd\r\ne");
    // Region rows 2..=4 (1-based), scroll up one line.
    feed_str(&mut t, &mut p, "\x1b[2;4r\x1b[4;1H\n");
    assert_eq!(row_text(&t, 0), "a");
    assert_eq!(row_text(&t, 1), "c");
    assert_eq!(row_text(&t, 2), "d");
    assert_eq!(row_text(&t, 3), "");
    assert_eq!(row_text(&t, 4), "e");
    assert_eq!(t.history.len(), 0);
}

#[test]
fn alt_screen_roundtrip() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(&mut t, &mut p, "main1\r\nmain2\r\n$ ");
    t.set_display_offset(1);
    feed_str(&mut t, &mut p, "\x1b[?1049h");
    assert!(t.alt_active);
    assert_eq!(t.display_offset, 0);
    feed_str(&mut t, &mut p, "ALT TEXT");
    assert_eq!(row_text(&t, t.screen_start()), "ALT TEXT");
    assert_eq!(t.history.len(), 0);
    // Scroll in the alt screen must not grow main history.
    feed_str(&mut t, &mut p, "\r\n1\r\n2\r\n3\r\n4");
    assert_eq!(t.history.len(), 0);
    feed_str(&mut t, &mut p, "\x1b[?1049l");
    assert!(!t.alt_active);
    assert_eq!(t.cursor_row, 2);
    assert_eq!(t.cursor_col, 2);
    assert_eq!(row_text(&t, 0), "main1");
    assert_eq!(row_text(&t, 1), "main2");
    assert_eq!(row_text(&t, 2), "$");
}

#[test]
fn wide_combining_and_emoji() {
    let (mut t, mut p) = new_term(10, 3);
    feed_str(
        &mut t,
        &mut p,
        "a中e\u{301}👨\u{200d}👩\u{200d}👧\u{200d}👦b",
    );
    let r = &t.main_screen[0];
    assert_eq!(r.cells[0].ch, 'a');
    assert_eq!(cell_width(&r.cells[1]), 2);
    assert_eq!(cell_width(&r.cells[2]), 0);
    assert_eq!(r.cells[3].ch, 'e');
    assert_eq!(r.grapheme(3), Some("e\u{301}"));
    // Family emoji is one wide cell cluster: cursor advances 2 cells.
    assert_eq!(r.cells[4].ch, '👨');
    assert_eq!(r.grapheme(4), Some("👨\u{200d}👩\u{200d}👧\u{200d}👦"));
    assert_eq!(cell_width(&r.cells[5]), 0);
    assert_eq!(r.cells[6].ch, 'b');
}

#[test]
fn reflow_rewraps_soft_lines_and_keeps_hard_breaks() {
    let (mut t, mut p) = new_term(10, 4);
    feed_str(&mut t, &mut p, "abcdefghijklmnop\r\nshort\r\nxy");
    // 16 chars soft-wrapped over 2 rows at width 10.
    let (mut t, mut p) = (t, p);
    t.resize(6, 6);
    // Logical line 1 becomes 3 rows of 6 columns, then 2 and 1 hard lines.
    let mut all = Vec::new();
    for i in 0..t.line_count() {
        all.push(row_text(&t, i));
    }
    assert_eq!(&all[..3], &["abcdef", "ghijkl", "mnop"]);
    assert!(t.history.len() + t.main_screen.len() >= 6);
    // Cursor followed the text; it should still be on the final "xy" line.
    let cursor_abs = t.history.len() + t.cursor_row;
    assert_eq!(row_text(&t, cursor_abs).trim_end(), "xy");
    // Widen again: the soft-wrapped line joins back into two rows.
    t.resize(10, 4);
    let texts: Vec<String> = (0..t.line_count()).map(|i| row_text(&t, i)).collect();
    assert!(texts.iter().any(|s| s == "abcdefghij"));
    assert!(texts.iter().any(|s| s == "klmnop"));
    let _ = &mut p;
}

#[test]
fn resize_rows_shrinking_pushes_top_to_history() {
    let (mut t, mut p) = new_term(10, 5);
    feed_str(&mut t, &mut p, "1\r\n2\r\n3\r\n4\r\n5");
    t.resize(10, 3);
    assert_eq!(t.history.len(), 2);
    assert_eq!(row_text(&t, 0), "1");
    assert_eq!(row_text(&t, 1), "2");
    assert_eq!(row_text(&t, 2), "3");
    assert_eq!(row_text(&t, 4), "5");
    t.resize(10, 6);
    assert_eq!(t.main_screen.len(), 6);
    assert_eq!(row_text(&t, 2), "3");
    assert_eq!(row_text(&t, 4), "5");
    assert_eq!(row_text(&t, 5), "");
}

#[test]
fn rows_resize_ignores_trailing_blank_padding_rows() {
    let (mut t, mut p) = new_term(20, 30);
    feed_str(&mut t, &mut p, "line1\r\nline2\r\nprompt");
    assert_eq!(t.history.len(), 0);
    // The cursor is on row 2; rows 3..29 are empty padding. Shrinking rows
    // must discard that padding rather than scrolling real content into
    // history on every resize step.
    for rows in [27usize, 24, 18, 10, 6, 3] {
        t.resize(20, rows);
        assert_eq!(t.history.len(), 0, "rows={rows}");
        assert_eq!(t.rows, rows);
        assert_eq!(row_text(&t, 0), "line1");
        assert_eq!(row_text(&t, 1), "line2");
        assert_eq!(row_text(&t, 2), "prompt");
        assert_eq!(t.cursor_row, 2);
    }
}

#[test]
fn reflow_does_not_wrap_trailing_blank_padding_into_history() {
    let (mut t, mut p) = new_term(20, 20);
    feed_str(&mut t, &mut p, "abcdefghijklmnopqrst\r\nabcdefghij");
    // Reflow at narrower widths needs 5 rows for the two logical lines. The
    // eight blank padding rows below the cursor must not consume screen rows
    // and push real lines into scrollback.
    for cols in [8usize, 6, 4, 2] {
        t.resize(cols, 20);
        assert_eq!(t.history.len(), 0, "cols={cols}");
        let cur = row_text(&t, t.history.len() + t.cursor_row);
        assert!(
            cur.is_empty() || cur.ends_with('j'),
            "cols={cols} cur={cur:?}"
        );
    }
}

#[test]
fn osc_title_link_clipboard_and_colors() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(
        &mut t,
        &mut p,
        "\x1b]0;hello 世界\x07\x1b]8;id=42;https://example.com\x1b\\link\x1b]8;;\x1b\\",
    );
    assert_eq!(t.title, "hello 世界");
    assert!(t.title_changed);
    let r = &t.main_screen[0];
    let lid = r.link(0).unwrap();
    assert_eq!(t.hyperlink_uri(lid), Some("https://example.com"));
    assert_eq!(r.link(4), None);

    // OSC 52 clipboard set & query.
    feed_str(&mut t, &mut p, "\x1b]52;c;aGVsbG8=\x07\x1b]52;p;?\x07");
    assert_eq!(
        t.clipboard_sets,
        vec![(ClipboardSelection::Clipboard, "hello".to_string())]
    );
    assert_eq!(t.clipboard_queries, vec![ClipboardSelection::Primary]);

    // OSC 4 / 10 / 11 dynamic colors and queries.
    feed_str(
        &mut t,
        &mut p,
        "\x1b]4;1;#102030\x07\x1b]10;rgb:12/34/56\x07\x1b]11;?\x07\x1b]4;1;?\x07",
    );
    assert_eq!(t.theme.palette[1], 0x102030);
    assert_eq!(t.theme.foreground, 0x123456);
    let replies = String::from_utf8(t.responses.clone()).unwrap();
    assert!(replies.contains("\x1b]11;rgb:2828/2c2c/3434\x1b\\"));
    assert!(replies.contains("\x1b]4;1;rgb:1010/2020/3030\x1b\\"));
}

#[test]
fn osc133_prompt_marks_and_command_blocks() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(
        &mut t,
        &mut p,
        "\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07file\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
    );
    assert_eq!(t.prompt_marks, vec![0, 2]);
    assert_eq!(t.command_blocks.len(), 2);
    assert_eq!(t.command_blocks[0].prompt_line, 0);
    assert_eq!(t.command_blocks[0].command_line, Some(0));
    assert_eq!(t.command_blocks[0].output_line, Some(1));
    assert_eq!(t.command_blocks[0].end_line, Some(2));
    assert_eq!(t.command_blocks[1].prompt_line, 2);
    assert_eq!(t.command_blocks[1].output_line, None);
    // Scrolling into history keeps the absolute marks valid.
    feed_str(&mut t, &mut p, "\r\na\r\nb\r\nc");
    assert_eq!(t.history.len(), 2);
    assert_eq!(t.prompt_marks, vec![0, 2]);
    assert_eq!(t.command_blocks.len(), 2);
}

#[test]
fn kitty_keyboard_query_push_pop() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(&mut t, &mut p, "\x1b[?u");
    assert_eq!(t.responses, b"\x1b[?0u");
    t.responses.clear();
    feed_str(&mut t, &mut p, "\x1b[>1u\x1b[?u");
    assert_eq!(t.kitty_keyboard_flags(), 1);
    assert_eq!(t.responses, b"\x1b[?1u");
    t.responses.clear();
    feed_str(&mut t, &mut p, "\x1b[=3;2u\x1b[?u");
    assert_eq!(t.kitty_keyboard_flags(), 3);
    assert_eq!(t.responses, b"\x1b[?3u");
    feed_str(&mut t, &mut p, "\x1b[<1u\x1b[?u");
    assert_eq!(t.kitty_keyboard_flags(), 0);
}

#[test]
fn device_attributes_and_reports() {
    let (mut t, mut p) = new_term(80, 24);
    feed_str(
        &mut t,
        &mut p,
        "\x1b[c\x1b[>c\x1b[5n\x1b[6n\x1b[?25$p\x1b[?7$p\x1b[18t",
    );
    let s = String::from_utf8(t.responses.clone()).unwrap();
    assert!(s.contains("\x1b[?62;4;22c"));
    assert!(s.contains("\x1b[>0;1;0c"));
    assert!(s.contains("\x1b[0n"));
    assert!(s.contains("\x1b[1;1R"));
    assert!(s.contains("\x1b[?25;1$y"));
    assert!(s.contains("\x1b[?7;1$y"));
    assert!(s.contains("\x1b[8;24;80t"));
}

#[test]
fn decaln_and_ris() {
    let (mut t, mut p) = new_term(4, 2);
    feed_str(&mut t, &mut p, "\x1b#8");
    for r in 0..2 {
        assert_eq!(row_text(&t, r), "EEEE");
    }
    feed_str(&mut t, &mut p, "zzz\x1b[?25l\x1bc");
    assert_eq!(row_text(&t, 0), "");
    assert!(t.cursor_visible);
    assert_eq!(t.cursor_row, 0);
}

#[test]
fn wide_char_wraps_before_last_column() {
    let (mut t, mut p) = new_term(3, 3);
    feed_str(&mut t, &mut p, "ab中");
    // '中' needs two columns; only one is left, so it moves to the next row.
    assert_eq!(row_text(&t, 0), "ab");
    assert!(t.main_screen[0].wrapped);
    assert_eq!(cell_width(&t.main_screen[1].cells[0]), 2);
    assert_eq!(t.cursor_row, 1);
    assert_eq!(t.cursor_col, 2);
}

#[test]
fn xtwinops_22_is_not_a_query() {
    // less sends `CSI 22;0;0t` (save title). Replying to it corrupts the app's
    // input, so only real queries (14/18/21) may produce a response.
    let (mut t, mut p) = new_term(80, 24);
    feed_str(&mut t, &mut p, "\x1b[22;0;0t\x1b[18t\x1b[14t\x1b[21t");
    let s = String::from_utf8_lossy(&t.responses).into_owned();
    assert!(s.starts_with("\x1b[8;24;80t"), "unexpected replies: {s:?}");
    assert!(s.contains("\x1b]l\x1b\\"));
    // Only three replies: size, pixel size (if known), title.
    assert_eq!(s.matches("\x1b[8;24;80t").count(), 1);
    assert!(!s.contains("22;0"));
}

#[test]
fn kitty_keyboard_stacks_are_per_screen() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(&mut t, &mut p, "\x1b[>5u"); // main stack gets 5
    assert_eq!(t.kitty_keyboard_flags(), 5);
    feed_str(&mut t, &mut p, "\x1b[?1049h");
    assert_eq!(t.kitty_keyboard_flags(), 0);
    feed_str(&mut t, &mut p, "\x1b[>1u");
    assert_eq!(t.kitty_keyboard_flags(), 1);
    feed_str(&mut t, &mut p, "\x1b[?1049l");
    assert_eq!(t.kitty_keyboard_flags(), 5);
    feed_str(&mut t, &mut p, "\x1b[<1u");
    assert_eq!(t.kitty_keyboard_flags(), 0);
}

#[test]
fn reflow_preserves_wide_chars_and_history() {
    let (mut t, mut p) = new_term(8, 3);
    feed_str(&mut t, &mut p, "ab中文字cd\r\nline2\r\nline3\r\nline4");
    // At width 8 the first logical line has wrapped. Shrink to 5 columns.
    t.resize(5, 4);
    let all: Vec<String> = (0..t.line_count()).map(|i| row_text(&t, i)).collect();
    // No cell may have lost its lead/spacer pairing after reflow.
    for line in 0..t.line_count() {
        let row = t.row_abs(line).unwrap();
        let mut c = 0;
        while c < row.cells.len() {
            let w = cell_width(&row.cells[c]);
            if w == 2 {
                assert!(c + 1 < row.cells.len());
                assert_eq!(cell_width(&row.cells[c + 1]), 0);
                c += 2;
            } else {
                assert_ne!(w, 0, "orphan spacer at line {line}, col {c}");
                c += 1;
            }
        }
    }
    let joined = all.join("");
    assert!(joined.contains("ab中文字cd"));
    assert!(joined.contains("line2"));
    assert!(joined.contains("line4"));
    // Cursor remains on the final line.
    let cur = row_text(&t, t.history.len() + t.cursor_row);
    assert!(cur.starts_with("line4"), "cursor row text = {cur:?}");
}

#[test]
fn resize_reflow_grow_and_shrink_roundtrip() {
    let (mut t, mut p) = new_term(12, 4);
    feed_str(&mut t, &mut p, "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    let before: String = (0..t.line_count()).map(|i| row_text(&t, i)).collect();
    t.resize(7, 6);
    t.resize(12, 4);
    let after: String = (0..t.line_count()).map(|i| row_text(&t, i)).collect();
    assert_eq!(before, after);
}

#[test]
fn erase_saved_lines_keeps_the_screen() {
    let (mut t, mut p) = new_term(20, 4);
    feed_str(&mut t, &mut p, "a\r\nb\r\nc\r\nd\r\ne");
    assert_eq!(t.history.len(), 1);
    let before: Vec<String> = (t.history.len()..t.line_count())
        .map(|i| row_text(&t, i))
        .collect();
    feed_str(&mut t, &mut p, "\x1b[3J");
    assert_eq!(t.history.len(), 0);
    let after: Vec<String> = (0..t.line_count()).map(|i| row_text(&t, i)).collect();
    assert_eq!(before, after);
}

#[test]
fn hard_reset_bumps_epoch_and_clears_state() {
    let (mut t, mut p) = new_term(10, 3);
    feed_str(&mut t, &mut p, "\x1b[?1049h\x1b[?2004h\x1b[31malt");
    let epoch = t.buffer_epoch;
    feed_str(&mut t, &mut p, "\x1bc");
    assert_ne!(t.buffer_epoch, epoch);
    assert!(!t.alt_active);
    assert!(!t.modes.bracketed_paste);
    assert_eq!(row_text(&t, 0), "");
    // Reset again: epochs must keep changing.
    let epoch2 = t.buffer_epoch;
    feed_str(&mut t, &mut p, "\x1bc");
    assert_ne!(t.buffer_epoch, epoch2);
}

#[test]
fn sixel_dcs_decodes_and_places_image() {
    let (mut t, mut p) = new_term(20, 10);
    t.set_pixel_size(20 * 8, 10 * 16);
    let seq = b"\x1bP0;1;0q\"1;1;2;6#1;2;100;0;0!2~\x1b\\";
    feed(&mut p, &mut t, seq);
    assert_eq!(t.images.placements().len(), 1);
    let pl = &t.images.placements()[0];
    assert_eq!((pl.image.width, pl.image.height), (2, 6));
    // The cursor automatically moves to the next line after the image.
    assert_eq!((t.cursor_col, t.cursor_row), (0, 1));
}

#[test]
fn custom_shader_dcs_places_advances_and_deletes() {
    let (mut t, mut p) = new_term(80, 24);
    t.set_pixel_size(80 * 8, 24 * 16);
    let glsl = "void mainImage(out vec4 c, in vec2 p) {\n    c = vec4(p / iResolution.xy, 0.5 + 0.5 * sin(iTime), 1.0);\n}\n";
    let seq = format!("\x1bP+s cmd=set id=7 cols=10 rows=5\n{glsl}\x1b\\");
    for chunk in seq.as_bytes().chunks(7) {
        feed(&mut p, &mut t, chunk);
    }
    // The placeholder is reserved and cursor advanced immediately; GLSL
    // compilation is queued for off-thread completion.
    assert_eq!(t.pending_shader_compiles.len(), 1);
    assert_eq!(t.shaders.placements().len(), 1);
    assert!(t.shaders.placements()[0].shader.is_none());
    assert_eq!((t.cursor_col, t.cursor_row), (0, 5));
    compile_pending_shaders(&mut t);
    assert_eq!(t.shaders.placements().len(), 1);
    let pl = &t.shaders.placements()[0];
    assert_eq!(
        (pl.id, pl.cols, pl.rows, pl.col, pl.anchor_abs),
        (7, 10, 5, 0, 0)
    );
    assert!(pl.wgsl().contains("fn mainImage") || pl.wgsl().contains("fn main"));
    // Cursor advances below the shader rectangle like a Sixel image.
    assert_eq!((t.cursor_col, t.cursor_row), (0, 5));

    // Delete by id.
    feed(&mut p, &mut t, b"\x1bP+s cmd=delete id=7\x1b\\");
    assert!(t.shaders.placements().is_empty());

    // Invalid GLSL is rejected without placing anything.
    feed(
        &mut p,
        &mut t,
        b"\x1bP+s cmd=set id=8 cols=4 rows=2\nvoid mainImage(out vec4 c, in vec2 p) { c = nope; }\x1b\\",
    );
    compile_pending_shaders(&mut t);
    assert!(t.shaders.placements().is_empty());

    // ED 2 clears shader placements on the main screen.
    feed(
        &mut p,
        &mut t,
        format!("\x1bP+s cmd=set id=9 cols=4 rows=2\n{glsl}\x1b\\").as_bytes(),
    );
    compile_pending_shaders(&mut t);
    assert_eq!(t.shaders.placements().len(), 1);
    feed(&mut p, &mut t, b"\x1b[2J");
    assert!(t.shaders.placements().is_empty());
}

#[test]
fn custom_shader_dcs_handles_crlf_and_unicode_comments() {
    let (mut t, mut p) = new_term(80, 24);
    t.set_pixel_size(80 * 8, 24 * 16);
    let glsl = "#version 330\r\nout vec4 FragColor;  // 输出颜色\r\nvoid main()\r\n{\r\n    FragColor = vec4(1.0, 0.0, 0.0, 1.0);  // 输出红色\r\n}\r\n";
    let seq = format!("\x1bP+s cmd=set id=12 cols=20 rows=5\n{glsl}\x1b\\");
    for chunk in seq.as_bytes().chunks(5) {
        feed(&mut p, &mut t, chunk);
    }
    // Nothing from the DCS payload may leak onto the terminal grid.
    let leaked: Vec<(usize, String)> = (0..24)
        .map(|r| (r, row_text(&t, r)))
        .filter(|(_, s)| !s.is_empty())
        .collect();
    assert!(leaked.is_empty(), "leaked rows: {leaked:?}");
    assert_eq!(t.pending_shader_compiles.len(), 1);
    compile_pending_shaders(&mut t);
    assert_eq!(t.shaders.placements().len(), 1, "shader should compile");
    let pl = &t.shaders.placements()[0];
    assert!(pl.wgsl().contains("@fragment"));
    assert_eq!((pl.id, pl.cols, pl.rows), (12, 20, 5));
}

#[test]
fn custom_shader_dcs_accepts_full_glsl450_main() {
    let (mut t, mut p) = new_term(80, 24);
    t.set_pixel_size(80 * 8, 24 * 16);
    let glsl = r#"#version 450 core
layout(location = 0) out vec4 outColor;
void main() {
    vec2 uv = gl_FragCoord.xy / iResolution.xy;
    outColor = vec4(uv, 0.5 + 0.5 * sin(iTime), 1.0);
}
"#;
    let seq = format!("\x1bP+s cmd=set id=11 mode=full cols=8 rows=3\n{glsl}\x1b\\");
    feed(&mut p, &mut t, seq.as_bytes());
    compile_pending_shaders(&mut t);
    assert_eq!(t.shaders.placements().len(), 1);
    let pl = &t.shaders.placements()[0];
    assert_eq!((pl.id, pl.cols, pl.rows), (11, 8, 3));
    assert!(pl.wgsl().contains("@fragment"));
    assert_eq!((t.cursor_col, t.cursor_row), (0, 3));
}
