//! System clipboard integration (Wayland wl-clipboard, X11 fallbacks and
//! native Win32 clipboard) and selection copying.
//!
//! SPDX-License-Identifier: MPL-2.0

#[cfg(not(any(windows, target_arch = "wasm32")))]
use std::io::Write;
#[cfg(not(any(windows, target_arch = "wasm32")))]
use std::process::{Command, Stdio};

use base64::Engine;

use super::*;
use crate::term::cell::cell_width;
use crate::term::ClipboardSelection;

#[cfg(target_arch = "wasm32")]
fn spawn_copy(text: String, primary: bool) {
    let _ = primary;
    if let Some(window) = web_sys::window() {
        let clipboard = window.navigator().clipboard();
        let promise = clipboard.write_text(&text);
        wasm_bindgen_futures::spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        });
    }
}

#[cfg(target_arch = "wasm32")]
fn read_process(_primary: bool) -> Option<String> {
    None
}

#[cfg(not(any(windows, target_arch = "wasm32")))]
fn spawn_copy(text: String, primary: bool) {
    std::thread::Builder::new()
        .name("rsko-clipboard".into())
        .spawn(move || {
            let child = Command::new("wl-copy")
                .args(if primary { &["--primary"][..] } else { &[][..] })
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .or_else(|_| {
                    Command::new("xclip")
                        .args(["-selection", if primary { "primary" } else { "clipboard" }])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                })
                .or_else(|_| {
                    let mut c = Command::new("xsel");
                    c.arg(if primary { "--primary" } else { "--clipboard" })
                        .arg("--input")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    c.spawn()
                });
            if let Ok(mut child) = child {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                    let _ = stdin.flush();
                }
                let _ = child.wait();
            }
        })
        .ok();
}

#[cfg(not(any(windows, target_arch = "wasm32")))]
fn read_process(primary: bool) -> Option<String> {
    let out = Command::new("wl-paste")
        .args(if primary {
            &["--primary", "--no-newline"][..]
        } else {
            &["--no-newline"][..]
        })
        .stderr(Stdio::null())
        .output()
        .ok();
    if let Some(out) = out {
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).into_owned());
        }
    }
    let x = Command::new("xclip")
        .args([
            "-o",
            "-selection",
            if primary { "primary" } else { "clipboard" },
        ])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if x.status.success() {
        Some(String::from_utf8_lossy(&x.stdout).into_owned())
    } else {
        None
    }
}

#[cfg(windows)]
const CF_UNICODETEXT: u32 = 13;

#[cfg(windows)]
fn win_clipboard_open() -> bool {
    use windows_sys::Win32::System::DataExchange::OpenClipboard;
    for attempt in 0..20 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        if attempt < 19 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    false
}

#[cfg(windows)]
fn win_clipboard_set(text: &str) -> bool {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };

    // Windows clipboard text conventionally uses CRLF line endings.
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n");
    let mut utf16: Vec<u16> = normalized.encode_utf16().collect();
    utf16.push(0);
    let bytes = utf16.len() * std::mem::size_of::<u16>();

    if !win_clipboard_open() {
        return false;
    }
    let ok = unsafe {
        if EmptyClipboard() == 0 {
            false
        } else {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem.is_null() {
                false
            } else {
                let ptr = GlobalLock(hmem) as *mut u16;
                if ptr.is_null() {
                    GlobalFree(hmem);
                    false
                } else {
                    std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
                    GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                        GlobalFree(hmem);
                        false
                    } else {
                        true
                    }
                }
            }
        }
    };
    unsafe {
        CloseClipboard();
    }
    ok
}

#[cfg(windows)]
fn win_clipboard_get() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    if !win_clipboard_open() {
        return None;
    }
    let result = unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            None
        } else {
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                None
            } else {
                let bytes = GlobalSize(handle);
                let len = bytes / std::mem::size_of::<u16>();
                let slice = std::slice::from_raw_parts(ptr, len);
                let end = slice.iter().position(|&c| c == 0).unwrap_or(len);
                let text = String::from_utf16_lossy(&slice[..end]);
                GlobalUnlock(handle);
                Some(text)
            }
        }
    };
    unsafe {
        CloseClipboard();
    }
    result
}

#[cfg(windows)]
fn spawn_copy(text: String, primary: bool) {
    // Windows has no separate primary selection; both map to the clipboard.
    let _ = primary;
    let _ = win_clipboard_set(&text);
}

#[cfg(windows)]
fn read_process(primary: bool) -> Option<String> {
    let _ = primary;
    win_clipboard_get()
}

impl State {
    pub fn set_clipboard(&mut self, text: String, primary: bool) {
        if primary {
            self.primary_cache = text.clone();
        } else {
            self.clipboard_cache = text.clone();
        }
        spawn_copy(text, primary);
    }

    pub fn clipboard_text(&self, primary: bool) -> String {
        if let Some(t) = read_process(primary) {
            return t;
        }
        if primary {
            self.primary_cache.clone()
        } else {
            self.clipboard_cache.clone()
        }
    }

    /// Serialize the current selection into text, trimming trailing spaces and
    /// joining soft-wrapped rows without newlines.
    pub fn selection_text(&self) -> Option<String> {
        let sel = self.selection?;
        let (a, b) = sel.normalized();
        let mut out = String::new();
        for line in a.line..=b.line {
            let Some(row) = self.term.row_abs(line) else {
                break;
            };
            let cols = row.cells.len();
            if cols == 0 {
                continue;
            }
            let start_incl = if line == a.line { a.col } else { 0 }.min(cols - 1);
            let end_incl = if line == b.line { b.col } else { cols - 1 }.min(cols - 1);
            let mut start = start_incl;
            let mut end = end_incl;
            // Expand to full wide characters.
            if start > 0 && cell_width(&row.cells[start]) == 0 {
                start -= 1;
            }
            if end + 1 < cols && cell_width(&row.cells[end]) == 2 {
                end += 1;
            }
            let mut line_str = String::new();
            let mut c = start;
            while c <= end && c < cols {
                let w = cell_width(&row.cells[c]);
                if w == 0 {
                    c += 1;
                    continue;
                }
                line_str.push_str(&row.cell_text(c));
                c += 1;
            }
            while line_str.ends_with(' ') {
                line_str.pop();
            }
            out.push_str(&line_str);
            let continues = row.wrapped && line < b.line;
            if !continues && line < b.line {
                out.push('\n');
            }
        }
        Some(out)
    }

    pub fn select_all(&mut self) {
        let h = self.term.history.len();
        let rows = self.term.rows;
        let cols = self.term.cols;
        self.selection = Some(Selection {
            anchor: GridPos { line: h, col: 0 },
            head: GridPos {
                line: h + rows.saturating_sub(1),
                col: cols.saturating_sub(1),
            },
        });
        self.drag = None;
    }
}

pub(super) fn apply_osc52(
    st: &mut State,
    sets: Vec<(ClipboardSelection, String)>,
    queries: Vec<ClipboardSelection>,
    enabled: bool,
) {
    let sel_is_primary = |s: ClipboardSelection| {
        matches!(s, ClipboardSelection::Primary | ClipboardSelection::Select)
    };
    let sel_char = |s: ClipboardSelection| match s {
        ClipboardSelection::Clipboard => 'c',
        ClipboardSelection::Primary => 'p',
        ClipboardSelection::Select => 's',
    };
    if enabled {
        for (sel, text) in sets {
            st.set_clipboard(text, sel_is_primary(sel));
        }
    }
    if enabled && !queries.is_empty() {
        let mut reply = Vec::new();
        for sel in queries {
            let text = st.clipboard_text(sel_is_primary(sel));
            let b64 = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
            reply.extend_from_slice(format!("\x1b]52;{};{}\x1b\\", sel_char(sel), b64).as_bytes());
        }
        if !reply.is_empty() {
            let _ = st.pty.write_all(&reply);
        }
    }
}

impl App {
    /// Copy the current selection to the system clipboard. Returns true if
    /// there was something to copy.
    pub(super) fn copy_selection(&mut self) -> bool {
        let cfg_copy_on_select = self.config.behavior.copy_on_select;
        let _ = cfg_copy_on_select;
        let Some(st) = self.state.as_mut() else {
            return false;
        };
        if let Some(text) = st.selection_text() {
            st.set_clipboard(text, false);
            true
        } else {
            false
        }
    }

    /// Paste clipboard (or primary selection) into the terminal.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn paste_clipboard(&mut self, primary: bool) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let text = st.clipboard_text(primary);
        if text.is_empty() {
            return;
        }
        let now = Instant::now();
        self.send_paste_text(&text, now);
    }

    /// In the browser, read the clipboard asynchronously and deliver it via
    /// a user event. Falls back to the in-memory cache when the browser denies
    /// clipboard access (for example on an insecure origin).
    #[cfg(target_arch = "wasm32")]
    pub(super) fn paste_clipboard(&mut self, primary: bool) {
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let fallback = st.clipboard_text(primary);
        let proxy = self.proxy.clone();
        let Some(window) = web_sys::window() else {
            if !fallback.is_empty() {
                let _ = proxy.send_event(UserEvent::ClipboardPaste(fallback));
            }
            return;
        };
        let promise = window.navigator().clipboard().read_text();
        wasm_bindgen_futures::spawn_local(async move {
            let text = match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(value) => value.as_string(),
                Err(_) => None,
            };
            let text = text.filter(|t| !t.is_empty()).unwrap_or(fallback);
            if !text.is_empty() {
                let _ = proxy.send_event(UserEvent::ClipboardPaste(text));
            }
        });
    }
}
