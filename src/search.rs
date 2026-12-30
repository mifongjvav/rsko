//! Incremental scrollback search (find bar).
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;

use regex::RegexBuilder;

use crate::term::cell::{cell_width, Row};
use crate::term::Terminal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchScope {
    #[default]
    All,
    /// Only lines inside OSC 133 command output ranges (`C` .. `D`).
    Output,
    /// Only lines from OSC 133 prompt/command start up to output start.
    Command,
}

impl SearchScope {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Output,
            Self::Output => Self::Command,
            Self::Command => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Output => "输出",
            Self::Command => "命令",
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    /// Absolute line index (from the top of scrollback).
    pub line: usize,
    /// First cell column (inclusive).
    pub start_col: usize,
    /// Cell column after the last cell (exclusive, wide chars span 2).
    pub end_col: usize,
}

#[derive(Debug, Default)]
pub struct SearchState {
    pub open: bool,
    pub query: String,
    /// Caret position as a byte index into `query` (always on a char boundary).
    pub cursor: usize,
    /// IME preedit text for the query field (not yet committed).
    pub preedit: String,
    pub matches: Vec<Match>,
    pub current: Option<usize>,
    /// Where incremental search starts scanning from (set when opening).
    pub anchor: Option<(usize, usize)>,
    by_line: HashMap<usize, Vec<usize>>,
    pub dirty: bool,
    /// Interpret the query as a Rust `regex` pattern.
    pub regex: bool,
    /// Case-sensitive matching (default is case-insensitive).
    pub case_sensitive: bool,
    /// Require matches not to touch word characters on either side.
    pub whole_word: bool,
    /// Restrict search to OSC 133 command blocks.
    pub scope: SearchScope,
    /// True when the current regex query failed to compile.
    pub regex_error: bool,
}

impl SearchState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open the find bar. Keeps the previous query so it is easy to refine it.
    pub fn open(&mut self, term: &Terminal) {
        self.open = true;
        self.preedit.clear();
        self.cursor = self.cursor.min(self.query.len());
        self.anchor = Some(anchor_for_terminal(term));
        self.recompute(term, true);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.preedit.clear();
        self.matches.clear();
        self.by_line.clear();
        self.current = None;
    }

    /// Called after the buffer changed structurally (resize, alt switch).
    pub fn on_epoch_change(&mut self, term: &Terminal) {
        self.anchor = Some(anchor_for_terminal(term));
        self.dirty = true;
        if self.open {
            self.recompute(term, true);
        }
    }

    /// Called after terminal output. Keeps the current match if it still exists.
    pub fn on_terminal_update(&mut self, term: &Terminal) {
        if self.open {
            self.recompute(term, false);
        }
    }

    pub fn recompute(&mut self, term: &Terminal, reselect: bool) {
        let old_current = self.current.and_then(|i| self.matches.get(i).copied());
        self.matches.clear();
        self.by_line.clear();
        self.regex_error = false;
        if self.query.is_empty() {
            self.current = None;
            self.dirty = false;
            return;
        }
        let pattern = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        let regex = match RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            .build()
        {
            Ok(regex) => regex,
            Err(_) => {
                self.regex_error = true;
                self.current = None;
                self.dirty = false;
                return;
            }
        };

        let (start_line, end_line) = if term.alt_active {
            (term.screen_start(), term.screen_start() + term.rows)
        } else {
            (0, term.line_count())
        };
        let scope_ranges = if self.scope == SearchScope::All || term.alt_active {
            Vec::new()
        } else {
            command_scope_ranges(term, self.scope, end_line)
        };
        let mut scope_idx = 0usize;

        for line in start_line..end_line {
            if self.scope != SearchScope::All {
                while scope_idx < scope_ranges.len() && scope_ranges[scope_idx].1 < line {
                    scope_idx += 1;
                }
                match scope_ranges.get(scope_idx) {
                    Some(&(start, end)) if line >= start && line <= end => {}
                    Some(&(start, _)) if line < start => continue,
                    _ => continue,
                }
            }
            let Some(row) = term.row_abs(line) else {
                continue;
            };
            let cols = row.cells.len();
            // Line text plus each cell's byte range and column span. Building
            // one string per line lets regex match Unicode text directly.
            let mut text = String::with_capacity(cols);
            let mut spans: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(cols);
            let mut col = 0usize;
            while col < cols {
                let w = cell_width(&row.cells[col]);
                if w == 0 {
                    col += 1;
                    continue;
                }
                let span = if w >= 2 { 2 } else { 1 };
                let cell_text = row.cell_text(col);
                let start = text.len();
                text.push_str(&cell_text);
                if text.len() > start {
                    spans.push((start, text.len(), col, span));
                }
                col += 1;
            }
            // Trim trailing blank padding so `$` anchors match the last
            // visible character instead of the window edge.
            while text.ends_with(' ') {
                text.pop();
            }
            if text.is_empty() {
                continue;
            }
            for m in regex.find_iter(&text) {
                if m.start() == m.end() {
                    continue;
                }
                if self.whole_word {
                    let before = text[..m.start()].chars().next_back();
                    let after = text[m.end()..].chars().next();
                    if before.is_some_and(is_word_char) || after.is_some_and(is_word_char) {
                        continue;
                    }
                }
                let first = spans.partition_point(|s| s.1 <= m.start());
                if first >= spans.len() {
                    continue;
                }
                let last = spans.partition_point(|s| s.0 < m.end()).saturating_sub(1);
                if last < first {
                    continue;
                }
                let start_col = spans[first].2;
                let end_col = (spans[last].2 + spans[last].3).min(cols);
                let idx = self.matches.len();
                self.matches.push(Match {
                    line,
                    start_col,
                    end_col,
                });
                self.by_line.entry(line).or_default().push(idx);
            }
        }

        if self.matches.is_empty() {
            self.current = None;
            self.dirty = false;
            return;
        }

        if reselect || old_current.is_none() {
            self.select_from_anchor();
        } else if let Some(prev) = old_current {
            if let Some(pos) = self
                .matches
                .iter()
                .position(|m| m.line == prev.line && m.start_col == prev.start_col)
            {
                self.current = Some(pos);
            } else {
                // Current match disappeared; pick the nearest following match.
                let pos = self
                    .matches
                    .iter()
                    .position(|m| {
                        m.line > prev.line || (m.line == prev.line && m.start_col >= prev.start_col)
                    })
                    .unwrap_or(0);
                self.current = Some(pos);
            }
        }
        self.dirty = false;
    }

    fn select_from_anchor(&mut self) {
        if self.matches.is_empty() {
            self.current = None;
            return;
        }
        let (line, col) = self.anchor.unwrap_or((0, 0));
        let pos = self
            .matches
            .iter()
            .position(|m| m.line > line || (m.line == line && m.start_col >= col))
            .unwrap_or(0);
        self.current = Some(pos);
    }

    pub fn next(&mut self) -> Option<Match> {
        if self.matches.is_empty() {
            return None;
        }
        let n = self.matches.len();
        let cur = self.current.unwrap_or(0);
        self.current = Some((cur + 1) % n);
        self.current_match()
    }

    pub fn prev(&mut self) -> Option<Match> {
        if self.matches.is_empty() {
            return None;
        }
        let n = self.matches.len();
        let cur = self.current.unwrap_or(0);
        self.current = Some((cur + n - 1) % n);
        self.current_match()
    }

    pub fn current_match(&self) -> Option<Match> {
        self.current.and_then(|i| self.matches.get(i).copied())
    }

    /// Indices into `matches` for matches on `line`.
    pub fn line_indices(&self, line: usize) -> &[usize] {
        self.by_line.get(&line).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn status_text(&self) -> String {
        if self.query.is_empty() {
            return String::new();
        }
        if self.regex_error {
            return "正则错误".into();
        }
        if self.matches.is_empty() {
            return "0/0".into();
        }
        let cur = self.current.map(|i| i + 1).unwrap_or(0);
        format!("{}/{}", cur, self.matches.len())
    }

    // ---- query editing ------------------------------------------------

    fn clamp_cursor(&mut self) {
        if self.cursor > self.query.len() {
            self.cursor = self.query.len();
        }
        while self.cursor > 0 && !self.query.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    pub fn insert_str(&mut self, s: &str) {
        let filtered: String = s.chars().filter(|c| !c.is_control()).collect();
        if filtered.is_empty() {
            return;
        }
        self.clamp_cursor();
        self.query.insert_str(self.cursor, &filtered);
        self.cursor += filtered.len();
        self.dirty = true;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = self.query[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.query.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.dirty = true;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.query.len() {
            return;
        }
        let next = self.query[self.cursor..]
            .char_indices()
            .nth(1)
            .map(|(i, _)| self.cursor + i)
            .unwrap_or(self.query.len());
        self.query.replace_range(self.cursor..next, "");
        self.dirty = true;
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            let prev = self.query[..self.cursor]
                .char_indices()
                .next_back()
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.cursor = prev;
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.query.len() {
            if let Some((i, ch)) = self.query[self.cursor..].char_indices().next() {
                self.cursor += i + ch.len_utf8();
            }
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.query.len();
    }

    pub fn clear_query(&mut self) {
        self.query.clear();
        self.cursor = 0;
        self.dirty = true;
    }
}

fn anchor_for_terminal(term: &Terminal) -> (usize, usize) {
    if term.alt_active {
        (term.screen_start(), 0)
    } else {
        (term.cursor_abs_line(), term.cursor_col)
    }
}

/// Inclusive absolute line ranges for OSC 133 command blocks in the requested
/// scope. Overlapping/adjacent ranges are merged so line filtering is a simple
/// forward scan.
fn command_scope_ranges(
    term: &Terminal,
    scope: SearchScope,
    line_count: usize,
) -> Vec<(usize, usize)> {
    if line_count == 0 {
        return Vec::new();
    }
    let last_line = line_count - 1;
    let blocks = &term.command_blocks;
    let mut ranges = Vec::new();
    for (idx, block) in blocks.iter().enumerate() {
        let implicit_end = blocks
            .get(idx + 1)
            .map(|b| b.prompt_line.saturating_sub(1))
            .unwrap_or(last_line);
        let block_end = block.end_line.unwrap_or(implicit_end).min(implicit_end);
        match scope {
            SearchScope::All => {}
            SearchScope::Output => {
                if let Some(start) = block.output_line {
                    let start = start.min(block_end);
                    if start <= block_end {
                        ranges.push((start, block_end));
                    }
                }
            }
            SearchScope::Command => {
                let start = block.prompt_line.min(block_end);
                let end = block
                    .output_line
                    .map(|out| out.saturating_sub(1).max(start))
                    .unwrap_or(block_end)
                    .min(block_end);
                if start <= end {
                    ranges.push((start, end));
                }
            }
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start <= last.1.saturating_add(1) {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// Find the cell span of the word under `col` (used by double-click).
/// Returns `(first_col, last_col)` inclusive, covering whole wide characters.
pub fn word_span(row: &Row, col: usize, cols: usize) -> (usize, usize) {
    if col >= cols || row.cells.is_empty() {
        return (0, 0);
    }
    let mut c = col.min(cols - 1);
    // Clicking a wide-char continuation selects the wide char at its lead.
    if cell_width(&row.cells[c]) == 0 && c > 0 {
        c -= 1;
    }
    let cat = |c: usize| -> u8 {
        let cell = &row.cells[c];
        if cell_width(cell) == 0 {
            return 254; // skip spacer
        }
        let text = row.cell_text(c);
        let ch = text.chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            0
        } else if ch.is_alphanumeric() || ch == '_' {
            1
        } else {
            2
        }
    };
    let target = cat(c);
    let mut start = c;
    loop {
        if start == 0 {
            break;
        }
        let prev = start - 1;
        let pc = cat(prev);
        if pc == 254 {
            // Spacer belongs to the wide lead before it.
            if prev == 0 {
                break;
            }
            let lead = prev - 1;
            if cat(lead) == target {
                start = lead;
            } else {
                break;
            }
        } else if pc == target {
            start = prev;
        } else {
            break;
        }
    }
    let mut end = c;
    loop {
        if end + 1 >= cols {
            break;
        }
        let next = end + 1;
        let nc = cat(next);
        if nc == 254 {
            // Continuation of the wide char at `end` (same character).
            end = next;
            // A wide lead at `end-1` is part of the same char; continue to look
            // at what follows the spacer.
            continue;
        }
        if nc == target {
            // If this is a wide character, also consume its spacer.
            if cell_width(&row.cells[next]) == 2 && next + 1 < cols {
                end = next + 1;
            } else {
                end = next;
            }
        } else {
            break;
        }
    }
    (start, end.min(cols - 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::parser::feed;
    use crate::term::CursorShape;
    use crate::theme::Theme;

    fn term_with(content: &str, cols: usize, rows: usize) -> (Terminal, vte::Parser) {
        let mut t = Terminal::new(
            cols,
            rows,
            Theme::one_half_dark(),
            CursorShape::Block,
            false,
        );
        let mut p = vte::Parser::new();
        feed(&mut p, &mut t, content.as_bytes());
        (t, p)
    }

    #[test]
    fn finds_all_matches_case_insensitively() {
        let (t, _p) = term_with("Foo foo\r\nFOO bar\r\nnope", 40, 5);
        let mut s = SearchState::new();
        s.open(&t);
        s.insert_str("foo");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 3);
        assert_eq!(
            s.matches[0],
            Match {
                line: 0,
                start_col: 0,
                end_col: 3
            }
        );
        assert_eq!(
            s.matches[1],
            Match {
                line: 0,
                start_col: 4,
                end_col: 7
            }
        );
        assert_eq!(
            s.matches[2],
            Match {
                line: 1,
                start_col: 0,
                end_col: 3
            }
        );
        assert_eq!(s.current, Some(0));
        assert_eq!(s.status_text(), "1/3");
        assert_eq!(s.line_indices(0), &[0, 1]);
        assert_eq!(s.line_indices(1), &[2]);
        assert!(s.line_indices(2).is_empty());
    }

    #[test]
    fn incremental_selection_starts_from_anchor_and_cycles() {
        let (mut t, mut p) = term_with("one alpha\r\ntwo alpha\r\nthree alpha\r\n", 40, 5);
        // Cursor is at line 2 start after last newline; anchor is cursor.
        feed(&mut p, &mut t, b"\x1b[2;1H");
        let mut s = SearchState::new();
        s.open(&t);
        s.insert_str("alpha");
        s.recompute(&t, true);
        // First match at or after (line 1, col 0) is line 1.
        assert_eq!(s.current, Some(1));
        assert_eq!(s.matches[s.current.unwrap()].line, 1);
        assert_eq!(s.next().unwrap().line, 2);
        assert_eq!(s.next().unwrap().line, 0);
        assert_eq!(s.prev().unwrap().line, 2);
        assert_eq!(s.status_text(), "3/3");
    }

    #[test]
    fn wide_char_matches_cover_both_cells() {
        let (t, _p) = term_with("中文abc中文", 30, 3);
        let mut s = SearchState::new();
        s.open(&t);
        s.insert_str("中文");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 2);
        assert_eq!(
            s.matches[0],
            Match {
                line: 0,
                start_col: 0,
                end_col: 4
            }
        );
        assert_eq!(
            s.matches[1],
            Match {
                line: 0,
                start_col: 7,
                end_col: 11
            }
        );
    }

    #[test]
    fn query_editing_handles_unicode_boundaries() {
        let mut s = SearchState::new();
        s.insert_str("a中b");
        assert_eq!(s.query, "a中b");
        assert_eq!(s.cursor, 5); // byte length: a(1) + 中(3) + b(1)
        s.move_left();
        assert_eq!(s.cursor, 4); // after '中'
        s.backspace();
        assert_eq!(s.query, "ab");
        assert_eq!(s.cursor, 1);
        s.move_home();
        s.delete();
        assert_eq!(s.query, "b");
        s.insert_str("\n控制\x07符"); // control chars are filtered
        assert_eq!(s.query, "控制符b");
    }

    #[test]
    fn alt_screen_search_is_limited_to_alt_screen() {
        let (mut t, mut p) = term_with("main needle\r\n", 30, 4);
        feed(&mut p, &mut t, b"\x1b[?1049hALT needle");
        let mut s = SearchState::new();
        s.open(&t);
        s.insert_str("needle");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 1);
        assert_eq!(s.matches[0].line, t.screen_start());
        assert_eq!(s.matches[0].start_col, 4);
    }

    #[test]
    fn regex_case_whole_word_and_errors() {
        let (t, _p) = term_with("Foo foo food foo_bar\r\nfoo1", 40, 4);
        let mut s = SearchState::new();
        s.open(&t);
        s.regex = true;
        s.insert_str(r"foo\w*");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 5);
        s.clear_query();
        s.regex = false;
        s.whole_word = true;
        s.insert_str("foo");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 2);
        assert_eq!((s.matches[0].line, s.matches[0].start_col), (0, 0));
        assert_eq!((s.matches[1].line, s.matches[1].start_col), (0, 4));
        s.case_sensitive = true;
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 1);
        assert_eq!((s.matches[0].line, s.matches[0].start_col), (0, 4));
        s.whole_word = false;
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 4);
        s.regex = true;
        s.query = "(".into();
        s.recompute(&t, true);
        assert!(s.regex_error);
        assert!(s.matches.is_empty());
        assert_eq!(s.status_text(), "正则错误");
    }

    #[test]
    fn osc133_scope_filters_output_and_commands() {
        let (t, _p) = term_with(
            "\x1b]133;A\x07$ \x1b]133;B\x07echo needle\r\n\x1b]133;C\x07needle out\r\nother needle\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
            40,
            6,
        );
        let mut s = SearchState::new();
        s.open(&t);
        s.insert_str("needle");
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 3);
        s.scope = SearchScope::Output;
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 2);
        assert!(s.matches.iter().all(|m| m.line == 1 || m.line == 2));
        s.scope = SearchScope::Command;
        s.recompute(&t, true);
        assert_eq!(s.matches.len(), 1);
        assert_eq!(s.matches[0].line, 0);
    }

    #[test]
    fn word_span_groups_categories_and_wide_chars() {
        let (t, _p) = term_with("foo_bar 123 中文！ x", 30, 2);
        let row = &t.main_screen[0];
        assert_eq!(word_span(row, 1, 30), (0, 6)); // foo_bar
        assert_eq!(word_span(row, 8, 30), (8, 10)); // 123
                                                    // 中(8..) 文(..) are 4 cells: cols 12..15 inclusive spans the wide spacers.
        let (s, e) = word_span(row, 12, 30);
        assert_eq!(s, 12);
        assert!(e >= 15);
        let (s2, e2) = word_span(row, 17, 30); // punctuation ！
        assert_eq!((s2, e2), (16, 17));
    }
}
