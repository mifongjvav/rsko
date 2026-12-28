//! rsko nested Wayland compositor/WM extension.
//!
//! Enables a minimal xdg-shell + wl_shm compositor rendered inside the active
//! terminal grid. Toggle it with the DCS sequence
//! `ESC P + rsko-wm;on ESC \` (also `off` / `toggle`).
//!
//! SPDX-License-Identifier: MPL-2.0

mod compositor;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rsko_ext::{
    export_extension, Extension, Host, KeyEvent, KeyKind, RenderInfo, IMAGE_FORMAT_RGBA8, MOD_ALT,
    MOD_CTRL, MOD_SHIFT, MOD_SUPER, MOUSE_BUTTON_LEFT,
};

use compositor::CompositorRuntime;
use compositor::{InputEvent, SharedState, WindowView, CLOSE_MARGIN, CLOSE_W};

const DCS_START: &[u8] = b"\x1bP+rsko-wm;";
const DCS_ST_MAX: usize = 2048;

fn mods_supported() -> u32 {
    MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_SUPER
}

// ---------------------------------------------------------------------------
// Streaming DCS filter for `ESC P + rsko-wm;<cmd> ESC \`
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum DcsState {
    Normal,
    /// Matched this many bytes of `DCS_START` at the end of the previous chunk.
    Prefix(usize),
    /// Inside a DCS payload; bytes accumulated so far.
    Payload(Vec<u8>),
}

#[derive(Debug)]
struct DcsFilter {
    state: DcsState,
}

impl Default for DcsFilter {
    fn default() -> Self {
        Self {
            state: DcsState::Normal,
        }
    }
}

impl DcsFilter {
    fn filter(&mut self, input: &[u8], out: &mut Vec<u8>, cmds: &mut Vec<String>) {
        let mut i = 0usize;
        while i < input.len() {
            match &mut self.state {
                DcsState::Normal => {
                    let b = input[i];
                    if b == 0x1b {
                        let rem = &input[i..];
                        if rem.starts_with(DCS_START) {
                            self.state = DcsState::Payload(Vec::new());
                            i += DCS_START.len();
                            continue;
                        }
                        if DCS_START.starts_with(rem) {
                            self.state = DcsState::Prefix(rem.len());
                            i = input.len();
                            continue;
                        }
                    }
                    out.push(b);
                    i += 1;
                }
                DcsState::Prefix(n) => {
                    let n_val = *n;
                    let need = &DCS_START[n_val..];
                    let avail = &input[i..];
                    if avail.starts_with(need) {
                        self.state = DcsState::Payload(Vec::new());
                        i += need.len();
                    } else if need.starts_with(avail) {
                        self.state = DcsState::Prefix(n_val + avail.len());
                        i = input.len();
                    } else {
                        // Mismatch after a sequence split across chunks. The
                        // previously dropped prefix bytes cannot be replayed.
                        self.state = DcsState::Normal;
                    }
                }
                DcsState::Payload(cmd) => {
                    let b = input[i];
                    i += 1;
                    if b == b'\\' && cmd.last() == Some(&0x1b) {
                        cmd.pop();
                        let text = String::from_utf8_lossy(cmd);
                        cmds.push(text.trim().to_string());
                        self.state = DcsState::Normal;
                        continue;
                    }
                    if cmd.len() < DCS_ST_MAX {
                        cmd.push(b);
                    } else {
                        // Runaway payload: abandon and resume normal scanning.
                        self.state = DcsState::Normal;
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Grid + uploads
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct GridRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Default for GridRect {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct UploadState {
    version: u64,
    ok: bool,
}

struct WaylandWm {
    host: Option<Host>,
    runtime: Option<CompositorRuntime>,
    shared: Arc<Mutex<SharedState>>,
    active: bool,
    base_name: String,
    nested_name: String,
    link_path: PathBuf,
    host_target: String,
    link_seq: u32,
    links_ready: bool,
    grid: GridRect,
    last_viewport: Option<(f32, f32, f32)>,
    uploads: HashMap<u64, UploadState>,
    pressed_buttons: HashSet<i32>,
    dcs: DcsFilter,
}

impl Default for WaylandWm {
    fn default() -> Self {
        Self {
            host: None,
            runtime: None,
            shared: Arc::new(Mutex::new(SharedState::default())),
            active: false,
            base_name: String::new(),
            nested_name: String::new(),
            link_path: PathBuf::new(),
            host_target: String::new(),
            link_seq: 0,
            links_ready: false,
            grid: GridRect::default(),
            last_viewport: None,
            uploads: HashMap::new(),
            pressed_buttons: HashSet::new(),
            dcs: DcsFilter::default(),
        }
    }
}

fn switch_symlink(
    link: &Path,
    base_name: &str,
    target: &str,
    seq: &mut u32,
) -> std::io::Result<()> {
    let dir = link.parent().unwrap_or_else(|| Path::new("."));
    *seq = seq.wrapping_add(1);
    let tmp = dir.join(format!("{base_name}.tmp-{}-{}", std::process::id(), *seq));
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    match fs::rename(&tmp, link) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn remove_if_exists(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_dir() {
            return;
        }
        let _ = fs::remove_file(path);
    }
}

impl WaylandWm {
    fn lock_shared(&self) -> std::sync::MutexGuard<'_, SharedState> {
        match self.shared.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn grid_pointer(&self, x: f32, y: f32) -> (f32, f32) {
        (x - self.grid.x, y - self.grid.y)
    }

    fn in_grid(&self, lx: f32, ly: f32) -> bool {
        lx >= 0.0 && ly >= 0.0 && lx < self.grid.w && ly < self.grid.h
    }

    fn window_at(&self, lx: f32, ly: f32) -> bool {
        self.lock_shared().window_at(lx, ly).is_some()
    }

    fn client_at(&self, lx: f32, ly: f32) -> bool {
        self.lock_shared().client_at(lx, ly).is_some()
    }

    fn focused_id(&self) -> u64 {
        self.lock_shared().focused_id
    }

    fn set_active(&mut self, host: &Host, active: bool) {
        if self.active == active {
            return;
        }
        if !self.links_ready {
            host.log_warn(
                "rsko-wayland-wm: not initialized (needs WAYLAND_DISPLAY and XDG_RUNTIME_DIR)",
            );
            return;
        }
        if active && self.runtime.is_none() {
            host.log_warn("rsko-wayland-wm: nested compositor is not running");
            return;
        }
        let target = if active {
            self.nested_name.as_str()
        } else {
            self.host_target.as_str()
        };
        if let Err(e) = switch_symlink(&self.link_path, &self.base_name, target, &mut self.link_seq)
        {
            host.log_warn(&format!(
                "rsko-wayland-wm: failed to switch WAYLAND_DISPLAY symlink: {e}"
            ));
            return;
        }
        self.active = active;
        if active {
            if let Some(rt) = &self.runtime {
                let (_, _, scale) = self.last_viewport.unwrap_or((1.0, 1.0, 1.0));
                rt.handle.set_viewport(self.grid.w, self.grid.h, scale);
            }
            host.log_info(&format!(
                "rsko-wayland-wm: on (WAYLAND_DISPLAY -> {})",
                self.nested_name
            ));
        } else {
            self.pressed_buttons.clear();
            host.log_info(&format!(
                "rsko-wayland-wm: off (WAYLAND_DISPLAY -> {})",
                self.host_target
            ));
        }
        if let Some(rt) = &self.runtime {
            rt.handle.set_active(active);
        }
        host.request_redraw();
    }

    fn handle_commands(&mut self, host: &Host, cmds: Vec<String>) {
        for cmd in cmds {
            match cmd.trim().to_ascii_lowercase().as_str() {
                "on" => self.set_active(host, true),
                "off" => self.set_active(host, false),
                "toggle" => {
                    let next = !self.active;
                    self.set_active(host, next);
                }
                "" => {}
                other => {
                    host.log_warn(&format!("rsko-wayland-wm: unknown DCS command '{other}'"));
                }
            }
        }
    }

    fn sync_uploads(&mut self, host: &Host, windows: &[WindowView]) {
        let mut present = HashSet::with_capacity(windows.len());
        for w in windows {
            present.insert(w.id);
            let known = self.uploads.get(&w.id).copied();
            if known.is_some_and(|u| u.version == w.buffer_version) {
                continue;
            }
            let ok = if w.pixel_width == 0 || w.pixel_height == 0 {
                false
            } else {
                let stride = w.pixel_width.saturating_mul(4);
                host.image_upload(
                    w.id,
                    w.pixel_width,
                    w.pixel_height,
                    stride,
                    &w.pixels,
                    IMAGE_FORMAT_RGBA8,
                )
            };
            if !ok {
                host.log_warn(&format!(
                    "rsko-wayland-wm: image upload failed for window {} ({}x{})",
                    w.id, w.pixel_width, w.pixel_height
                ));
            }
            self.uploads.insert(
                w.id,
                UploadState {
                    version: w.buffer_version,
                    ok,
                },
            );
        }
        let stale: Vec<u64> = self
            .uploads
            .keys()
            .filter(|id| !present.contains(id))
            .copied()
            .collect();
        for id in stale {
            host.image_remove(id);
            self.uploads.remove(&id);
        }
    }

    fn draw_windows(&mut self, host: &Host, info: &RenderInfo) {
        if !self.active || info.overview_open {
            return;
        }
        let (windows, focused, _shared_scale) = {
            let shared = self.lock_shared();
            (shared.windows.clone(), shared.focused_id, shared.ui_scale)
        };
        self.sync_uploads(host, &windows);
        let gx = info.grid_x;
        let gy = info.grid_y;
        let cell_w = info.cell_width.max(4.0);
        let cell_h = info.cell_height.max(4.0);
        for w in &windows {
            let px = gx + w.x;
            let py = gy + w.y;
            let scale = w.scale.max(0.5);
            let tb = w.titlebar_h();
            let is_focused = focused == w.id;
            if let Some(upload) = self.uploads.get(&w.id) {
                if upload.ok {
                    host.image_draw(w.id, px, py + tb, w.width.max(1.0), w.height.max(1.0), 1.0);
                }
            }
            // Window frame / titlebar.
            let border = if is_focused { 0x7b9cffe0 } else { 0x48536bc0 };
            let title_bg = if is_focused { 0x2a3346f2 } else { 0x1b202cf0 };
            let bw = (scale).max(1.0);
            host.draw_rect(px, py, w.width.max(2.0), tb, 6.0 * scale, title_bg);
            // Content border strips.
            host.draw_rect(px, py + tb, bw, w.height.max(1.0), 0.0, border);
            host.draw_rect(
                px + w.width - bw,
                py + tb,
                bw,
                w.height.max(1.0),
                0.0,
                border,
            );
            host.draw_rect(
                px,
                py + tb + w.height - bw,
                w.width.max(1.0),
                bw,
                0.0,
                border,
            );
            // Close button.
            let (cx, cy, cw, ch) = w.close_rect();
            host.draw_rect(gx + cx, gy + cy, cw, ch, 4.0 * scale, 0xe05a5acc);
            let glyph_x = gx + cx + cw * 0.5 - cell_w * 0.28;
            let glyph_y = gy + cy + ((ch - cell_h) * 0.5).max(0.0);
            host.draw_text(glyph_x, glyph_y, "×", 0xffffffff, true, false);
            // Title text, truncated to fit before the close button.
            let close_w = CLOSE_W * scale + CLOSE_MARGIN * scale * 2.0;
            let avail = (w.width - 16.0 * scale - close_w).max(0.0);
            let max_chars = (avail / cell_w).floor() as usize;
            if max_chars > 0 {
                let title = truncate_title(&w.title, max_chars);
                let tx = px + 8.0 * scale;
                let ty = py + ((tb - cell_h) * 0.5).max(0.0);
                host.draw_text(tx, ty, &title, 0xf2f5ffff, is_focused, false);
            }
        }
        if let Some(rt) = &self.runtime {
            rt.handle.frame_done();
        }
    }

    fn init_early(&mut self, host: &Host) {
        self.host = Some(*host);
        let runtime_dir = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(dir) if !dir.is_empty() => PathBuf::from(dir),
            _ => {
                host.log_warn("rsko-wayland-wm: XDG_RUNTIME_DIR is not set; plugin idle");
                return;
            }
        };
        let host_target = match std::env::var("WAYLAND_DISPLAY") {
            Ok(v) if !v.is_empty() => v,
            _ => {
                host.log_warn("rsko-wayland-wm: WAYLAND_DISPLAY is not set; plugin idle");
                return;
            }
        };
        let pid = std::process::id();
        let base = format!("rsko-wm-{pid}");
        let nested = format!("rsko-wm-{pid}-nest");
        let link = runtime_dir.join(&base);
        remove_if_exists(&link);
        let mut seq = 0u32;
        if let Err(e) = switch_symlink(&link, &base, &host_target, &mut seq) {
            host.log_warn(&format!(
                "rsko-wayland-wm: failed to create WAYLAND_DISPLAY symlink {}: {e}",
                link.display()
            ));
            return;
        }
        if !host.set_shell_env("WAYLAND_DISPLAY", &base) {
            host.log_warn("rsko-wayland-wm: host rejected set_shell_env");
            let _ = fs::remove_file(&link);
            return;
        }
        self.base_name = base;
        self.nested_name = nested;
        self.link_path = link;
        self.host_target = host_target;
        self.link_seq = seq;
        self.links_ready = true;
    }

    fn start(&mut self, host: &Host) {
        if !self.links_ready {
            return;
        }
        let viewport = (self.grid.w, self.grid.h);
        match compositor::spawn(&self.nested_name, *host, self.shared.clone(), viewport) {
            Ok(runtime) => {
                self.runtime = Some(runtime);
                host.log_info(&format!(
                    "rsko-wayland-wm: nested socket ready at $XDG_RUNTIME_DIR/{} (shell WAYLAND_DISPLAY={})",
                    self.nested_name, self.base_name
                ));
            }
            Err(e) => {
                host.log_warn(&format!("rsko-wayland-wm: {e}"));
            }
        }
    }

    fn shutdown(&mut self, host: &Host) {
        for id in self.uploads.keys().copied().collect::<Vec<_>>() {
            host.image_remove(id);
        }
        self.uploads.clear();
        self.runtime = None;
        self.active = false;
        self.pressed_buttons.clear();
        if self.links_ready {
            let _ = fs::remove_file(&self.link_path);
            self.links_ready = false;
        }
    }
}

fn truncate_title(title: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = title.chars().count();
    if count <= max_chars {
        return title.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = title.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

impl Extension for WaylandWm {
    fn on_early_init(&mut self, host: &Host) {
        self.init_early(host);
    }

    fn on_startup(&mut self, host: &Host) {
        self.start(host);
    }

    fn on_shutdown(&mut self, host: &Host) {
        self.shutdown(host);
    }

    fn on_frame(&mut self, _host: &Host, _now_seconds: f64) {}

    fn on_render(&mut self, host: &Host, info: &RenderInfo) {
        if info.overview_open {
            return;
        }
        let new_grid = GridRect {
            x: info.grid_x,
            y: info.grid_y,
            w: info.grid_width.max(1.0),
            h: info.grid_height.max(1.0),
        };
        let changed = (new_grid.x - self.grid.x).abs() > 0.5
            || (new_grid.y - self.grid.y).abs() > 0.5
            || (new_grid.w - self.grid.w).abs() > 0.5
            || (new_grid.h - self.grid.h).abs() > 0.5;
        if changed {
            self.grid = new_grid;
        }
        let scale = info.scale_factor.max(0.5);
        let vp = (self.grid.w, self.grid.h, scale);
        let vp_changed = self
            .last_viewport
            .map(|old| {
                (old.0 - vp.0).abs() > 0.5
                    || (old.1 - vp.1).abs() > 0.5
                    || (old.2 - vp.2).abs() > 0.01
            })
            .unwrap_or(true);
        if vp_changed {
            self.last_viewport = Some(vp);
            if let Some(rt) = &self.runtime {
                rt.handle.set_viewport(vp.0, vp.1, vp.2);
            }
        }
        self.draw_windows(host, info);
    }

    fn on_key(&mut self, _host: &Host, event: &KeyEvent<'_>) -> bool {
        if !self.active {
            return false;
        }
        let focused = self.focused_id();
        if focused == 0 {
            return false;
        }
        if event.kind == KeyKind::Repeat {
            // Wayland clients perform key repeat themselves using repeat_info.
            return true;
        }
        let pressed = event.kind == KeyKind::Press;
        if let Some(rt) = &self.runtime {
            rt.handle.send(InputEvent::Key {
                keycode: event.keycode,
                pressed,
                mods: event.mods & mods_supported(),
            });
        }
        true
    }

    fn on_mouse_move(&mut self, _host: &Host, x: f32, y: f32, mods: u32) -> bool {
        if !self.active {
            return false;
        }
        let (lx, ly) = self.grid_pointer(x, y);
        let inside = self.in_grid(lx, ly);
        let (grabbed, hit) = {
            let shared = self.lock_shared();
            (
                shared.pointer_grabbed,
                inside && shared.window_at(lx, ly).is_some(),
            )
        };
        if let Some(rt) = &self.runtime {
            let _ = mods;
            rt.handle.send(InputEvent::PointerMove { x: lx, y: ly });
        }
        grabbed || !self.pressed_buttons.is_empty() || hit
    }

    fn on_mouse_button(
        &mut self,
        _host: &Host,
        x: f32,
        y: f32,
        button: i32,
        pressed: bool,
        mods: u32,
    ) -> bool {
        if !self.active {
            return false;
        }
        let _ = MOUSE_BUTTON_LEFT;
        let (lx, ly) = self.grid_pointer(x, y);
        if pressed {
            let inside = self.in_grid(lx, ly);
            let hit = inside && self.window_at(lx, ly);
            if let Some(rt) = &self.runtime {
                let _ = mods;
                rt.handle.send(InputEvent::PointerButton {
                    x: lx,
                    y: ly,
                    button,
                    pressed: true,
                });
            }
            if hit {
                self.pressed_buttons.insert(button);
                true
            } else {
                false
            }
        } else {
            let had = self.pressed_buttons.remove(&button);
            if had {
                if let Some(rt) = &self.runtime {
                    let _ = mods;
                    rt.handle.send(InputEvent::PointerButton {
                        x: lx,
                        y: ly,
                        button,
                        pressed: false,
                    });
                }
            }
            had
        }
    }

    fn on_mouse_wheel(
        &mut self,
        _host: &Host,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        mods: u32,
    ) -> bool {
        if !self.active {
            return false;
        }
        let (lx, ly) = self.grid_pointer(x, y);
        let inside = self.in_grid(lx, ly);
        let consume = inside && (self.client_at(lx, ly) || self.window_at(lx, ly));
        if consume {
            if let Some(rt) = &self.runtime {
                let _ = mods;
                rt.handle.send(InputEvent::Wheel {
                    x: lx,
                    y: ly,
                    dx,
                    dy,
                });
            }
        }
        consume
    }

    fn on_pty_output(&mut self, host: &Host, _tab_id: u64, data: &mut [u8]) -> Option<usize> {
        if data.is_empty() {
            return Some(0);
        }
        let mut out = Vec::with_capacity(data.len());
        let mut cmds = Vec::new();
        self.dcs.filter(data, &mut out, &mut cmds);
        let new_len = out.len().min(data.len());
        data[..new_len].copy_from_slice(&out[..new_len]);
        if !cmds.is_empty() {
            self.handle_commands(host, cmds);
        }
        Some(new_len)
    }
}

export_extension!(WaylandWm, "wayland-wm");

#[cfg(test)]
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn run_chunks(chunks: &[&[u8]]) -> (Vec<u8>, Vec<String>) {
        let mut filter = DcsFilter::default();
        let mut out_all = Vec::new();
        let mut cmds = Vec::new();
        for chunk in chunks {
            let mut out = Vec::new();
            filter.filter(chunk, &mut out, &mut cmds);
            out_all.extend_from_slice(&out);
        }
        (out_all, cmds)
    }

    #[test]
    fn strips_complete_dcs_sequence() {
        let input = b"hello\x1bP+rsko-wm;on\x1b\\ world";
        let (out, cmds) = run_chunks(&[input]);
        assert_eq!(out, b"hello world");
        assert_eq!(cmds, vec!["on".to_string()]);
    }

    #[test]
    fn handles_toggle_and_multiple_sequences() {
        let input = b"\x1bP+rsko-wm;toggle\x1b\\A\x1bP+rsko-wm;off\x1b\\B";
        let (out, cmds) = run_chunks(&[input]);
        assert_eq!(out, b"AB");
        assert_eq!(cmds, vec!["toggle".to_string(), "off".to_string()]);
    }

    #[test]
    fn handles_sequence_split_across_chunks() {
        let parts: Vec<&[u8]> = vec![b"abc\x1bP+rsko", b"-wm;on\x1b", b"\\def"];
        let (out, cmds) = run_chunks(&parts);
        assert_eq!(out, b"abcdef");
        assert_eq!(cmds, vec!["on".to_string()]);
    }

    #[test]
    fn preserves_other_escape_sequences() {
        let input = b"\x1b[31mred\x1b[0m";
        let (out, cmds) = run_chunks(&[input]);
        assert_eq!(out, input);
        assert!(cmds.is_empty());
    }

    #[test]
    fn truncates_title_with_ellipsis() {
        assert_eq!(truncate_title("hello", 5), "hello");
        assert_eq!(truncate_title("hello", 4), "hel…");
        assert_eq!(truncate_title("hello", 1), "…");
    }
}

#[cfg(test)]
mod compositor_tests {
    use super::*;
    use rsko_ext::RskoHostApi;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
        wl_seat, wl_shm, wl_shm_pool, wl_surface,
    };
    use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle, WEnum};
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

    unsafe extern "C" fn dummy_log(
        _ctx: *mut std::ffi::c_void,
        _level: i32,
        _msg: *const std::ffi::c_char,
    ) {
    }
    unsafe extern "C" fn dummy_wake(_ctx: *mut std::ffi::c_void) {}

    pub(super) fn fake_host() -> Host {
        let api = Box::leak(Box::new(RskoHostApi {
            abi_version: rsko_ext::ABI_VERSION,
            struct_size: std::mem::size_of::<RskoHostApi>() as u32,
            ctx: std::ptr::null_mut(),
            log: Some(dummy_log),
            config_get: None,
            config_set: None,
            tab_count: None,
            active_tab_id: None,
            tab_id_at: None,
            tab_info: None,
            new_tab: None,
            close_tab: None,
            activate_tab: None,
            write_active_input: None,
            write_tab_input: None,
            set_window_title: None,
            request_redraw: None,
            copy_clipboard: None,
            draw_rect: None,
            draw_text: None,
            set_shell_env: None,
            wake: Some(dummy_wake),
            image_upload: None,
            image_remove: None,
            image_draw: None,
        }));
        unsafe { Host::from_raw(api as *const RskoHostApi) }
    }

    #[derive(Default)]
    struct ClientState {
        configured: Option<u32>,
        toplevel_configured: Vec<(i32, i32)>,
        close_received: bool,
        pointer_enters: usize,
        pointer_motions: usize,
        pointer_leaves: usize,
        pointer_buttons: Vec<WEnum<wl_pointer::ButtonState>>,
        keys: Vec<(u32, WEnum<wl_keyboard::KeyState>)>,
        modifiers: Vec<(u32, u32, u32, u32)>,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ClientState {
        fn event(
            _state: &mut Self,
            _proxy: &wl_registry::WlRegistry,
            _event: wl_registry::Event,
            _data: &GlobalListContents,
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(ClientState: ignore wl_compositor::WlCompositor);
    delegate_noop!(ClientState: ignore wl_shm::WlShm);
    delegate_noop!(ClientState: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(ClientState: ignore wl_seat::WlSeat);
    delegate_noop!(ClientState: ignore wl_surface::WlSurface);
    delegate_noop!(ClientState: ignore wl_buffer::WlBuffer);
    delegate_noop!(ClientState: ignore wl_callback::WlCallback);
    delegate_noop!(ClientState: ignore wl_output::WlOutput);

    impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
        fn event(
            _state: &mut Self,
            proxy: &xdg_wm_base::XdgWmBase,
            event: xdg_wm_base::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            if let xdg_wm_base::Event::Ping { serial } = event {
                proxy.pong(serial);
            }
        }
    }

    impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
        fn event(
            state: &mut Self,
            _proxy: &xdg_surface::XdgSurface,
            event: xdg_surface::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                state.configured = Some(serial);
            }
        }
    }

    impl Dispatch<xdg_toplevel::XdgToplevel, ()> for ClientState {
        fn event(
            state: &mut Self,
            _proxy: &xdg_toplevel::XdgToplevel,
            event: xdg_toplevel::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            match event {
                xdg_toplevel::Event::Configure { width, height, .. } => {
                    state.toplevel_configured.push((width, height));
                }
                xdg_toplevel::Event::Close => {
                    state.close_received = true;
                }
                _ => {}
            }
        }
    }

    impl Dispatch<wl_pointer::WlPointer, ()> for ClientState {
        fn event(
            state: &mut Self,
            _proxy: &wl_pointer::WlPointer,
            event: wl_pointer::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            match event {
                wl_pointer::Event::Enter { .. } => state.pointer_enters += 1,
                wl_pointer::Event::Leave { .. } => state.pointer_leaves += 1,
                wl_pointer::Event::Motion { .. } => state.pointer_motions += 1,
                wl_pointer::Event::Button { state: bstate, .. } => {
                    state.pointer_buttons.push(bstate)
                }
                _ => {}
            }
        }
    }

    impl Dispatch<wl_keyboard::WlKeyboard, ()> for ClientState {
        fn event(
            state: &mut Self,
            _proxy: &wl_keyboard::WlKeyboard,
            event: wl_keyboard::Event,
            _data: &(),
            _conn: &Connection,
            _qh: &QueueHandle<Self>,
        ) {
            match event {
                wl_keyboard::Event::Key {
                    key, state: kstate, ..
                } => state.keys.push((key, kstate)),
                wl_keyboard::Event::Modifiers {
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    group,
                    ..
                } => state
                    .modifiers
                    .push((mods_depressed, mods_latched, mods_locked, group)),
                _ => {}
            }
        }
    }

    fn wait_until<F: FnMut() -> bool>(mut f: F, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    fn create_shm_buffer(
        dir: &Path,
        name: &str,
        width: u32,
        height: u32,
        rgba: [u8; 4],
    ) -> std::fs::File {
        let path = dir.join(name);
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            // wl_shm ARGB8888 is premultiplied BGRA. Use opaque alpha so the
            // test also verifies the channel swap.
            buf.extend_from_slice(&[rgba[2], rgba[1], rgba[0], rgba[3]]);
        }
        use std::io::Write;
        file.write_all(&buf).unwrap();
        file.sync_all().unwrap();
        file
    }

    #[test]
    fn compositor_client_lifecycle_input_and_chrome() {
        let _env_guard = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let runtime_dir = std::env::temp_dir().join(format!(
            "rsko-wm-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&runtime_dir).unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
        let socket_name = format!("rsko-wm-test-{}", std::process::id());
        let host = fake_host();
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let runtime =
            compositor::spawn(&socket_name, host, shared.clone(), (800.0, 600.0)).unwrap();
        runtime.handle.set_viewport(800.0, 600.0, 1.0);
        runtime.handle.set_active(true);

        let stream = UnixStream::connect(runtime_dir.join(&socket_name)).unwrap();
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<ClientState>(&conn).unwrap();
        let qh = queue.handle();
        let compositor = globals
            .bind::<wl_compositor::WlCompositor, _, _>(&qh, 4..=4, ())
            .unwrap();
        let shm = globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()).unwrap();
        let wm_base = globals
            .bind::<xdg_wm_base::XdgWmBase, _, _>(&qh, 1..=2, ())
            .unwrap();
        let seat = globals
            .bind::<wl_seat::WlSeat, _, _>(&qh, 1..=5, ())
            .unwrap();
        let _output = globals
            .bind::<wl_output::WlOutput, _, _>(&qh, 4..=4, ())
            .unwrap();
        let pointer = seat.get_pointer(&qh, ());
        let keyboard = seat.get_keyboard(&qh, ());
        let mut state = ClientState::default();
        queue.roundtrip(&mut state).unwrap();
        assert!(state.pointer_enters == 0);

        let surface = compositor.create_surface(&qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        toplevel.set_title("Test Window".to_string());
        surface.commit();
        queue.roundtrip(&mut state).unwrap();
        let serial = state.configured.expect("xdg configure not received");
        xdg_surface.ack_configure(serial);

        let (w, h) = (160u32, 120u32);
        let file = create_shm_buffer(&runtime_dir, "buf1", w, h, [10, 20, 30, 255]);
        let pool = shm.create_pool(file.as_fd(), (w * h * 4) as i32, &qh, ());
        let buffer = pool.create_buffer(
            0,
            w as i32,
            h as i32,
            (w * 4) as i32,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        );
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, w as i32, h as i32);
        surface.commit();
        queue.roundtrip(&mut state).unwrap();

        wait_until(
            || {
                let s = shared.lock().unwrap();
                s.windows.len() == 1 && s.windows[0].width == 160.0 && s.windows[0].height == 120.0
            },
            "window publish",
        );
        let win = {
            let s = shared.lock().unwrap();
            s.windows[0].clone()
        };
        assert_eq!(win.title, "Test Window");
        assert_eq!(win.pixel_width, 160);
        assert_eq!(win.pixel_height, 120);
        assert_eq!(&win.pixels[0..4], &[10, 20, 30, 255]);
        let tb = win.titlebar_h();
        assert!(tb > 20.0);

        // Pointer motion + click inside client content -> pointer focus, button
        // events, and keyboard focus.
        runtime.handle.send(InputEvent::PointerMove {
            x: win.x + 30.0,
            y: win.y + tb + 30.0,
        });
        runtime.handle.send(InputEvent::PointerButton {
            x: win.x + 30.0,
            y: win.y + tb + 30.0,
            button: 0,
            pressed: true,
        });
        queue.roundtrip(&mut state).unwrap();
        wait_until(
            || {
                let s = shared.lock().unwrap();
                s.focused_id == win.id
            },
            "focus on click",
        );
        runtime.handle.send(InputEvent::PointerButton {
            x: win.x + 30.0,
            y: win.y + tb + 30.0,
            button: 0,
            pressed: false,
        });
        queue.roundtrip(&mut state).unwrap();
        assert!(state.pointer_enters >= 1, "pointer enter missing");
        assert!(state.pointer_motions >= 1, "pointer motion missing");
        assert_eq!(state.pointer_buttons.len(), 2);
        assert_eq!(
            state.pointer_buttons[0],
            WEnum::Value(wl_pointer::ButtonState::Pressed)
        );
        assert_eq!(
            state.pointer_buttons[1],
            WEnum::Value(wl_pointer::ButtonState::Released)
        );

        // Keyboard event keycode is evdev + 8 on the wire.
        runtime.handle.send(InputEvent::Key {
            keycode: 30,
            pressed: true,
            mods: 0,
        });
        queue.roundtrip(&mut state).unwrap();
        runtime.handle.send(InputEvent::Key {
            keycode: 30,
            pressed: false,
            mods: 0,
        });
        queue.roundtrip(&mut state).unwrap();
        let pressed = state
            .keys
            .iter()
            .find(|(k, st)| *k == 38 && *st == WEnum::Value(wl_keyboard::KeyState::Pressed));
        let released = state
            .keys
            .iter()
            .find(|(k, st)| *k == 38 && *st == WEnum::Value(wl_keyboard::KeyState::Released));
        assert!(
            pressed.is_some(),
            "pressed key event missing: {:?}",
            state.keys
        );
        assert!(
            released.is_some(),
            "released key event missing: {:?}",
            state.keys
        );

        // Titlebar drag moves the window.
        let (sx, sy) = (win.x + 30.0, win.y + tb * 0.5);
        runtime
            .handle
            .send(InputEvent::PointerMove { x: sx, y: sy });
        runtime.handle.send(InputEvent::PointerButton {
            x: sx,
            y: sy,
            button: 0,
            pressed: true,
        });
        wait_until(
            || shared.lock().unwrap().pointer_grabbed,
            "titlebar drag start",
        );
        runtime.handle.send(InputEvent::PointerMove {
            x: sx + 40.0,
            y: sy + 25.0,
        });
        wait_until(
            || {
                let s = shared.lock().unwrap();
                s.windows[0].x > win.x + 39.0 && s.windows[0].y > win.y + 24.0
            },
            "window moved",
        );
        runtime.handle.send(InputEvent::PointerButton {
            x: sx + 40.0,
            y: sy + 25.0,
            button: 0,
            pressed: false,
        });
        wait_until(
            || !shared.lock().unwrap().pointer_grabbed,
            "titlebar drag end",
        );
        let moved = shared.lock().unwrap().windows[0].clone();
        assert!((moved.x - (win.x + 40.0)).abs() < 1.0);
        assert!((moved.y - (win.y + 25.0)).abs() < 1.0);

        // Edge resize from the bottom-right frame margin sends a configure
        // request; the client responds with a resized buffer.
        let full_h = moved.height + tb;
        let rx = moved.x + moved.width + 2.0;
        let ry = moved.y + full_h + 2.0;
        runtime
            .handle
            .send(InputEvent::PointerMove { x: rx, y: ry });
        runtime.handle.send(InputEvent::PointerButton {
            x: rx,
            y: ry,
            button: 0,
            pressed: true,
        });
        wait_until(
            || shared.lock().unwrap().pointer_grabbed,
            "resize drag start",
        );
        runtime.handle.send(InputEvent::PointerMove {
            x: rx + 20.0,
            y: ry + 10.0,
        });
        wait_until(
            || {
                let s = shared.lock().unwrap();
                let w = &s.windows[0];
                (w.width - (moved.width + 20.0)).abs() < 1.0
                    && (w.height - (moved.height + 10.0)).abs() < 1.0
            },
            "resize dimensions updated",
        );
        runtime.handle.send(InputEvent::PointerButton {
            x: rx + 20.0,
            y: ry + 10.0,
            button: 0,
            pressed: false,
        });
        wait_until(
            || !shared.lock().unwrap().pointer_grabbed,
            "resize drag end",
        );
        queue.roundtrip(&mut state).unwrap();
        assert!(
            state
                .toplevel_configured
                .iter()
                .any(|&(cw, ch)| cw == 180 && ch == 130),
            "resize configure missing: {:?}",
            state.toplevel_configured
        );
        let ack = state.configured.expect("xdg configure serial for resize");
        xdg_surface.ack_configure(ack);
        let (w2, h2) = (180u32, 130u32);
        let file2 = create_shm_buffer(&runtime_dir, "buf2", w2, h2, [200, 100, 50, 255]);
        let pool2 = shm.create_pool(file2.as_fd(), (w2 * h2 * 4) as i32, &qh, ());
        let buffer2 = pool2.create_buffer(
            0,
            w2 as i32,
            h2 as i32,
            (w2 * 4) as i32,
            wl_shm::Format::Argb8888,
            &qh,
            (),
        );
        surface.attach(Some(&buffer2), 0, 0);
        surface.damage(0, 0, w2 as i32, h2 as i32);
        surface.commit();
        queue.roundtrip(&mut state).unwrap();
        wait_until(
            || {
                let s = shared.lock().unwrap();
                s.windows.first().is_some_and(|w| {
                    w.buffer_version > 1
                        && w.width == 180.0
                        && w.height == 130.0
                        && w.pixels.get(0..4) == Some(&[200, 100, 50, 255][..])
                })
            },
            "resized buffer published",
        );
        let moved = shared.lock().unwrap().windows[0].clone();

        // Clicking the close button sends xdg_toplevel.close.
        let (cx, cy, cw, ch) = moved.close_rect();
        runtime.handle.send(InputEvent::PointerButton {
            x: cx + cw * 0.5,
            y: cy + ch * 0.5,
            button: 0,
            pressed: true,
        });
        runtime.handle.send(InputEvent::PointerButton {
            x: cx + cw * 0.5,
            y: cy + ch * 0.5,
            button: 0,
            pressed: false,
        });
        queue.roundtrip(&mut state).unwrap();
        wait_until(|| state.close_received, "close event");
        // Client closes its window -> compositor drops the shared window.
        toplevel.destroy();
        xdg_surface.destroy();
        surface.destroy();
        buffer2.destroy();
        pool2.destroy();
        buffer.destroy();
        pool.destroy();
        pointer.release();
        keyboard.release();
        conn.flush().unwrap();
        wait_until(
            || shared.lock().unwrap().windows.is_empty(),
            "window removed after close",
        );
        drop(runtime);
        let _ = fs::remove_dir_all(&runtime_dir);
        match old_xdg {
            Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
    }
}

#[cfg(test)]
mod plugin_tests {
    use super::*;
    use rsko_ext::RskoHostApi;
    use std::ffi::{c_char, c_void, CStr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct TestHost {
        env: Mutex<Vec<(String, String)>>,
        logs: Mutex<Vec<String>>,
        redraws: AtomicUsize,
        uploads: Mutex<Vec<(u64, u32, u32, u32, Vec<u8>)>>,
        removed: Mutex<Vec<u64>>,
        rects: Mutex<Vec<(f32, f32, f32, f32)>>,
        texts: Mutex<Vec<String>>,
        draws: Mutex<Vec<(u64, f32, f32, f32, f32)>>,
    }

    impl TestHost {
        fn new() -> &'static Self {
            Box::leak(Box::new(Self::default()))
        }
    }

    unsafe fn host_ref<'a>(ctx: *mut c_void) -> &'a TestHost {
        &*(ctx as *const TestHost)
    }

    unsafe extern "C" fn t_log(ctx: *mut c_void, _level: i32, msg: *const c_char) {
        if msg.is_null() {
            return;
        }
        let msg = CStr::from_ptr(msg).to_string_lossy().into_owned();
        host_ref(ctx).logs.lock().unwrap().push(msg);
    }

    unsafe extern "C" fn t_set_env(
        ctx: *mut c_void,
        key: *const c_char,
        value: *const c_char,
    ) -> i32 {
        if key.is_null() || value.is_null() {
            return 0;
        }
        let k = CStr::from_ptr(key).to_string_lossy().into_owned();
        let v = CStr::from_ptr(value).to_string_lossy().into_owned();
        let host = host_ref(ctx);
        let mut env = host.env.lock().unwrap();
        if let Some(slot) = env.iter_mut().find(|(ek, _)| *ek == k) {
            slot.1 = v;
        } else {
            env.push((k, v));
        }
        1
    }

    unsafe extern "C" fn t_wake(ctx: *mut c_void) {
        let _ = host_ref(ctx);
    }

    unsafe extern "C" fn t_redraw(ctx: *mut c_void) {
        host_ref(ctx).redraws.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "C" fn t_upload(
        ctx: *mut c_void,
        id: u64,
        width: u32,
        height: u32,
        stride: u32,
        pixels: *const u8,
        _format: i32,
    ) -> i32 {
        if pixels.is_null() {
            return 0;
        }
        let len = stride as usize * height as usize;
        let data = std::slice::from_raw_parts(pixels, len).to_vec();
        host_ref(ctx)
            .uploads
            .lock()
            .unwrap()
            .push((id, width, height, stride, data));
        1
    }

    unsafe extern "C" fn t_remove(ctx: *mut c_void, id: u64) {
        host_ref(ctx).removed.lock().unwrap().push(id);
    }

    unsafe extern "C" fn t_draw_image(
        ctx: *mut c_void,
        id: u64,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        _alpha: f32,
    ) -> i32 {
        host_ref(ctx).draws.lock().unwrap().push((id, x, y, w, h));
        1
    }

    unsafe extern "C" fn t_rect(
        ctx: *mut c_void,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        _radius: f32,
        _rgba: u32,
    ) {
        host_ref(ctx).rects.lock().unwrap().push((x, y, w, h));
    }

    unsafe extern "C" fn t_text(
        ctx: *mut c_void,
        _x: f32,
        _y: f32,
        text: *const c_char,
        _rgba: u32,
        _bold: i32,
        _italic: i32,
    ) {
        if text.is_null() {
            return;
        }
        let s = CStr::from_ptr(text).to_string_lossy().into_owned();
        host_ref(ctx).texts.lock().unwrap().push(s);
    }

    fn test_host() -> (&'static TestHost, Host) {
        let ctx = TestHost::new();
        let ctx_ptr = ctx as *const TestHost as *mut c_void;
        let api = Box::leak(Box::new(RskoHostApi {
            abi_version: rsko_ext::ABI_VERSION,
            struct_size: std::mem::size_of::<RskoHostApi>() as u32,
            ctx: ctx_ptr,
            log: Some(t_log),
            config_get: None,
            config_set: None,
            tab_count: None,
            active_tab_id: None,
            tab_id_at: None,
            tab_info: None,
            new_tab: None,
            close_tab: None,
            activate_tab: None,
            write_active_input: None,
            write_tab_input: None,
            set_window_title: None,
            request_redraw: Some(t_redraw),
            copy_clipboard: None,
            draw_rect: Some(t_rect),
            draw_text: Some(t_text),
            set_shell_env: Some(t_set_env),
            wake: Some(t_wake),
            image_upload: Some(t_upload),
            image_remove: Some(t_remove),
            image_draw: Some(t_draw_image),
        }));
        let host = unsafe { Host::from_raw(api as *const RskoHostApi) };
        (ctx, host)
    }

    #[test]
    fn plugin_dcs_symlink_render_and_shutdown() {
        let _env_guard = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let old_wl = std::env::var_os("WAYLAND_DISPLAY");
        let runtime_dir = std::env::temp_dir().join(format!(
            "rsko-wm-plugin-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&runtime_dir).unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
        std::env::set_var("WAYLAND_DISPLAY", "host-wayland-1");

        let (calls, host) = test_host();

        let mut wm = WaylandWm::default();
        wm.on_early_init(&host);
        let base = format!("rsko-wm-{}", std::process::id());
        let nested = format!("{base}-nest");
        let link = runtime_dir.join(&base);
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("host-wayland-1")
        );
        {
            let env = calls.env.lock().unwrap();
            assert!(env
                .iter()
                .any(|(k, v)| k == "WAYLAND_DISPLAY" && v == &base));
        }

        wm.on_startup(&host);
        assert!(runtime_dir.join(&nested).exists());

        // DCS on strips the sequence in place.
        let mut data = b"hello\x1bP+rsko-wm;on\x1b\\world".to_vec();
        let n = wm.on_pty_output(&host, 1, &mut data).unwrap();
        assert_eq!(&data[..n], b"helloworld");
        assert!(wm.active);
        assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from(&nested));

        // Split DCS toggle across chunks returns symlink to the host.
        let mut c1 = b"x\x1bP+rsko-wm;tog".to_vec();
        let n1 = wm.on_pty_output(&host, 1, &mut c1).unwrap();
        assert_eq!(&c1[..n1], b"x");
        let mut c2 = b"gle\x1b\\y".to_vec();
        let n2 = wm.on_pty_output(&host, 1, &mut c2).unwrap();
        assert_eq!(&c2[..n2], b"y");
        assert!(!wm.active);
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("host-wayland-1")
        );

        // Re-enable and verify render uploads/titlebar/chrome commands.
        let mut on = b"\x1bP+rsko-wm;on\x1b\\".to_vec();
        wm.on_pty_output(&host, 1, &mut on).unwrap();
        assert!(wm.active);
        {
            let mut sh = wm.lock_shared();
            sh.windows.push(WindowView {
                id: 42,
                title: "Demo".into(),
                x: 10.0,
                y: 20.0,
                width: 160.0,
                height: 100.0,
                scale: 1.0,
                buffer_version: 1,
                pixels: Arc::new(vec![
                    1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255,
                ]),
                pixel_width: 2,
                pixel_height: 2,
            });
            sh.focused_id = 42;
            sh.ui_scale = 1.0;
        }
        let info = RenderInfo {
            width: 900,
            height: 700,
            cell_width: 9.0,
            cell_height: 18.0,
            scale_factor: 1.0,
            overview_open: false,
            active_tab_id: 1,
            grid_x: 12.0,
            grid_y: 34.0,
            grid_width: 800.0,
            grid_height: 600.0,
        };
        wm.on_render(&host, &info);
        let uploads = calls.uploads.lock().unwrap();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].0, 42);
        assert_eq!(uploads[0].1, 2);
        assert_eq!(uploads[0].2, 2);
        assert_eq!(uploads[0].3, 8);
        assert_eq!(uploads[0].4.len(), 16);
        drop(uploads);
        let draws = calls.draws.lock().unwrap();
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0].0, 42);
        assert!((draws[0].1 - 22.0).abs() < 0.01);
        assert!((draws[0].2 - (34.0 + 20.0 + 26.0)).abs() < 0.01);
        drop(draws);
        assert!(!calls.rects.lock().unwrap().is_empty());
        assert!(calls
            .texts
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.contains("Demo")));
        assert!(calls.redraws.load(Ordering::Relaxed) >= 1);
        // Second render with unchanged buffer must not re-upload.
        wm.on_render(&host, &info);
        assert_eq!(calls.uploads.lock().unwrap().len(), 1);

        wm.on_shutdown(&host);
        assert!(!link.exists());
        assert!(calls.removed.lock().unwrap().contains(&42));
        assert!(!runtime_dir.join(&nested).exists());
        let _ = fs::remove_dir_all(&runtime_dir);
        match old_xdg {
            Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
        match old_wl {
            Some(v) => std::env::set_var("WAYLAND_DISPLAY", v),
            None => std::env::remove_var("WAYLAND_DISPLAY"),
        }
    }
}

#[cfg(test)]
mod real_client_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct KillOnDrop(Child);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn foot_smoke_if_installed() {
        if Command::new("foot")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| !s.success())
            .unwrap_or(true)
        {
            return;
        }
        let _env_guard = crate::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let runtime_dir = std::env::temp_dir().join(format!(
            "rsko-wm-foot-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&runtime_dir).unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
        let socket_name = format!("rsko-wm-foot-{}", std::process::id());
        let host = super::compositor_tests::fake_host();
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let runtime =
            compositor::spawn(&socket_name, host, shared.clone(), (800.0, 600.0)).unwrap();
        runtime.handle.set_viewport(800.0, 600.0, 1.0);
        runtime.handle.set_active(true);
        let _child = KillOnDrop(
            Command::new("foot")
                .args([
                    "-c",
                    "/dev/null",
                    "-T",
                    "FootSmoke",
                    "-a",
                    "foot-smoke",
                    "-w",
                    "400x300",
                    "-D",
                    "/tmp",
                ])
                .env("WAYLAND_DISPLAY", &socket_name)
                .env("XDG_RUNTIME_DIR", &runtime_dir)
                .env("XDG_CONFIG_HOME", runtime_dir.join("cfg"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            {
                let s = shared.lock().unwrap();
                if !s.windows.is_empty() {
                    let w = &s.windows[0];
                    assert!(!w.title.is_empty());
                    assert!(w.width >= 80.0 && w.height >= 50.0);
                    assert!(w.pixel_width > 0 && w.pixel_height > 0);
                    break;
                }
            }
            if Instant::now() >= deadline {
                panic!("foot did not map a window");
            }
            // Drive frame callbacks a bit.
            runtime.handle.frame_done();
            std::thread::sleep(Duration::from_millis(20));
        }
        runtime.handle.frame_done();
        drop(runtime);
        let _ = fs::remove_dir_all(&runtime_dir);
        match old_xdg {
            Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
    }
}
