//! URL and filesystem path detection under the pointer, plus OSC 133 command
//! output extraction for copying command blocks.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::path::{Path, PathBuf};

use crate::term::cell::cell_width;
use crate::term::Terminal;

use super::{parse_osc7_cwd, GridPos, HoverLink};

fn terminal_cwd(term: &Terminal) -> Option<PathBuf> {
    term.cwd
        .as_deref()
        .and_then(parse_osc7_cwd)
        .or_else(|| std::env::current_dir().ok())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Strip a trailing `:line` or `:line:col` suffix (common compiler / grep
/// output format).
fn strip_location_suffix(text: &str) -> Option<&str> {
    let mut s = text;
    let colon = s.rfind(':')?;
    let digits = &s[colon + 1..];
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s = &s[..colon];
    if let Some(c2) = s.rfind(':') {
        let d2 = &s[c2 + 1..];
        if !d2.is_empty() && d2.chars().all(|c| c.is_ascii_digit()) {
            s = &s[..c2];
        }
    }
    if s.is_empty() || s == text {
        None
    } else {
        Some(s)
    }
}

fn resolve_path_text(text: &str, cwd: &Path) -> Option<PathBuf> {
    if text.is_empty() {
        return None;
    }
    if text == "~" {
        return home_dir();
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        let mut path = home_dir()?;
        path.push(rest);
        return Some(path);
    }
    let path = Path::new(text);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        Some(cwd.join(path))
    }
}

fn path_link_from_token(
    token: &str,
    cwd: &Path,
    line: usize,
    start_col: usize,
    end_col: usize,
) -> Option<HoverLink> {
    if token.is_empty() || token.contains("://") {
        return None;
    }
    let mut candidates: Vec<&str> = vec![token];
    if let Some(stripped) = strip_location_suffix(token) {
        candidates.push(stripped);
    }
    for candidate in candidates {
        let Some(resolved) = resolve_path_text(candidate, cwd) else {
            continue;
        };
        if resolved.exists() {
            return Some(HoverLink {
                line,
                start_col,
                end_col,
                url: resolved.to_string_lossy().into_owned(),
                raw: candidate.to_string(),
                is_path: true,
            });
        }
    }
    None
}

/// Locate an OSC 8 hyperlink, plain URL, or existing filesystem path under
/// `pos`. Relative paths are resolved against the terminal's OSC 7 cwd (or
/// rsko's launch cwd as a fallback).
pub fn find_link_at(term: &Terminal, pos: GridPos) -> Option<HoverLink> {
    let row = term.row_abs(pos.line)?;
    let cols = row.cells.len();
    if cols == 0 || pos.col >= cols {
        return None;
    }
    let mut col = pos.col;
    if cell_width(&row.cells[col]) == 0 && col > 0 {
        col -= 1;
    }

    // OSC 8 hyperlink: extend across contiguous cells with the same link id.
    if let Some(id) = row
        .link(col)
        .or_else(|| if col > 0 { row.link(col - 1) } else { None })
    {
        if let Some(url) = term.hyperlink_uri(id) {
            if !url.is_empty() {
                let mut start = col;
                while start > 0 {
                    let prev = start - 1;
                    if row.link(prev) == Some(id) {
                        start = prev;
                    } else if cell_width(&row.cells[prev]) == 0
                        && prev > 0
                        && row.link(prev - 1) == Some(id)
                    {
                        start = prev - 1;
                    } else {
                        break;
                    }
                }
                let mut end = col;
                loop {
                    if end + 1 >= cols {
                        break;
                    }
                    let next = end + 1;
                    let is_lead = cell_width(&row.cells[next]) != 0;
                    if row.link(next) == Some(id) {
                        end = next;
                        if is_lead && cell_width(&row.cells[next]) == 2 {
                            end = (next + 1).min(cols - 1);
                        }
                    } else {
                        break;
                    }
                }
                return Some(HoverLink {
                    line: pos.line,
                    start_col: start,
                    end_col: (end + 1).min(cols),
                    url: url.to_string(),
                    raw: url.to_string(),
                    is_path: false,
                });
            }
        }
    }

    // Plain-text URL/path detection on the row.
    // Build characters with their source cell column and width.
    let mut chars: Vec<(char, usize, usize)> = Vec::new();
    let mut c = 0usize;
    while c < cols {
        let w = cell_width(&row.cells[c]);
        if w == 0 {
            c += 1;
            continue;
        }
        let span = if w >= 2 { 2 } else { 1 };
        let text = row.cell_text(c);
        for ch in text.chars() {
            chars.push((ch, c, span));
        }
        c += 1;
    }
    if chars.is_empty() {
        return None;
    }

    let ascii: Vec<char> = chars
        .iter()
        .map(|(ch, _, _)| ch.to_ascii_lowercase())
        .collect();
    let prefixes = ["http://", "https://", "file://", "www."];
    let mut i = 0usize;
    while i < chars.len() {
        let mut matched = None;
        for p in prefixes {
            let plen = p.len();
            if i + plen <= ascii.len() && ascii[i..i + plen].iter().copied().eq(p.chars()) {
                // Require a word boundary before the URL.
                if i == 0 || !chars[i - 1].0.is_alphanumeric() {
                    matched = Some(plen);
                    break;
                }
            }
        }
        if let Some(plen) = matched {
            let mut end = i + plen;
            while end < chars.len() {
                let ch = chars[end].0;
                if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`') {
                    break;
                }
                end += 1;
            }
            // Trim trailing punctuation that is unlikely to be part of the URL.
            while end > i + plen {
                let ch = chars[end - 1].0;
                if matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}') {
                    end -= 1;
                } else {
                    break;
                }
            }
            if end > i + plen {
                let start_col = chars[i].1;
                let last = chars[end - 1];
                let end_col = last.1 + last.2;
                if col >= start_col && col < end_col {
                    let raw: String = chars[i..end].iter().map(|(ch, _, _)| *ch).collect();
                    let url = if raw.to_ascii_lowercase().starts_with("www.") {
                        format!("https://{raw}")
                    } else {
                        raw.clone()
                    };
                    return Some(HoverLink {
                        line: pos.line,
                        start_col,
                        end_col,
                        url,
                        raw,
                        is_path: false,
                    });
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }

    // Plain-text filesystem path detection on the row.
    let cwd = terminal_cwd(term)?;
    let is_delim = |ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`');
    let mut start = 0usize;
    while start < chars.len() {
        if is_delim(chars[start].0) {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < chars.len() && !is_delim(chars[end].0) {
            end += 1;
        }
        let mut ts = start;
        let mut te = end;
        while ts < te && matches!(chars[ts].0, '(' | '[' | '{' | '<') {
            ts += 1;
        }
        while te > ts
            && matches!(
                chars[te - 1].0,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
            )
        {
            te -= 1;
        }
        if te > ts {
            let start_col = chars[ts].1;
            let last = chars[te - 1];
            let end_col = last.1 + last.2;
            if col >= start_col && col < end_col {
                let raw: String = chars[ts..te].iter().map(|(ch, _, _)| *ch).collect();
                if let Some(link) = path_link_from_token(&raw, &cwd, pos.line, start_col, end_col) {
                    return Some(link);
                }
            }
        }
        start = end.max(start + 1);
    }
    None
}

/// Extract the word/span under the cursor (used as a fallback for copying a
/// path-like token that may not exist on disk).
pub fn word_at(term: &Terminal, pos: GridPos) -> Option<String> {
    let row = term.row_abs(pos.line)?;
    let cols = row.cells.len();
    if cols == 0 {
        return None;
    }
    let (start, end) = crate::search::word_span(row, pos.col, cols);
    let mut text = String::new();
    let mut c = start;
    while c <= end && c < cols {
        if cell_width(&row.cells[c]) == 0 {
            c += 1;
            continue;
        }
        text.push_str(&row.cell_text(c));
        c += 1;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn block_output_range(term: &Terminal, idx: usize) -> Option<(usize, usize)> {
    let blocks = &term.command_blocks;
    let block = blocks.get(idx)?;
    let last_line = term.line_count().checked_sub(1)?;
    let start = block.output_line?;
    let implicit_end = blocks
        .get(idx + 1)
        .map(|b| b.prompt_line.saturating_sub(1))
        .unwrap_or(last_line);
    let mut end = block
        .end_line
        .unwrap_or(implicit_end)
        .min(implicit_end)
        .min(last_line);
    if start > end {
        return None;
    }
    while end > start && term.row_abs(end).is_none_or(|r| r.is_blank()) {
        end -= 1;
    }
    if term.row_abs(start).is_none_or(|r| r.is_blank()) && start == end {
        return None;
    }
    Some((start, end))
}

/// Locate the output line range of the command block containing (or most
/// recently preceding) `line`.
pub fn command_output_range(term: &Terminal, line: usize) -> Option<(usize, usize)> {
    if term.alt_active || term.command_blocks.is_empty() {
        return None;
    }
    let mut idx = term
        .command_blocks
        .iter()
        .rposition(|b| b.prompt_line <= line)?;
    if let Some(range) = block_output_range(term, idx) {
        return Some(range);
    }
    while idx > 0 {
        idx -= 1;
        if let Some(range) = block_output_range(term, idx) {
            return Some(range);
        }
    }
    None
}

fn row_string(row: &crate::term::cell::Row) -> String {
    let cols = row.cells.len();
    let mut text = String::new();
    let mut c = 0usize;
    while c < cols {
        if cell_width(&row.cells[c]) == 0 {
            c += 1;
            continue;
        }
        text.push_str(&row.cell_text(c));
        c += 1;
    }
    while text.ends_with(' ') {
        text.pop();
    }
    text
}

/// Copy text of the command output block at/near `line`.
pub fn command_output_for_line(term: &Terminal, line: usize) -> Option<(usize, usize, String)> {
    let (start, end) = command_output_range(term, line)?;
    let mut out = String::new();
    for l in start..=end {
        let row = term.row_abs(l)?;
        out.push_str(&row_string(row));
        let continues = row.wrapped && l < end;
        if l < end && !continues {
            out.push('\n');
        }
    }
    if out.is_empty() {
        None
    } else {
        Some((start, end, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::parser::feed;
    use crate::term::CursorShape;
    use crate::theme::Theme;

    fn term_with(content: &str, cols: usize, rows: usize) -> Terminal {
        let mut t = Terminal::new(
            cols,
            rows,
            Theme::one_half_dark(),
            CursorShape::Block,
            false,
        );
        let mut p = vte::Parser::new();
        feed(&mut p, &mut t, content.as_bytes());
        t
    }

    fn find_cols(term: &Terminal, line: usize, needle: &str) -> usize {
        let row = term.row_abs(line).unwrap();
        let mut s = String::new();
        let mut map = Vec::new();
        for c in 0..row.cells.len() {
            if cell_width(&row.cells[c]) == 0 {
                continue;
            }
            let cell = row.cell_text(c);
            for _ in cell.chars() {
                map.push((s.len(), c));
            }
            s.push_str(&cell);
        }
        let byte = s.find(needle).unwrap();
        map.iter()
            .find(|(b, _)| *b >= byte)
            .map(|(_, c)| *c)
            .unwrap()
    }

    #[test]
    fn detects_urls_and_paths_with_line_suffix() {
        let dir = std::env::temp_dir().join(format!("rsko-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/file.txt"), "x").unwrap();
        let cwd = format!("file://localhost{}", dir.display());
        let content = format!("https://example.com/x edit sub/file.txt:42 /nonexistent/zz\r\n");
        let mut t = term_with(&content, 80, 3);
        t.cwd = Some(cwd);
        let line = t.screen_start();
        let col = find_cols(&t, line, "example.com");
        let url = find_link_at(&t, GridPos { line, col }).unwrap();
        assert!(!url.is_path);
        assert_eq!(url.url, "https://example.com/x");
        let col = find_cols(&t, line, "sub/file");
        let path = find_link_at(&t, GridPos { line, col }).unwrap();
        assert!(path.is_path);
        assert_eq!(path.raw, "sub/file.txt");
        assert_eq!(path.url, dir.join("sub/file.txt").to_string_lossy());
        let col = find_cols(&t, line, "nonexistent");
        assert!(find_link_at(&t, GridPos { line, col }).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_command_output_for_block() {
        let t = term_with(
            "\x1b]133;A\x07$ \x1b]133;B\x07echo hi\r\n\x1b]133;C\x07hi\r\nline2\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ ",
            40,
            6,
        );
        // Clicking anywhere in the block or at the following idle prompt
        // resolves to the most recent command output.
        let (start, end, text) = command_output_for_line(&t, 0).unwrap();
        assert_eq!((start, end), (1, 2));
        assert_eq!(text, "hi\nline2");
        let (start, end, text) = command_output_for_line(&t, 3).unwrap();
        assert_eq!((start, end), (1, 2));
        assert_eq!(text, "hi\nline2");
        let plain = term_with("just text", 20, 2);
        assert!(command_output_for_line(&plain, 0).is_none());
    }
}
