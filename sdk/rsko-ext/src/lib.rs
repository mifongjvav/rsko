//! Rust SDK for writing rsko extensions.
//!
//! Extensions are dynamic libraries (Rust `cdylib`, C ABI) loaded in-process
//! by rsko. Implement [`Extension`] for your type and call
//! [`export_extension!`] to export the `rsko_extension_entry` symbol.
//!
//! ```ignore
//! use rsko_ext::{export_extension, Extension, Host, KeyEvent};
//!
//! #[derive(Default)]
//! struct MyExtension;
//!
//! impl Extension for MyExtension {
//!     fn on_startup(&mut self, host: &Host) {
//!         host.log_info("my-extension loaded");
//!         let _ = host.config_set("window.title", "\"rsko + ext\"");
//!     }
//!
//!     fn on_key(&mut self, _host: &Host, event: &KeyEvent<'_>) -> bool {
//!         event.kind != KeyKind::Release
//!             && event.mods == (MOD_CTRL | MOD_SHIFT)
//!             && event.key.eq_ignore_ascii_case("F5")
//!     }
//! }
//!
//! export_extension!(MyExtension, "my-extension");
//! ```
//!
//! SPDX-License-Identifier: MPL-2.0

use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

/// Must match the host's `RSKO_EXT_ABI_VERSION`.
pub const ABI_VERSION: u32 = 2;

/// Modifier bit flags for [`KeyEvent::mods`].
pub const MOD_SHIFT: u32 = 1 << 0;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_SUPER: u32 = 1 << 3;

/// Log levels accepted by [`Host::log`].
pub const LOG_TRACE: i32 = 0;
pub const LOG_DEBUG: i32 = 1;
pub const LOG_INFO: i32 = 2;
pub const LOG_WARN: i32 = 3;
pub const LOG_ERROR: i32 = 4;

/// Mouse button identifiers passed to [`Extension::on_mouse_button`].
pub const MOUSE_BUTTON_LEFT: i32 = 0;
pub const MOUSE_BUTTON_MIDDLE: i32 = 1;
pub const MOUSE_BUTTON_RIGHT: i32 = 2;
pub const MOUSE_BUTTON_BACK: i32 = 3;
pub const MOUSE_BUTTON_FORWARD: i32 = 4;
pub const MOUSE_BUTTON_OTHER: i32 = 5;

/// Pixel format identifiers for [`Host::image_upload`].
pub const IMAGE_FORMAT_RGBA8: i32 = 0;
pub const IMAGE_FORMAT_BGRA8: i32 = 1;

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Press = 0,
    Repeat = 1,
    Release = 2,
}

impl KeyKind {
    #[doc(hidden)]
    pub fn from_raw(value: i32) -> Self {
        match value {
            0 => Self::Press,
            1 => Self::Repeat,
            _ => Self::Release,
        }
    }
}

/// Raw host API table passed to `rsko_extension_entry`. Do not construct or
/// mutate this; use [`Host`] instead.
#[repr(C)]
pub struct RskoHostApi {
    pub abi_version: u32,
    pub struct_size: u32,
    pub ctx: *mut c_void,
    pub log: Option<unsafe extern "C" fn(*mut c_void, i32, *const c_char)>,
    pub config_get:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, usize) -> usize>,
    pub config_set: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32>,
    pub tab_count: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub active_tab_id: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    pub tab_id_at: Option<unsafe extern "C" fn(*mut c_void, u32) -> u64>,
    pub tab_info:
        Option<unsafe extern "C" fn(*mut c_void, u64, *const c_char, *mut c_char, usize) -> usize>,
    pub new_tab: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
    pub close_tab: Option<unsafe extern "C" fn(*mut c_void, u64) -> i32>,
    pub activate_tab: Option<unsafe extern "C" fn(*mut c_void, u64) -> i32>,
    pub write_active_input: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize) -> usize>,
    pub write_tab_input: Option<unsafe extern "C" fn(*mut c_void, u64, *const u8, usize) -> usize>,
    pub set_window_title: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> i32>,
    pub request_redraw: Option<unsafe extern "C" fn(*mut c_void)>,
    pub copy_clipboard: Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> i32>,
    pub draw_rect: Option<unsafe extern "C" fn(*mut c_void, f32, f32, f32, f32, f32, u32)>,
    pub draw_text:
        Option<unsafe extern "C" fn(*mut c_void, f32, f32, *const c_char, u32, i32, i32)>,
    pub set_shell_env:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32>,
    pub wake: Option<unsafe extern "C" fn(*mut c_void)>,
    pub image_upload:
        Option<unsafe extern "C" fn(*mut c_void, u64, u32, u32, u32, *const u8, i32) -> i32>,
    pub image_remove: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub image_draw: Option<unsafe extern "C" fn(*mut c_void, u64, f32, f32, f32, f32, f32) -> i32>,
}

#[repr(C)]
pub struct RskoKeyEvent {
    pub struct_size: u32,
    pub mods: u32,
    pub kind: i32,
    pub keypad: i32,
    pub key: *const c_char,
    pub text: *const c_char,
    pub keycode: u32,
}

#[repr(C)]
pub struct RskoRenderInfo {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub cell_width: f32,
    pub cell_height: f32,
    pub scale_factor: f32,
    pub overview_open: i32,
    pub active_tab_id: u64,
    pub grid_x: f32,
    pub grid_y: f32,
    pub grid_width: f32,
    pub grid_height: f32,
}

/// Callback table returned by an extension.
#[repr(C)]
pub struct RskoExtensionHooks {
    pub struct_size: u32,
    pub user_data: *mut c_void,
    pub on_startup: Option<unsafe extern "C" fn(*mut c_void)>,
    pub on_shutdown: Option<unsafe extern "C" fn(*mut c_void)>,
    pub on_config_loaded: Option<unsafe extern "C" fn(*mut c_void)>,
    pub on_frame: Option<unsafe extern "C" fn(*mut c_void, f64)>,
    pub on_render: Option<unsafe extern "C" fn(*mut c_void, *const RskoRenderInfo)>,
    pub on_key: Option<unsafe extern "C" fn(*mut c_void, *const RskoKeyEvent) -> i32>,
    pub on_pty_output:
        Option<unsafe extern "C" fn(*mut c_void, u64, *mut u8, *mut usize, usize) -> i32>,
    pub on_tab_created: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub on_tab_closed: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub on_tab_activated: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub on_title_changed: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_char)>,
    pub on_cwd_changed: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_char)>,
    pub on_early_init: Option<unsafe extern "C" fn(*mut c_void)>,
    pub on_mouse_move: Option<unsafe extern "C" fn(*mut c_void, f32, f32, u32) -> i32>,
    pub on_mouse_button: Option<unsafe extern "C" fn(*mut c_void, f32, f32, i32, i32, u32) -> i32>,
    pub on_mouse_wheel: Option<unsafe extern "C" fn(*mut c_void, f32, f32, f32, f32, u32) -> i32>,
}

// Hook/info descriptors are immutable static tables; raw pointers inside are
// only passed back to the extension on the main thread.
unsafe impl Sync for RskoExtensionHooks {}
unsafe impl Sync for RskoExtensionInfo {}

/// Entry descriptor returned by `rsko_extension_entry`.
#[repr(C)]
pub struct RskoExtensionInfo {
    pub abi_version: u32,
    pub name: *const c_char,
    pub hooks: *const RskoExtensionHooks,
}

/// Header shared by every extension callback.
#[derive(Clone, Copy)]
pub struct Host {
    raw: *const RskoHostApi,
}

// The host API table is immutable and valid for the whole process lifetime.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

impl Host {
    #[doc(hidden)]
    pub unsafe fn from_raw(raw: *const RskoHostApi) -> Self {
        Self { raw }
    }

    unsafe fn api(&self) -> Option<&RskoHostApi> {
        self.raw.as_ref()
    }

    pub fn api_version(&self) -> u32 {
        unsafe { self.api().map(|a| a.abi_version).unwrap_or(0) }
    }

    pub fn log(&self, level: i32, message: &str) {
        let text = CString::new(message.replace('\0', " ")).unwrap_or_default();
        unsafe {
            if let Some(api) = self.api() {
                if let Some(log) = api.log {
                    log(api.ctx, level, text.as_ptr());
                }
            }
        }
    }

    pub fn log_info(&self, message: &str) {
        self.log(LOG_INFO, message);
    }
    pub fn log_warn(&self, message: &str) {
        self.log(LOG_WARN, message);
    }
    pub fn log_error(&self, message: &str) {
        self.log(LOG_ERROR, message);
    }

    /// Read a dotted config key (e.g. `"window.title"`, `"font.size"`).
    pub fn config_get(&self, key: &str) -> Option<String> {
        let key = CString::new(key).ok()?;
        unsafe {
            let api = self.api()?;
            let get = api.config_get?;
            let needed = get(api.ctx, key.as_ptr(), std::ptr::null_mut(), 0);
            if needed == usize::MAX {
                return None;
            }
            let mut buf = vec![0u8; needed + 1];
            let written = get(
                api.ctx,
                key.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
            );
            if written == usize::MAX {
                return None;
            }
            buf.truncate(written.min(buf.len().saturating_sub(1)));
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
    }

    /// Set a dotted config key to a TOML value (or a plain string when the
    /// text is not valid TOML, e.g. `"#ff0000"` or `"New title"`).
    pub fn config_set(&self, key: &str, value_toml: &str) -> bool {
        let Ok(key) = CString::new(key) else {
            return false;
        };
        let Ok(value) = CString::new(value_toml) else {
            return false;
        };
        unsafe {
            let Some(api) = self.api() else { return false };
            let Some(set) = api.config_set else {
                return false;
            };
            set(api.ctx, key.as_ptr(), value.as_ptr()) != 0
        }
    }

    pub fn tab_count(&self) -> u32 {
        unsafe {
            self.api()
                .and_then(|a| a.tab_count.map(|f| f(a.ctx)))
                .unwrap_or(0)
        }
    }

    pub fn active_tab_id(&self) -> u64 {
        unsafe {
            self.api()
                .and_then(|a| a.active_tab_id.map(|f| f(a.ctx)))
                .unwrap_or(0)
        }
    }

    /// Tab id at `index` in overview order, or `0` if out of range.
    pub fn tab_id_at(&self, index: u32) -> u64 {
        unsafe {
            self.api()
                .and_then(|a| a.tab_id_at.map(|f| f(a.ctx, index)))
                .unwrap_or(0)
        }
    }

    /// Query tab metadata: `"title"`, `"cwd"`, `"cols"`, `"rows"`, `"alt"`,
    /// `"active"`, `"cursor_row"`, `"cursor_col"`, `"history"`.
    pub fn tab_info(&self, tab_id: u64, field: &str) -> Option<String> {
        let field = CString::new(field).ok()?;
        unsafe {
            let api = self.api()?;
            let info = api.tab_info?;
            let needed = info(api.ctx, tab_id, field.as_ptr(), std::ptr::null_mut(), 0);
            if needed == usize::MAX {
                return None;
            }
            let mut buf = vec![0u8; needed + 1];
            let written = info(
                api.ctx,
                tab_id,
                field.as_ptr(),
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
            );
            if written == usize::MAX {
                return None;
            }
            buf.truncate(written.min(buf.len().saturating_sub(1)));
            Some(String::from_utf8_lossy(&buf).into_owned())
        }
    }

    /// Create and activate a new tab. Returns its id (0 on failure).
    pub fn new_tab(&self) -> u64 {
        unsafe {
            self.api()
                .and_then(|a| a.new_tab.map(|f| f(a.ctx)))
                .unwrap_or(0)
        }
    }

    pub fn close_tab(&self, tab_id: u64) -> bool {
        unsafe {
            self.api()
                .and_then(|a| a.close_tab.map(|f| f(a.ctx, tab_id)))
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    pub fn activate_tab(&self, tab_id: u64) -> bool {
        unsafe {
            self.api()
                .and_then(|a| a.activate_tab.map(|f| f(a.ctx, tab_id)))
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    /// Write raw bytes to the active tab's PTY stdin. Returns bytes written.
    pub fn write_active_input(&self, bytes: &[u8]) -> Option<usize> {
        unsafe {
            let api = self.api()?;
            let f = api.write_active_input?;
            let n = f(api.ctx, bytes.as_ptr(), bytes.len());
            (n != usize::MAX).then_some(n)
        }
    }

    pub fn write_tab_input(&self, tab_id: u64, bytes: &[u8]) -> Option<usize> {
        unsafe {
            let api = self.api()?;
            let f = api.write_tab_input?;
            let n = f(api.ctx, tab_id, bytes.as_ptr(), bytes.len());
            (n != usize::MAX).then_some(n)
        }
    }

    pub fn set_window_title(&self, title: &str) -> bool {
        let Ok(title) = CString::new(title) else {
            return false;
        };
        unsafe {
            self.api()
                .and_then(|a| a.set_window_title.map(|f| f(a.ctx, title.as_ptr())))
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    pub fn request_redraw(&self) {
        unsafe {
            if let Some(api) = self.api() {
                if let Some(f) = api.request_redraw {
                    f(api.ctx);
                }
            }
        }
    }

    pub fn copy_clipboard(&self, text: &str) -> bool {
        let Ok(text) = CString::new(text) else {
            return false;
        };
        unsafe {
            self.api()
                .and_then(|a| a.copy_clipboard.map(|f| f(a.ctx, text.as_ptr())))
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    /// Register an environment variable override for PTY shells spawned by
    /// rsko. Intended to be called in [`Extension::on_early_init`] so the
    /// initial shell (and any new tabs) inherit it.
    pub fn set_shell_env(&self, key: &str, value: &str) -> bool {
        let Ok(key) = CString::new(key) else {
            return false;
        };
        let Ok(value) = CString::new(value) else {
            return false;
        };
        unsafe {
            self.api()
                .and_then(|a| {
                    a.set_shell_env
                        .map(|f| f(a.ctx, key.as_ptr(), value.as_ptr()))
                })
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    /// Wake rsko's main event loop from any thread. Safe to call from a
    /// background thread owned by an extension.
    pub fn wake(&self) {
        unsafe {
            if let Some(api) = self.api() {
                if let Some(f) = api.wake {
                    f(api.ctx);
                }
            }
        }
    }

    /// Upload/replace a straight-alpha image (`format` is
    /// [`IMAGE_FORMAT_RGBA8`] or [`IMAGE_FORMAT_BGRA8`]). `stride` is the row
    /// stride in bytes. Must be called on rsko's main thread.
    pub fn image_upload(
        &self,
        id: u64,
        width: u32,
        height: u32,
        stride: u32,
        pixels: &[u8],
        format: i32,
    ) -> bool {
        if width == 0 || height == 0 || stride < width.saturating_mul(4) {
            return false;
        }
        let Some(need) = (stride as usize).checked_mul(height as usize) else {
            return false;
        };
        if pixels.len() < need {
            return false;
        }
        unsafe {
            self.api()
                .and_then(|a| {
                    a.image_upload
                        .map(|f| f(a.ctx, id, width, height, stride, pixels.as_ptr(), format))
                })
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    /// Remove an uploaded image texture.
    pub fn image_remove(&self, id: u64) {
        unsafe {
            if let Some(api) = self.api() {
                if let Some(f) = api.image_remove {
                    f(api.ctx, id);
                }
            }
        }
    }

    /// Draw an uploaded image into the terminal grid overlay layer (only
    /// valid during [`Extension::on_render`]). Coordinates are physical pixels
    /// from the window's top-left; the image is clipped to the terminal grid.
    pub fn image_draw(&self, id: u64, x: f32, y: f32, w: f32, h: f32, alpha: f32) -> bool {
        unsafe {
            self.api()
                .and_then(|a| a.image_draw.map(|f| f(a.ctx, id, x, y, w, h, alpha)))
                .map(|v| v != 0)
                .unwrap_or(false)
        }
    }

    /// Draw a rounded rectangle in the extension overlay (only valid during
    /// [`Extension::on_render`]). Coordinates are physical pixels from the
    /// window's top-left; `radius` is in pixels; color is `0xRRGGBBAA`.
    pub fn draw_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, rgba: u32) {
        unsafe {
            if let Some(api) = self.api() {
                if let Some(f) = api.draw_rect {
                    f(api.ctx, x, y, w, h, radius, rgba);
                }
            }
        }
    }

    /// Draw one line of UI text in the extension overlay (only valid during
    /// [`Extension::on_render`]). `(x, y)` is the top-left in physical pixels,
    /// color is `0xRRGGBBAA`.
    pub fn draw_text(&self, x: f32, y: f32, text: &str, rgba: u32, bold: bool, italic: bool) {
        let Ok(text) = CString::new(text.replace('\0', " ")) else {
            return;
        };
        unsafe {
            if let Some(api) = self.api() {
                if let Some(f) = api.draw_text {
                    f(
                        api.ctx,
                        x,
                        y,
                        text.as_ptr(),
                        rgba,
                        bold as i32,
                        italic as i32,
                    );
                }
            }
        }
    }
}

/// Rust-friendly key event passed to [`Extension::on_key`].
#[derive(Clone, Copy, Debug)]
pub struct KeyEvent<'a> {
    pub mods: u32,
    pub kind: KeyKind,
    /// True for numpad keys.
    pub keypad: bool,
    /// Logical key name (e.g. `"F5"`, `"ArrowLeft"`) or character text.
    pub key: &'a str,
    /// Printable text produced by the key, if any.
    pub text: Option<&'a str>,
    /// Linux evdev keycode/scancode when available, otherwise 0.
    pub keycode: u32,
}

impl KeyEvent<'_> {
    pub fn ctrl(&self) -> bool {
        self.mods & MOD_CTRL != 0
    }
    pub fn shift(&self) -> bool {
        self.mods & MOD_SHIFT != 0
    }
    pub fn alt(&self) -> bool {
        self.mods & MOD_ALT != 0
    }
    pub fn super_key(&self) -> bool {
        self.mods & MOD_SUPER != 0
    }
    pub fn is_release(&self) -> bool {
        self.kind == KeyKind::Release
    }
}

/// Per-frame render information passed to [`Extension::on_render`].
#[derive(Clone, Copy, Debug)]
pub struct RenderInfo {
    pub width: u32,
    pub height: u32,
    pub cell_width: f32,
    pub cell_height: f32,
    pub scale_factor: f32,
    pub overview_open: bool,
    pub active_tab_id: u64,
    /// Terminal grid clip rectangle in physical pixels.
    pub grid_x: f32,
    pub grid_y: f32,
    pub grid_width: f32,
    pub grid_height: f32,
}

/// Trait implemented by extensions. All callbacks are optional.
///
/// Callbacks run on rsko's main thread. Return `true` from [`on_key`] to
/// consume a key and stop rsko from processing it. [`on_pty_output`] may edit
/// the slice in place and return a shorter length (`Some(n)`), keep it
/// (`Some(data.len())`), or drop the chunk (`None`); output cannot be expanded.
///
/// [`on_key`]: Extension::on_key
/// [`on_pty_output`]: Extension::on_pty_output
pub trait Extension: Default + 'static {
    /// Called once right after the extension is loaded and before rsko spawns
    /// its initial PTY shell. Use this for [`Host::set_shell_env`] and other
    /// early-safe setup; UI/tab APIs are not ready yet.
    fn on_early_init(&mut self, _host: &Host) {}
    fn on_startup(&mut self, _host: &Host) {}
    fn on_shutdown(&mut self, _host: &Host) {}
    fn on_config_loaded(&mut self, _host: &Host) {}
    /// Called on the event-loop wakeup with monotonic seconds since rsko
    /// started. Call `host.request_redraw()` for an animation tick.
    fn on_frame(&mut self, _host: &Host, _now_seconds: f64) {}
    fn on_render(&mut self, _host: &Host, _info: &RenderInfo) {}
    fn on_key(&mut self, _host: &Host, _event: &KeyEvent<'_>) -> bool {
        false
    }
    /// Return `true` to consume mouse motion (prevents rsko hover/selection/
    /// mouse reporting while the pointer is over extension content).
    fn on_mouse_move(&mut self, _host: &Host, _x: f32, _y: f32, _mods: u32) -> bool {
        false
    }
    /// Return `true` to consume the mouse button event. `button` is one of
    /// `MOUSE_BUTTON_*`, `pressed` is true on press.
    fn on_mouse_button(
        &mut self,
        _host: &Host,
        _x: f32,
        _y: f32,
        _button: i32,
        _pressed: bool,
        _mods: u32,
    ) -> bool {
        false
    }
    /// Scroll wheel/touchpad delta in wheel lines (positive = up/left).
    /// Return `true` to consume.
    fn on_mouse_wheel(
        &mut self,
        _host: &Host,
        _x: f32,
        _y: f32,
        _dx: f32,
        _dy: f32,
        _mods: u32,
    ) -> bool {
        false
    }
    fn on_pty_output(&mut self, _host: &Host, _tab_id: u64, data: &mut [u8]) -> Option<usize> {
        Some(data.len())
    }
    fn on_tab_created(&mut self, _host: &Host, _tab_id: u64) {}
    fn on_tab_closed(&mut self, _host: &Host, _tab_id: u64) {}
    fn on_tab_activated(&mut self, _host: &Host, _tab_id: u64) {}
    fn on_title_changed(&mut self, _host: &Host, _tab_id: u64, _title: &str) {}
    fn on_cwd_changed(&mut self, _host: &Host, _tab_id: u64, _cwd: &str) {}
}

#[doc(hidden)]
pub fn __with_ext<T: Extension, R>(
    state: &'static OnceLock<Mutex<(T, Host)>>,
    f: impl FnOnce(&mut T, &Host) -> R,
) -> Option<R> {
    let lock = state.get()?;
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (ext, host) = &mut *guard;
    let host = *host;
    match catch_unwind(AssertUnwindSafe(|| f(ext, &host))) {
        Ok(value) => Some(value),
        Err(_) => {
            host.log_error("extension callback panicked");
            None
        }
    }
}

#[doc(hidden)]
pub fn __raw_str<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

#[doc(hidden)]
pub fn __raw_opt_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        None
    } else {
        let s = unsafe { CStr::from_ptr(ptr) }.to_str().ok()?;
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

#[doc(hidden)]
pub fn __render_info_from_raw(raw: *const RskoRenderInfo) -> Option<RenderInfo> {
    let r = unsafe { raw.as_ref()? };
    Some(RenderInfo {
        width: r.width,
        height: r.height,
        cell_width: r.cell_width,
        cell_height: r.cell_height,
        scale_factor: r.scale_factor,
        overview_open: r.overview_open != 0,
        active_tab_id: r.active_tab_id,
        grid_x: r.grid_x,
        grid_y: r.grid_y,
        grid_width: r.grid_width,
        grid_height: r.grid_height,
    })
}

#[macro_export]
macro_rules! export_extension {
    ($ty:ty) => {
        $crate::export_extension!($ty, stringify!($ty));
    };
    ($ty:ty, $name:literal) => {
        const _: () = {
            const _: () = assert!(
                !$crate::__contains_nul($name),
                "extension name must not contain NUL"
            );
        };

        static RSKO_EXT_STATE: ::std::sync::OnceLock<::std::sync::Mutex<($ty, $crate::Host)>> =
            ::std::sync::OnceLock::new();
        static RSKO_EXT_NAME: &[u8] = ::core::concat!($name, "\0").as_bytes();

        unsafe extern "C" fn rsko_ext_hook_early_init(_ud: *mut ::std::ffi::c_void) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_early_init(host));
        }

        unsafe extern "C" fn rsko_ext_hook_mouse_move(
            _ud: *mut ::std::ffi::c_void,
            x: f32,
            y: f32,
            mods: u32,
        ) -> i32 {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_mouse_move(host, x, y, mods)
            })
            .unwrap_or(false) as i32
        }

        unsafe extern "C" fn rsko_ext_hook_mouse_button(
            _ud: *mut ::std::ffi::c_void,
            x: f32,
            y: f32,
            button: i32,
            pressed: i32,
            mods: u32,
        ) -> i32 {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_mouse_button(host, x, y, button, pressed != 0, mods)
            })
            .unwrap_or(false) as i32
        }

        unsafe extern "C" fn rsko_ext_hook_mouse_wheel(
            _ud: *mut ::std::ffi::c_void,
            x: f32,
            y: f32,
            dx: f32,
            dy: f32,
            mods: u32,
        ) -> i32 {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_mouse_wheel(host, x, y, dx, dy, mods)
            })
            .unwrap_or(false) as i32
        }

        unsafe extern "C" fn rsko_ext_hook_startup(_ud: *mut ::std::ffi::c_void) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_startup(host));
        }

        unsafe extern "C" fn rsko_ext_hook_shutdown(_ud: *mut ::std::ffi::c_void) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_shutdown(host));
        }

        unsafe extern "C" fn rsko_ext_hook_config_loaded(_ud: *mut ::std::ffi::c_void) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_config_loaded(host));
        }

        unsafe extern "C" fn rsko_ext_hook_frame(_ud: *mut ::std::ffi::c_void, now: f64) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_frame(host, now));
        }

        unsafe extern "C" fn rsko_ext_hook_render(
            _ud: *mut ::std::ffi::c_void,
            info: *const $crate::RskoRenderInfo,
        ) {
            let Some(info) = $crate::__render_info_from_raw(info) else {
                return;
            };
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_render(host, &info));
        }

        unsafe extern "C" fn rsko_ext_hook_key(
            _ud: *mut ::std::ffi::c_void,
            ev: *const $crate::RskoKeyEvent,
        ) -> i32 {
            let Some(ev) = (unsafe { ev.as_ref() }) else {
                return 0;
            };
            let key = $crate::__raw_str(ev.key);
            let text = $crate::__raw_opt_str(ev.text);
            let event = $crate::KeyEvent {
                mods: ev.mods,
                kind: $crate::KeyKind::from_raw(ev.kind),
                keypad: ev.keypad != 0,
                key,
                text,
                keycode: ev.keycode,
            };
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_key(host, &event))
                .unwrap_or(false) as i32
        }

        unsafe extern "C" fn rsko_ext_hook_pty_output(
            _ud: *mut ::std::ffi::c_void,
            tab_id: u64,
            data: *mut u8,
            len: *mut usize,
            cap: usize,
        ) -> i32 {
            if data.is_null() || len.is_null() {
                return 1;
            }
            let old_len = unsafe { *len };
            if old_len == 0 || old_len > cap {
                return 1;
            }
            let slice = unsafe { ::std::slice::from_raw_parts_mut(data, cap) };
            match $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_pty_output(host, tab_id, &mut slice[..old_len])
            }) {
                Some(Some(new_len)) if new_len <= old_len => {
                    unsafe { *len = new_len };
                    1
                }
                Some(Some(_)) => {
                    // Trying to grow is unsupported; keep the original bytes.
                    1
                }
                Some(None) => 0,
                // Callback panicked: keep output rather than silently dropping it.
                None => 1,
            }
        }

        unsafe extern "C" fn rsko_ext_hook_tab_created(_ud: *mut ::std::ffi::c_void, id: u64) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_tab_created(host, id));
        }

        unsafe extern "C" fn rsko_ext_hook_tab_closed(_ud: *mut ::std::ffi::c_void, id: u64) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_tab_closed(host, id));
        }

        unsafe extern "C" fn rsko_ext_hook_tab_activated(_ud: *mut ::std::ffi::c_void, id: u64) {
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| ext.on_tab_activated(host, id));
        }

        unsafe extern "C" fn rsko_ext_hook_title_changed(
            _ud: *mut ::std::ffi::c_void,
            id: u64,
            title: *const ::std::ffi::c_char,
        ) {
            let title = $crate::__raw_str(title);
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_title_changed(host, id, title)
            });
        }

        unsafe extern "C" fn rsko_ext_hook_cwd_changed(
            _ud: *mut ::std::ffi::c_void,
            id: u64,
            cwd: *const ::std::ffi::c_char,
        ) {
            let cwd = $crate::__raw_str(cwd);
            $crate::__with_ext(&RSKO_EXT_STATE, |ext, host| {
                ext.on_cwd_changed(host, id, cwd)
            });
        }

        static RSKO_EXT_HOOKS: $crate::RskoExtensionHooks = $crate::RskoExtensionHooks {
            struct_size: ::core::mem::size_of::<$crate::RskoExtensionHooks>() as u32,
            user_data: ::core::ptr::null_mut(),
            on_startup: Some(rsko_ext_hook_startup),
            on_shutdown: Some(rsko_ext_hook_shutdown),
            on_config_loaded: Some(rsko_ext_hook_config_loaded),
            on_frame: Some(rsko_ext_hook_frame),
            on_render: Some(rsko_ext_hook_render),
            on_key: Some(rsko_ext_hook_key),
            on_pty_output: Some(rsko_ext_hook_pty_output),
            on_tab_created: Some(rsko_ext_hook_tab_created),
            on_tab_closed: Some(rsko_ext_hook_tab_closed),
            on_tab_activated: Some(rsko_ext_hook_tab_activated),
            on_title_changed: Some(rsko_ext_hook_title_changed),
            on_cwd_changed: Some(rsko_ext_hook_cwd_changed),
            on_early_init: Some(rsko_ext_hook_early_init),
            on_mouse_move: Some(rsko_ext_hook_mouse_move),
            on_mouse_button: Some(rsko_ext_hook_mouse_button),
            on_mouse_wheel: Some(rsko_ext_hook_mouse_wheel),
        };

        static RSKO_EXT_INFO: $crate::RskoExtensionInfo = $crate::RskoExtensionInfo {
            abi_version: $crate::ABI_VERSION,
            name: RSKO_EXT_NAME.as_ptr() as *const ::std::ffi::c_char,
            hooks: &RSKO_EXT_HOOKS,
        };

        #[no_mangle]
        pub unsafe extern "C" fn rsko_extension_entry(
            host: *const $crate::RskoHostApi,
        ) -> *const $crate::RskoExtensionInfo {
            if host.is_null() {
                return ::core::ptr::null();
            }
            let host = $crate::Host::from_raw(host);
            let _ =
                RSKO_EXT_STATE.get_or_init(|| ::std::sync::Mutex::new((<$ty>::default(), host)));
            &RSKO_EXT_INFO
        }
    };
}

#[doc(hidden)]
pub const fn __contains_nul(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0 {
            return true;
        }
        i += 1;
    }
    false
}

// Keep `Debug` available in rustdoc examples without forcing implementors to
// derive it; `Host` is Copy and all public ABI structs are FFI-safe.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Host>();
};
