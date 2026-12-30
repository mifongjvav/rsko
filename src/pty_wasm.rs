//! Browser (wasm32) terminal backend.
//!
//! Two modes are supported:
//! - If JS sets `globalThis.rskoPtyUrl` (for example `ws://localhost:7681/ws`)
//!   before startup, the session connects to that raw-bytes WebSocket PTY.
//! - Otherwise a small built-in demo shell handles line editing and a handful
//!   of local commands so the WebGPU terminal is usable without a server.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{BinaryType, Event, MessageEvent, WebSocket};
use winit::event_loop::EventLoopProxy;

use crate::config::ShellConfig;

#[derive(Debug, Clone)]
pub enum UserEvent {
    PtyOutput(u64, Vec<u8>),
    PtyEof(u64),
    ExtensionsInstalled(crate::extensions::ExtensionInstallReport),
    ExtensionWake,
    ClipboardPaste(String),
    #[cfg(target_arch = "wasm32")]
    WebInitDone,
}

struct WebSocketPty {
    ws: WebSocket,
    size: Rc<Cell<(usize, usize)>>,
    _on_message: Closure<dyn FnMut(MessageEvent)>,
    _on_open: Closure<dyn FnMut(Event)>,
    _on_close: Closure<dyn FnMut(Event)>,
    _on_error: Closure<dyn FnMut(Event)>,
}

fn send_ws_resize(ws: &WebSocket, cols: usize, rows: usize) {
    if ws.ready_state() == WebSocket::OPEN {
        let msg = format!("{{\"type\":\"resize\",\"cols\":{cols},\"rows\":{rows}}}");
        let _ = ws.send_with_str(&msg);
    }
}

struct VirtualShell {
    proxy: EventLoopProxy<UserEvent>,
    tab_id: u64,
    cwd: String,
    line: String,
    esc: String,
    history: Vec<String>,
    history_pos: Option<usize>,
}

enum Backend {
    WebSocket(WebSocketPty),
    Virtual(VirtualShell),
}

pub struct PtySession {
    pub pid: Option<u32>,
    cols: usize,
    rows: usize,
    backend: Backend,
}

fn js_global_string(key: &str) -> Option<String> {
    let global = js_sys::global();
    js_sys::Reflect::get(&global, &JsValue::from_str(key))
        .ok()
        .and_then(|v| v.as_string())
        .filter(|s| !s.trim().is_empty())
}

impl VirtualShell {
    fn new(proxy: EventLoopProxy<UserEvent>, tab_id: u64) -> Self {
        Self {
            proxy,
            tab_id,
            cwd: "~".into(),
            line: String::new(),
            esc: String::new(),
            history: Vec::new(),
            history_pos: None,
        }
    }

    fn send(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            let _ = self
                .proxy
                .send_event(UserEvent::PtyOutput(self.tab_id, bytes.to_vec()));
        }
    }

    fn prompt(&self) -> String {
        format!("\x1b[1;32mrsko-web\x1b[0m \x1b[1;34m{}\x1b[0m$ ", self.cwd)
    }

    fn redraw_line(&self) -> Vec<u8> {
        let mut out = b"\r\x1b[2K".to_vec();
        out.extend_from_slice(self.prompt().as_bytes());
        out.extend_from_slice(self.line.as_bytes());
        out
    }

    fn run_command(&mut self, line: &str) -> String {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        self.history.push(trimmed.to_string());
        if self.history.len() > 200 {
            self.history.remove(0);
        }
        self.history_pos = None;
        let mut parts = trimmed.split_whitespace();
        let cmd = parts.next().unwrap_or("");
        let args: Vec<&str> = parts.collect();
        match cmd {
            "help" | "?" => {
                let mut s = String::new();
                s.push_str("rsko web demo shell (built-in)\r\n");
                s.push_str("Commands: help, echo, pwd, cd, ls, cat, history, clear, date, whoami, uname, neofetch\r\n");
                s.push_str("Tip: pass ?pty=ws://host:port/ws (or set globalThis.rskoPtyUrl) to connect a real WebSocket PTY.\r\n");
                s
            }
            "echo" => format!("{}\r\n", args.join(" ")),
            "pwd" => format!("{}\r\n", self.cwd),
            "cd" => {
                let target = args.first().copied().unwrap_or("~");
                if target == "~" || target == "/" {
                    self.cwd = "~".into();
                } else if target.starts_with('/') || target.starts_with('~') {
                    self.cwd = target.to_string();
                } else if target == ".." {
                    if let Some(idx) = self.cwd.trim_end_matches('/').rfind('/') {
                        let cut = &self.cwd[..idx];
                        self.cwd = if cut.is_empty() { "/".into() } else { cut.into() };
                    }
                } else {
                    let sep = if self.cwd.ends_with('/') { "" } else { "/" };
                    self.cwd = format!("{}{}{}", self.cwd, sep, target);
                }
                String::new()
            }
            "ls" => "README.md  rsko.toml  Cargo.toml  examples/  shaders/  src/  tools/  web/\r\n".into(),
            "cat" => match args.first().copied().unwrap_or("") {
                "" => "usage: cat FILE\r\n".into(),
                "README.md" => "rsko — GPU-accelerated terminal emulator (web/wasm build)\r\nThis browser demo uses WebGPU and a Canvas2D font renderer.\r\n".into(),
                "rsko.toml" => "[font]\r\nfamily = \"Cascadia Code NF\"\r\n\r\n[ui]\r\nframe_pacing = true\r\nframe_rate = 60\r\n".into(),
                name => format!("cat: {name}: No such file in the built-in demo shell\r\n"),
            },
            "history" => {
                let mut s = String::new();
                for (i, h) in self.history.iter().enumerate() {
                    s.push_str(&format!("{:4}  {}\r\n", i + 1, h));
                }
                s
            }
            "clear" => "\x1b[2J\x1b[H".into(),
            "date" => format!("{}\r\n", js_sys::Date::new_0().to_string()),
            "whoami" => "guest\r\n".into(),
            "uname" => "rsko-web wasm32 WebGPU browser\r\n".into(),
            "neofetch" => {
                "\x1b[36m  rsko\x1b[0m  browser (WebGPU)\r\n\x1b[36m  ----\x1b[0m  wasm32-unknown-unknown\r\n\x1b[36m  font\x1b[0m  browser Canvas2D metrics\r\n\x1b[36m  shell\x1b[0m built-in demo (connect a WebSocket PTY for a real shell)\r\n".into()
            }
            other => format!("rsko-web: command not found: {other}\r\nTry 'help'.\r\n"),
        }
    }

    fn submit_line(&mut self, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        let response = self.run_command(&line);
        if response.starts_with("\x1b[2J") {
            out.extend_from_slice(response.as_bytes());
        } else {
            out.extend_from_slice(b"\r\n");
            out.extend_from_slice(response.as_bytes());
        }
        out.extend_from_slice(self.prompt().as_bytes());
    }

    fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let text = String::from_utf8_lossy(data).into_owned();
        for ch in text.chars() {
            if !self.esc.is_empty() {
                self.esc.push(ch);
                let done = ch.is_ascii_alphabetic() || ch == '~';
                if done {
                    let seq = std::mem::take(&mut self.esc);
                    match seq.as_str() {
                        "\x1b[A" | "\x1bOA" => {
                            if !self.history.is_empty() {
                                let pos = self
                                    .history_pos
                                    .map(|p| p.saturating_sub(1))
                                    .unwrap_or(self.history.len() - 1);
                                self.history_pos = Some(pos);
                                self.line = self.history[pos].clone();
                                out.extend_from_slice(&self.redraw_line());
                            }
                        }
                        "\x1b[B" | "\x1bOB" => {
                            if let Some(pos) = self.history_pos {
                                if pos + 1 < self.history.len() {
                                    self.history_pos = Some(pos + 1);
                                    self.line = self.history[pos + 1].clone();
                                } else {
                                    self.history_pos = None;
                                    self.line.clear();
                                }
                                out.extend_from_slice(&self.redraw_line());
                            }
                        }
                        "\x1b[C" | "\x1bOC" | "\x1b[D" | "\x1bOD" => {}
                        _ => {}
                    }
                } else if self.esc.len() > 16 {
                    self.esc.clear();
                }
                continue;
            }
            match ch {
                '\x1b' => self.esc.push(ch),
                '\r' | '\n' => self.submit_line(&mut out),
                '\x7f' | '\x08' => {
                    if self.line.pop().is_some() {
                        out.extend_from_slice(b"\x08 \x08");
                    }
                }
                '\x03' => {
                    self.line.clear();
                    out.extend_from_slice(b"^C\r\n");
                    out.extend_from_slice(self.prompt().as_bytes());
                }
                '\x0c' => {
                    out.extend_from_slice(b"\x1b[2J\x1b[H");
                    out.extend_from_slice(&self.redraw_line());
                }
                '\t' => {}
                c if c >= ' ' => {
                    self.line.push(c);
                    let mut b = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
                _ => {}
            }
        }
        out
    }
}

impl PtySession {
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        cols: usize,
        rows: usize,
        _pixel_width: usize,
        _pixel_height: usize,
        _shell: &ShellConfig,
        _cli_command: Option<&[String]>,
        cwd: Option<&Path>,
        tab_id: u64,
        proxy: EventLoopProxy<UserEvent>,
        _extra_env: &[(String, String)],
    ) -> Result<Self> {
        let ws_url = js_global_string("rskoPtyUrl");
        let backend = if let Some(url) = ws_url {
            let ws = WebSocket::new(&url)
                .map_err(|e| anyhow::anyhow!("WebSocket connection failed: {e:?}"))?;
            ws.set_binary_type(BinaryType::Arraybuffer);
            let size = Rc::new(Cell::new((cols.max(1), rows.max(1))));
            let msg_proxy = proxy.clone();
            let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                let data = event.data();
                if let Some(s) = data.as_string() {
                    let _ = msg_proxy.send_event(UserEvent::PtyOutput(tab_id, s.into_bytes()));
                } else if let Ok(buf) = data.dyn_into::<js_sys::ArrayBuffer>() {
                    let arr = js_sys::Uint8Array::new(&buf);
                    let _ = msg_proxy.send_event(UserEvent::PtyOutput(tab_id, arr.to_vec()));
                }
            });
            ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
            let open_proxy = proxy.clone();
            let open_ws = ws.clone();
            let open_size = size.clone();
            let on_open = Closure::<dyn FnMut(Event)>::new(move |_| {
                let (c, r) = open_size.get();
                send_ws_resize(&open_ws, c, r);
                let _ = open_proxy.send_event(UserEvent::ExtensionWake);
            });
            ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
            let close_proxy = proxy.clone();
            let on_close = Closure::<dyn FnMut(Event)>::new(move |_| {
                let _ = close_proxy.send_event(UserEvent::PtyEof(tab_id));
            });
            ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
            let err_proxy = proxy.clone();
            let on_error = Closure::<dyn FnMut(Event)>::new(move |_| {
                let _ = err_proxy.send_event(UserEvent::PtyEof(tab_id));
            });
            ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));
            Backend::WebSocket(WebSocketPty {
                ws,
                size,
                _on_message: on_message,
                _on_open: on_open,
                _on_close: on_close,
                _on_error: on_error,
            })
        } else {
            let mut shell = VirtualShell::new(proxy, tab_id);
            if let Some(dir) = cwd {
                shell.cwd = dir.display().to_string();
            }
            let banner = format!(
                "\x1b[1;36mrsko\x1b[0m {} (WebGPU / wasm32)\r\nBuilt-in demo shell; type '\x1b[1mhelp\x1b[0m' for commands.\r\n{}",
                env!("CARGO_PKG_VERSION"),
                shell.prompt()
            );
            shell.send(banner.as_bytes());
            Backend::Virtual(shell)
        };
        Ok(Self {
            pid: None,
            cols,
            rows,
            backend,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn adopt(
        _fd: i32,
        _pid: Option<u32>,
        _cols: usize,
        _rows: usize,
        _pixel_width: usize,
        _pixel_height: usize,
        _tab_id: u64,
        _proxy: EventLoopProxy<UserEvent>,
    ) -> Result<Self> {
        anyhow::bail!("importing a transferred tab is not supported in the browser")
    }

    pub fn foreground_process_name(&self) -> Option<String> {
        None
    }

    pub fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        match &mut self.backend {
            Backend::WebSocket(ws) => ws
                .ws
                .send_with_u8_array(data)
                .map_err(|e| std::io::Error::other(format!("WebSocket send failed: {e:?}"))),
            Backend::Virtual(shell) => {
                let out = shell.feed(data);
                if !out.is_empty() {
                    shell.send(&out);
                }
                Ok(())
            }
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize, _pixel_width: usize, _pixel_height: usize) {
        self.cols = cols.max(1);
        self.rows = rows.max(1);
        if let Backend::WebSocket(ws) = &self.backend {
            ws.size.set((self.cols, self.rows));
            send_ws_resize(&ws.ws, self.cols, self.rows);
        }
    }

    pub fn shutdown(&mut self) {
        if let Backend::WebSocket(ws) = &self.backend {
            let _ = ws.ws.close();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.shutdown();
    }
}
