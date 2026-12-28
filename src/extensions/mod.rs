//! Extension manifest installation, dynamic-library loading and host API.
//!
//! Extensions are trusted native dynamic libraries loaded in-process. The
//! manifest lives next to `rsko.toml` as `extensions.toml`. Entries are
//! installed/cached automatically at startup, but only loaded when the entry
//! sets `enabled = true`.
//!
//! SPDX-License-Identifier: MPL-2.0

pub mod abi;
pub mod manifest;

use std::collections::{HashSet, VecDeque};
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::time::Instant;

use winit::event_loop::EventLoopProxy;

use anyhow::{anyhow, bail, Context, Result};

use crate::app::App;
use crate::config::Config;
use crate::pty::UserEvent;
use crate::renderer::{lin_rgba, Frame, ImageDraw, UiInstance};
use crate::term::Terminal;

use abi::*;

#[derive(Debug, Clone)]
pub enum HookEvent {
    Startup,
    ConfigLoaded,
    Frame(f64),
    TabCreated(u64),
    TabClosed(u64),
    TabActivated(u64),
    TitleChanged(u64, String),
    CwdChanged(u64, String),
}

/// Result sent from the background extension installer thread.
#[derive(Debug, Clone, Default)]
pub struct ExtensionInstallReport {
    /// Enabled extensions that were successfully installed/updated.
    pub installed_enabled: Vec<String>,
    /// Number of entries whose installation failed.
    pub failed: usize,
}

/// Rust-friendly key data passed from winit input handling into extensions.
#[derive(Debug, Clone)]
pub struct ExtensionKeyEvent {
    pub mods: u32,
    pub kind: i32,
    pub keypad: bool,
    pub key: String,
    pub text: Option<String>,
    pub keycode: u32,
}

struct HostBridge {
    app: *mut App,
    frame: *mut Frame,
    start: Instant,
    current_extension: *const c_char,
    proxy: EventLoopProxy<UserEvent>,
    shell_env: Vec<(String, String)>,
}

struct LoadedExtension {
    #[allow(dead_code)]
    config_name: String,
    name: CString,
    _lib: libloading::Library,
    hooks: RskoExtensionHooks,
    user_data: *mut c_void,
}

pub struct ExtensionManager {
    loaded: Vec<LoadedExtension>,
    pending: VecDeque<HookEvent>,
    /// True for the lightweight placeholder kept in `App::extensions` while
    /// the real manager is temporarily moved out for a callback. Re-entrant
    /// event notifications queue here instead of causing aliasing/recursion.
    placeholder: bool,
    bridge: Option<Box<HostBridge>>,
    host_api: Option<Box<RskoHostApi>>,
}

impl std::fmt::Debug for ExtensionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionManager")
            .field("loaded", &self.loaded.len())
            .field("pending", &self.pending.len())
            .field("placeholder", &self.placeholder)
            .finish()
    }
}

impl ExtensionManager {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let bridge = Box::new(HostBridge {
            app: std::ptr::null_mut(),
            frame: std::ptr::null_mut(),
            start: Instant::now(),
            current_extension: std::ptr::null(),
            proxy,
            shell_env: Vec::new(),
        });
        let ctx = (&*bridge as *const HostBridge).cast_mut().cast::<c_void>();
        let host_api = Box::new(RskoHostApi {
            abi_version: ABI_VERSION,
            struct_size: std::mem::size_of::<RskoHostApi>() as u32,
            ctx,
            log: Some(host_log),
            config_get: Some(host_config_get),
            config_set: Some(host_config_set),
            tab_count: Some(host_tab_count),
            active_tab_id: Some(host_active_tab_id),
            tab_id_at: Some(host_tab_id_at),
            tab_info: Some(host_tab_info),
            new_tab: Some(host_new_tab),
            close_tab: Some(host_close_tab),
            activate_tab: Some(host_activate_tab),
            write_active_input: Some(host_write_active_input),
            write_tab_input: Some(host_write_tab_input),
            set_window_title: Some(host_set_window_title),
            request_redraw: Some(host_request_redraw),
            copy_clipboard: Some(host_copy_clipboard),
            draw_rect: Some(host_draw_rect),
            draw_text: Some(host_draw_text),
            set_shell_env: Some(host_set_shell_env),
            wake: Some(host_wake),
            image_upload: Some(host_image_upload),
            image_remove: Some(host_image_remove),
            image_draw: Some(host_image_draw),
        });
        Self {
            loaded: Vec::new(),
            pending: VecDeque::new(),
            placeholder: false,
            bridge: Some(bridge),
            host_api: Some(host_api),
        }
    }

    fn placeholder() -> Self {
        Self {
            loaded: Vec::new(),
            pending: VecDeque::new(),
            placeholder: true,
            bridge: None,
            host_api: None,
        }
    }

    pub fn shell_env_pairs(&self) -> Vec<(String, String)> {
        self.bridge
            .as_ref()
            .map(|b| b.shell_env.clone())
            .unwrap_or_default()
    }

    fn bind_app(&mut self, app: *mut App) {
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.app = app;
            bridge.frame = std::ptr::null_mut();
            bridge.current_extension = std::ptr::null();
        }
    }

    fn install_or_queue(&mut self, config_path: &Path, proxy: EventLoopProxy<UserEvent>) {
        if self.bridge.is_none() {
            return;
        }
        let manifest_path = config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("extensions.toml");
        if !manifest_path.is_file() {
            log::debug!("extensions: {} not found", manifest_path.display());
            return;
        }
        let config_dir = manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let entries = match manifest::parse_extensions_file(&manifest_path) {
            Ok(entries) => entries,
            Err(e) => {
                log::warn!(
                    "extensions: failed to load {}: {e:#}",
                    manifest_path.display()
                );
                return;
            }
        };
        let root = manifest::extensions_root();
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        for entry in entries {
            let display_name = entry.name.trim().to_string();
            if display_name.is_empty() {
                log::warn!("extensions: skipping entry with empty name");
                continue;
            }
            if !seen.insert(display_name.clone()) {
                log::warn!(
                    "extensions: duplicate extension name '{}', skipping",
                    display_name
                );
                continue;
            }
            let kind = match manifest::fetch_kind(&entry) {
                Ok(kind) => kind,
                Err(e) => {
                    log::warn!("extension '{}': {e:#}", display_name);
                    continue;
                }
            };
            if kind == manifest::FetchKind::Path {
                if entry.enabled {
                    match manifest::resolve_path_library(&entry, &config_dir) {
                        Ok(library) => {
                            log::debug!(
                                "extension '{}' loading from {}",
                                display_name,
                                library.display()
                            );
                            if let Err(e) = self.load_extension(&entry, &library) {
                                log::warn!("extension '{}': failed to load: {e:#}", display_name);
                            }
                        }
                        Err(e) => log::warn!("extension '{}': {e:#}", display_name),
                    }
                }
                continue;
            }
            match manifest::cached_install(&entry, &root) {
                Some(installed) => {
                    if entry.enabled {
                        log::debug!(
                            "extension '{}' loaded from cache {}",
                            display_name,
                            installed.library.display()
                        );
                        if let Err(e) = self.load_extension(&entry, &installed.library) {
                            log::warn!("extension '{}': failed to load: {e:#}", display_name);
                        }
                    }
                }
                None => pending.push(entry),
            }
        }
        if !self.loaded.is_empty() {
            let names: Vec<&str> = self
                .loaded
                .iter()
                .map(|e| e.name.to_str().unwrap_or("?"))
                .collect();
            log::info!("extensions loaded: {}", names.join(", "));
        } else {
            log::debug!("extensions: no cached enabled extensions loaded");
        }
        if pending.is_empty() {
            return;
        }
        log::info!(
            "extensions: installing {} extension(s) in background...",
            pending.len()
        );
        let spawn = std::thread::Builder::new()
            .name("rsko-ext-install".into())
            .spawn(move || {
                let mut report = ExtensionInstallReport::default();
                for entry in pending {
                    let display_name = entry.name.trim().to_string();
                    log::info!("extension '{}': installing...", display_name);
                    match manifest::install_entry(&entry, &config_dir, &root) {
                        Ok(installed) => {
                            if entry.enabled {
                                log::info!(
                                    "extension '{}' ready at {}",
                                    display_name,
                                    installed.library.display()
                                );
                                report.installed_enabled.push(display_name);
                            } else {
                                log::info!(
                                    "extension '{}' installed at {} (disabled; set enabled = true in extensions.toml to load it)",
                                    display_name,
                                    installed.library.display()
                                );
                            }
                        }
                        Err(e) => {
                            log::warn!("extension '{}': {e:#}", display_name);
                            report.failed += 1;
                        }
                    }
                }
                if proxy
                    .send_event(UserEvent::ExtensionsInstalled(report))
                    .is_err()
                {
                    log::debug!("extensions: window closed before background install finished");
                }
            });
        if let Err(e) = spawn {
            log::warn!("extensions: failed to start background installer: {e}");
        }
    }

    fn load_extension(
        &mut self,
        entry: &manifest::ExtensionEntry,
        library_path: &Path,
    ) -> Result<()> {
        let host_api_ptr = self
            .host_api
            .as_deref()
            .map(|api| api as *const RskoHostApi)
            .ok_or_else(|| anyhow!("host API unavailable"))?;
        let name_c = CString::new(entry.name.replace('\0', " ")).unwrap_or_default();
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.current_extension = name_c.as_ptr();
        }
        let result = (|| -> Result<LoadedExtension> {
            let lib = unsafe { libloading::Library::new(library_path) }
                .with_context(|| format!("failed to load {}", library_path.display()))?;
            let info_ptr = unsafe {
                let symbol: libloading::Symbol<ExtensionEntryFn> = lib
                    .get(b"rsko_extension_entry\0")
                    .context("missing required symbol `rsko_extension_entry`")?;
                symbol(host_api_ptr)
            };
            if info_ptr.is_null() {
                bail!("rsko_extension_entry returned a null descriptor");
            }
            let info = unsafe { &*info_ptr };
            if info.abi_version != ABI_VERSION {
                bail!(
                    "incompatible extension ABI version {} (host expects {})",
                    info.abi_version,
                    ABI_VERSION
                );
            }
            if info.hooks.is_null() {
                bail!("extension returned a null hooks table");
            }
            let hooks_size = unsafe { (*info.hooks).struct_size };
            let required = std::mem::size_of::<RskoExtensionHooks>() as u32;
            if (hooks_size as usize) < required as usize {
                bail!(
                    "extension hooks table too small ({} bytes, expected at least {})",
                    hooks_size,
                    required
                );
            }
            let hooks = unsafe { *info.hooks };
            let reported_name = if info.name.is_null() {
                entry.name.clone()
            } else {
                unsafe { CStr::from_ptr(info.name) }
                    .to_string_lossy()
                    .into_owned()
            };
            if reported_name.trim().is_empty() {
                bail!("extension reported an empty name");
            }
            if !reported_name.eq_ignore_ascii_case(&entry.name) {
                log::debug!(
                    "extension '{}' reports internal name '{}'",
                    entry.name,
                    reported_name
                );
            }
            let name =
                CString::new(reported_name.replace('\0', " ")).unwrap_or_else(|_| name_c.clone());
            Ok(LoadedExtension {
                config_name: entry.name.clone(),
                name,
                _lib: lib,
                hooks,
                user_data: hooks.user_data,
            })
        })();
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.current_extension = std::ptr::null();
        }
        let loaded = result?;
        self.loaded.push(loaded);
        let idx = self.loaded.len() - 1;
        let (name_ptr, cb, user_data) = {
            let ext = &self.loaded[idx];
            (ext.name.as_ptr(), ext.hooks.on_early_init, ext.user_data)
        };
        if let Some(cb) = cb {
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            // SAFETY: callback belongs to the loaded library kept in `self.loaded`.
            unsafe { cb(user_data) };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
        }
        Ok(())
    }

    fn dispatch_hook<F>(&mut self, mut invoke: F)
    where
        F: FnMut(&RskoExtensionHooks, *mut c_void),
    {
        let count = self.loaded.len();
        for i in 0..count {
            let name_ptr = self.loaded[i].name.as_ptr();
            let hooks = self.loaded[i].hooks;
            let user_data = self.loaded[i].user_data;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            invoke(&hooks, user_data);
        }
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.current_extension = std::ptr::null();
        }
    }

    fn emit_event(&mut self, event: &HookEvent) {
        match event {
            HookEvent::Startup => self.dispatch_hook(|hooks, ud| {
                if let Some(cb) = hooks.on_startup {
                    unsafe { cb(ud) };
                }
            }),
            HookEvent::ConfigLoaded => self.dispatch_hook(|hooks, ud| {
                if let Some(cb) = hooks.on_config_loaded {
                    unsafe { cb(ud) };
                }
            }),
            HookEvent::Frame(now) => {
                let now = *now;
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_frame {
                        unsafe { cb(ud, now) };
                    }
                });
            }
            HookEvent::TabCreated(id) => {
                let id = *id;
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_tab_created {
                        unsafe { cb(ud, id) };
                    }
                });
            }
            HookEvent::TabClosed(id) => {
                let id = *id;
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_tab_closed {
                        unsafe { cb(ud, id) };
                    }
                });
            }
            HookEvent::TabActivated(id) => {
                let id = *id;
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_tab_activated {
                        unsafe { cb(ud, id) };
                    }
                });
            }
            HookEvent::TitleChanged(id, title) => {
                let id = *id;
                let c = CString::new(title.replace('\0', " ")).unwrap_or_default();
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_title_changed {
                        unsafe { cb(ud, id, c.as_ptr()) };
                    }
                });
            }
            HookEvent::CwdChanged(id, cwd) => {
                let id = *id;
                let c = CString::new(cwd.replace('\0', " ")).unwrap_or_default();
                self.dispatch_hook(|hooks, ud| {
                    if let Some(cb) = hooks.on_cwd_changed {
                        unsafe { cb(ud, id, c.as_ptr()) };
                    }
                });
            }
        }
    }

    fn call_key(&mut self, event: &ExtensionKeyEvent) -> bool {
        let key_c = CString::new(event.key.replace('\0', " ")).unwrap_or_default();
        let text_c = event
            .text
            .as_deref()
            .and_then(|t| CString::new(t.replace('\0', " ")).ok());
        let raw = RskoKeyEvent {
            struct_size: std::mem::size_of::<RskoKeyEvent>() as u32,
            mods: event.mods,
            kind: event.kind,
            keypad: event.keypad as i32,
            key: key_c.as_ptr(),
            text: text_c
                .as_ref()
                .map(|c| c.as_ptr())
                .unwrap_or(std::ptr::null()),
            keycode: event.keycode,
        };
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_key, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            let consumed = unsafe { cb(user_data, &raw) } != 0;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
            if consumed {
                return true;
            }
        }
        false
    }

    fn call_mouse_move(&mut self, x: f32, y: f32, mods: u32) -> bool {
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_mouse_move, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            let consumed = unsafe { cb(user_data, x, y, mods) } != 0;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
            if consumed {
                return true;
            }
        }
        false
    }

    fn call_mouse_button(&mut self, x: f32, y: f32, button: i32, pressed: bool, mods: u32) -> bool {
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_mouse_button, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            let consumed = unsafe { cb(user_data, x, y, button, pressed as i32, mods) } != 0;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
            if consumed {
                return true;
            }
        }
        false
    }

    fn call_mouse_wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, mods: u32) -> bool {
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_mouse_wheel, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            let consumed = unsafe { cb(user_data, x, y, dx, dy, mods) } != 0;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
            if consumed {
                return true;
            }
        }
        false
    }

    fn call_pty_output(&mut self, tab_id: u64, data: &mut Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let cap = data.len();
        let mut len = cap;
        let ptr = data.as_mut_ptr();
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_pty_output, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            let keep = unsafe { cb(user_data, tab_id, ptr, &mut len, cap) } != 0;
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = std::ptr::null();
            }
            if !keep {
                data.clear();
                return;
            }
            if len > cap {
                len = cap;
            }
        }
        data.truncate(len);
    }

    fn call_render(&mut self, info: &RskoRenderInfo) {
        let count = self.loaded.len();
        for i in 0..count {
            let (name_ptr, cb, user_data) = {
                let ext = &self.loaded[i];
                (ext.name.as_ptr(), ext.hooks.on_render, ext.user_data)
            };
            let Some(cb) = cb else { continue };
            if let Some(bridge) = self.bridge.as_mut() {
                bridge.current_extension = name_ptr;
            }
            unsafe { cb(user_data, info) };
        }
        if let Some(bridge) = self.bridge.as_mut() {
            bridge.current_extension = std::ptr::null();
            bridge.frame = std::ptr::null_mut();
        }
    }

    fn call_shutdown(&mut self) {
        self.dispatch_hook(|hooks, ud| {
            if let Some(cb) = hooks.on_shutdown {
                unsafe { cb(ud) };
            }
        });
        self.loaded.clear();
        self.pending.clear();
    }
}

// ---------------------------------------------------------------------------
// Host API implementation
// ---------------------------------------------------------------------------

unsafe fn bridge_mut<'a>(ctx: *mut c_void) -> Option<&'a mut HostBridge> {
    (ctx as *mut HostBridge).as_mut()
}

unsafe fn app_from_ctx<'a>(ctx: *mut c_void) -> Option<&'a mut App> {
    let bridge = bridge_mut(ctx)?;
    bridge.app.as_mut()
}

fn write_c_string(value: &str, out: *mut c_char, cap: usize) -> usize {
    let bytes = value.as_bytes();
    let len = bytes.len();
    if !out.is_null() && cap > 0 {
        let copy = len.min(cap - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, copy);
            *out.add(copy) = 0;
        }
    }
    len
}

unsafe fn cstr_arg<'a>(ptr: *const c_char, what: &str) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    let s = CStr::from_ptr(ptr).to_str().ok()?;
    if s.contains('\0') {
        let _ = what;
        return None;
    }
    Some(s)
}

unsafe extern "C" fn host_log(ctx: *mut c_void, level: i32, msg: *const c_char) {
    let Some(bridge) = bridge_mut(ctx) else {
        return;
    };
    let Some(msg) = cstr_arg(msg, "log message") else {
        return;
    };
    let name = if bridge.current_extension.is_null() {
        "extension".to_string()
    } else {
        unsafe { CStr::from_ptr(bridge.current_extension) }
            .to_string_lossy()
            .into_owned()
    };
    match level {
        LOG_TRACE => log::trace!(target: "rsko::extension", "[{name}] {msg}"),
        LOG_DEBUG => log::debug!(target: "rsko::extension", "[{name}] {msg}"),
        LOG_INFO => log::info!(target: "rsko::extension", "[{name}] {msg}"),
        LOG_WARN => log::warn!(target: "rsko::extension", "[{name}] {msg}"),
        _ => log::error!(target: "rsko::extension", "[{name}] {msg}"),
    }
}

fn config_value_to_text(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => f.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::Array(_) | toml::Value::Table(_) => {
            fn inline(v: &toml::Value) -> String {
                match v {
                    toml::Value::String(s) => {
                        serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
                    }
                    toml::Value::Integer(i) => i.to_string(),
                    toml::Value::Float(f) => f.to_string(),
                    toml::Value::Boolean(b) => b.to_string(),
                    toml::Value::Datetime(d) => d.to_string(),
                    toml::Value::Array(items) => {
                        let parts: Vec<String> = items.iter().map(inline).collect();
                        format!("[{}]", parts.join(", "))
                    }
                    toml::Value::Table(table) => {
                        let parts: Vec<String> = table
                            .iter()
                            .map(|(k, v)| format!("{k} = {}", inline(v)))
                            .collect();
                        format!("{{ {} }}", parts.join(", "))
                    }
                }
            }
            inline(value)
        }
    }
}

fn config_to_value(cfg: &Config) -> Option<toml::Value> {
    toml::Value::try_from(cfg).ok()
}

fn parse_user_toml_value(text: &str) -> Option<toml::Value> {
    let wrapped = format!("v = {text}");
    if let Ok(value) = toml::from_str::<toml::Value>(&wrapped) {
        if let Some(v) = value.get("v") {
            return Some(v.clone());
        }
    }
    // Bare text (colors, titles, paths) is treated as a string.
    let escaped = serde_json::to_string(text).ok()?;
    toml::from_str::<toml::Value>(&format!("v = {escaped}"))
        .ok()?
        .get("v")
        .cloned()
}

fn get_dotted<'a>(mut value: &'a toml::Value, key: &str) -> Option<&'a toml::Value> {
    if key.trim().is_empty() {
        return Some(value);
    }
    for part in key.split('.') {
        if part.is_empty() {
            return None;
        }
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

fn set_dotted(root: &mut toml::Value, key: &str, new_value: toml::Value) -> bool {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    let mut current = root;
    for part in &parts[..parts.len() - 1] {
        let Some(table) = current.as_table_mut() else {
            return false;
        };
        let Some(next) = table.get_mut(*part) else {
            return false;
        };
        current = next;
    }
    let Some(table) = current.as_table_mut() else {
        return false;
    };
    let last = parts[parts.len() - 1];
    table.insert(last.to_string(), new_value);
    true
}

unsafe extern "C" fn host_config_get(
    ctx: *mut c_void,
    key: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> usize {
    let Some(key) = cstr_arg(key, "config key") else {
        return usize::MAX;
    };
    let Some(app) = app_from_ctx(ctx) else {
        return usize::MAX;
    };
    let Some(root) = config_to_value(&app.config) else {
        return usize::MAX;
    };
    let Some(value) = get_dotted(&root, key) else {
        return usize::MAX;
    };
    let text = config_value_to_text(value);
    write_c_string(&text, out, cap)
}

/// Apply one dotted-key TOML value to a copy of `cfg`, validating the result
/// through the normal `Config::parse_text` path.
fn updated_config(cfg: &Config, key: &str, raw_value: &str) -> Result<Config> {
    let mut root = config_to_value(cfg).ok_or_else(|| anyhow!("failed to serialize config"))?;
    let new_value = parse_user_toml_value(raw_value)
        .ok_or_else(|| anyhow!("invalid TOML value {raw_value:?}"))?;
    if !set_dotted(&mut root, key, new_value) {
        bail!("unknown or invalid config key");
    }
    let text = toml::to_string(&root).context("failed to encode config")?;
    Config::parse_text(&text)
}

unsafe extern "C" fn host_config_set(
    ctx: *mut c_void,
    key: *const c_char,
    value: *const c_char,
) -> i32 {
    let Some(key) = cstr_arg(key, "config key") else {
        return 0;
    };
    let Some(raw_value) = cstr_arg(value, "config value") else {
        return 0;
    };
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    match updated_config(&app.config, key, raw_value) {
        Ok(new_cfg) => {
            app.apply_config(new_cfg, Instant::now());
            1
        }
        Err(e) => {
            log::warn!("extension config_set: rejected '{key}' = {raw_value:?}: {e:#}");
            0
        }
    }
}

unsafe extern "C" fn host_tab_count(ctx: *mut c_void) -> u32 {
    app_from_ctx(ctx)
        .map(|app| app.tabs.len() as u32)
        .unwrap_or(0)
}

unsafe extern "C" fn host_active_tab_id(ctx: *mut c_void) -> u64 {
    app_from_ctx(ctx).map(|app| app.active_tab).unwrap_or(0)
}

unsafe extern "C" fn host_tab_id_at(ctx: *mut c_void, index: u32) -> u64 {
    app_from_ctx(ctx)
        .and_then(|app| app.tabs.get(index as usize).copied())
        .unwrap_or(0)
}

fn tab_terminal<'a>(app: &'a App, tab_id: u64) -> Option<&'a Terminal> {
    if tab_id == app.active_tab {
        app.state.as_ref().map(|st| &st.term)
    } else {
        app.inactive_tabs.get(&tab_id).map(|tab| &tab.term)
    }
}

unsafe extern "C" fn host_tab_info(
    ctx: *mut c_void,
    tab_id: u64,
    field: *const c_char,
    out: *mut c_char,
    cap: usize,
) -> usize {
    let Some(field) = cstr_arg(field, "tab info field") else {
        return usize::MAX;
    };
    let Some(app) = app_from_ctx(ctx) else {
        return usize::MAX;
    };
    if !app.tabs.contains(&tab_id) {
        return usize::MAX;
    }
    let Some(term) = tab_terminal(app, tab_id) else {
        return usize::MAX;
    };
    let value = match field {
        "title" => term.title.clone(),
        "cwd" => term.cwd.clone().unwrap_or_default(),
        "cols" => term.cols.to_string(),
        "rows" => term.rows.to_string(),
        "alt" => (if term.alt_active { "1" } else { "0" }).to_string(),
        "active" => (if tab_id == app.active_tab { "1" } else { "0" }).to_string(),
        "cursor_row" => term.cursor_row.to_string(),
        "cursor_col" => term.cursor_col.to_string(),
        "history" => term.history.len().to_string(),
        _ => return usize::MAX,
    };
    write_c_string(&value, out, cap)
}

unsafe extern "C" fn host_new_tab(ctx: *mut c_void) -> u64 {
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    match app.create_tab() {
        Some(id) => {
            app.activate_tab(id);
            id
        }
        None => 0,
    }
}

unsafe extern "C" fn host_close_tab(ctx: *mut c_void, tab_id: u64) -> i32 {
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    if !app.tabs.contains(&tab_id) {
        return 0;
    }
    app.close_tab(tab_id);
    1
}

unsafe extern "C" fn host_activate_tab(ctx: *mut c_void, tab_id: u64) -> i32 {
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    if !app.tabs.contains(&tab_id) {
        return 0;
    }
    if app.active_tab != tab_id {
        app.activate_tab(tab_id);
    }
    1
}

unsafe extern "C" fn host_write_active_input(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
) -> usize {
    if data.is_null() && len > 0 {
        return usize::MAX;
    }
    let Some(app) = app_from_ctx(ctx) else {
        return usize::MAX;
    };
    let Some(st) = app.state.as_mut() else {
        return usize::MAX;
    };
    let slice = if len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data, len)
    };
    match st.pty.write_all(slice) {
        Ok(()) => len,
        Err(_) => usize::MAX,
    }
}

unsafe extern "C" fn host_write_tab_input(
    ctx: *mut c_void,
    tab_id: u64,
    data: *const u8,
    len: usize,
) -> usize {
    if data.is_null() && len > 0 {
        return usize::MAX;
    }
    let Some(app) = app_from_ctx(ctx) else {
        return usize::MAX;
    };
    let slice = if len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(data, len)
    };
    if tab_id == app.active_tab {
        let Some(st) = app.state.as_mut() else {
            return usize::MAX;
        };
        return match st.pty.write_all(slice) {
            Ok(()) => len,
            Err(_) => usize::MAX,
        };
    }
    let Some(tab) = app.inactive_tabs.get_mut(&tab_id) else {
        return usize::MAX;
    };
    match tab.pty.write_all(slice) {
        Ok(()) => len,
        Err(_) => usize::MAX,
    }
}

unsafe extern "C" fn host_set_window_title(ctx: *mut c_void, title: *const c_char) -> i32 {
    let Some(title) = cstr_arg(title, "window title") else {
        return 0;
    };
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    if let Some(w) = &app.window {
        w.set_title(title);
    }
    if let Some(st) = app.state.as_mut() {
        st.last_title = title.to_string();
    }
    1
}

unsafe extern "C" fn host_request_redraw(ctx: *mut c_void) {
    if let Some(app) = app_from_ctx(ctx) {
        if let Some(w) = &app.window {
            w.request_redraw();
        }
    }
}

unsafe extern "C" fn host_copy_clipboard(ctx: *mut c_void, text: *const c_char) -> i32 {
    let Some(text) = cstr_arg(text, "clipboard text") else {
        return 0;
    };
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    let Some(st) = app.state.as_mut() else {
        return 0;
    };
    st.set_clipboard(text.to_string(), false);
    1
}

fn rgba_to_linear(rgba: u32) -> [f32; 4] {
    let r = (rgba >> 24) & 0xff;
    let g = (rgba >> 16) & 0xff;
    let b = (rgba >> 8) & 0xff;
    let a = (rgba & 0xff) as f32 / 255.0;
    lin_rgba((r << 16) | (g << 8) | b, a)
}

unsafe extern "C" fn host_draw_rect(
    ctx: *mut c_void,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    rgba: u32,
) {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !radius.is_finite()
        || w <= 0.0
        || h <= 0.0
    {
        return;
    }
    let Some(bridge) = bridge_mut(ctx) else {
        return;
    };
    if bridge.frame.is_null() {
        return;
    }
    let frame = unsafe { &mut *bridge.frame };
    let radius = radius.max(0.0).min(w * 0.5).min(h * 0.5);
    frame.cube_ui.push(UiInstance::rounded(
        x,
        y,
        w,
        h,
        radius,
        rgba_to_linear(rgba),
    ));
}

unsafe extern "C" fn host_draw_text(
    ctx: *mut c_void,
    x: f32,
    y: f32,
    text: *const c_char,
    rgba: u32,
    bold: i32,
    italic: i32,
) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    let Some(text) = cstr_arg(text, "draw text") else {
        return;
    };
    let Some(bridge) = bridge_mut(ctx) else {
        return;
    };
    if bridge.frame.is_null() || bridge.app.is_null() {
        return;
    }
    let frame = unsafe { &mut *bridge.frame };
    let app = unsafe { &mut *bridge.app };
    let Some(st) = app.state.as_mut() else {
        return;
    };
    let baseline = y + st.font.baseline;
    st.renderer.push_ui_text(
        &mut st.font,
        &mut frame.cube_glyphs,
        x,
        baseline,
        text,
        rgba_to_linear(rgba),
        bold != 0,
        italic != 0,
    );
}

unsafe extern "C" fn host_set_shell_env(
    ctx: *mut c_void,
    key: *const c_char,
    value: *const c_char,
) -> i32 {
    let Some(key) = cstr_arg(key, "env key") else {
        return 0;
    };
    let Some(value) = cstr_arg(value, "env value") else {
        return 0;
    };
    if key.is_empty() {
        return 0;
    }
    let Some(bridge) = bridge_mut(ctx) else {
        return 0;
    };
    if let Some(slot) = bridge.shell_env.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value.to_string();
    } else {
        bridge.shell_env.push((key.to_string(), value.to_string()));
    }
    1
}

unsafe extern "C" fn host_wake(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // `host_wake` may be called from extension worker threads while the main
    // thread mutates other bridge fields. Read only the immutable proxy field
    // through raw pointer projection (no reference to the whole bridge).
    let bridge_ptr = ctx as *const HostBridge;
    let proxy_ptr = std::ptr::addr_of!((*bridge_ptr).proxy);
    let _ = (*proxy_ptr).send_event(UserEvent::ExtensionWake);
}

unsafe extern "C" fn host_image_upload(
    ctx: *mut c_void,
    id: u64,
    width: u32,
    height: u32,
    stride: u32,
    pixels: *const u8,
    format: i32,
) -> i32 {
    if pixels.is_null() {
        return 0;
    }
    let Some(app) = app_from_ctx(ctx) else {
        return 0;
    };
    let Some(st) = app.state.as_mut() else {
        return 0;
    };
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || stride < width.saturating_mul(4)
    {
        return 0;
    }
    let Some(need) = (stride as usize).checked_mul(height as usize) else {
        return 0;
    };
    if need > 64 * 1024 * 1024 {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(pixels, need) };
    if st
        .renderer
        .set_extension_image(id, width, height, stride, format, slice)
    {
        1
    } else {
        0
    }
}

unsafe extern "C" fn host_image_remove(ctx: *mut c_void, id: u64) {
    let Some(app) = app_from_ctx(ctx) else {
        return;
    };
    if let Some(st) = app.state.as_mut() {
        st.renderer.remove_extension_image(id);
    }
}

unsafe extern "C" fn host_image_draw(
    ctx: *mut c_void,
    id: u64,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    alpha: f32,
) -> i32 {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return 0;
    }
    let Some(bridge) = bridge_mut(ctx) else {
        return 0;
    };
    if bridge.frame.is_null() || bridge.app.is_null() {
        return 0;
    }
    let frame = unsafe { &mut *bridge.frame };
    let app = unsafe { &mut *bridge.app };
    let Some(st) = app.state.as_ref() else {
        return 0;
    };
    let Some(image) = st.renderer.extension_image(id) else {
        return 0;
    };
    frame.overlay_images.push(ImageDraw {
        image,
        rect: [x, y, w, h],
        uv: [0.0, 0.0, 1.0, 1.0],
        alpha: alpha.clamp(0.0, 1.0),
    });
    1
}

// ---------------------------------------------------------------------------
// App glue
// ---------------------------------------------------------------------------

impl App {
    fn queue_extension_event(&mut self, event: HookEvent) {
        self.extensions.pending.push_back(event);
        if !self.extensions.placeholder {
            self.flush_extension_events();
        }
    }

    fn flush_extension_events(&mut self) {
        let mut budget = 4096usize;
        loop {
            if self.extensions.placeholder || self.extensions.pending.is_empty() {
                break;
            }
            if budget == 0 {
                log::warn!(
                    "extensions: event dispatch limit reached; dropping {} pending event(s)",
                    self.extensions.pending.len()
                );
                self.extensions.pending.clear();
                break;
            }
            budget -= 1;
            let Some(event) = self.extensions.pending.pop_front() else {
                break;
            };
            let mut manager =
                std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
            let app_ptr: *mut App = self;
            manager.bind_app(app_ptr);
            manager.emit_event(&event);
            let mut placeholder = std::mem::replace(&mut self.extensions, manager);
            self.extensions
                .pending
                .extend(placeholder.pending.drain(..));
        }
    }

    pub(crate) fn init_extensions_early(&mut self) {
        let config_path = self.config_path.clone();
        let proxy = self.proxy.clone();
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        manager.install_or_queue(&config_path, proxy);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.extensions.bind_app(app_ptr);
    }

    pub(crate) fn finish_extensions_startup(&mut self) {
        let app_ptr: *mut App = self;
        self.queue_extension_event(HookEvent::Startup);
        self.extensions.bind_app(app_ptr);
    }

    pub(crate) fn shutdown_extensions(&mut self) {
        if self.extensions.loaded.is_empty() {
            self.extensions.pending.clear();
            return;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        manager.call_shutdown();
        let _placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions.pending.clear();
    }

    pub(crate) fn extension_on_key(&mut self, event: &ExtensionKeyEvent) -> bool {
        if self.extensions.loaded.is_empty() {
            return false;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        let consumed = manager.call_key(event);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.flush_extension_events();
        consumed
    }

    pub(crate) fn extension_on_mouse_move(&mut self, x: f32, y: f32, mods: u32) -> bool {
        if self.extensions.loaded.is_empty() {
            return false;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        let consumed = manager.call_mouse_move(x, y, mods);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.flush_extension_events();
        consumed
    }

    pub(crate) fn extension_on_mouse_button(
        &mut self,
        x: f32,
        y: f32,
        button: i32,
        pressed: bool,
        mods: u32,
    ) -> bool {
        if self.extensions.loaded.is_empty() {
            return false;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        let consumed = manager.call_mouse_button(x, y, button, pressed, mods);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.flush_extension_events();
        consumed
    }

    pub(crate) fn extension_on_mouse_wheel(
        &mut self,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        mods: u32,
    ) -> bool {
        if self.extensions.loaded.is_empty() {
            return false;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        let consumed = manager.call_mouse_wheel(x, y, dx, dy, mods);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.flush_extension_events();
        consumed
    }

    pub(crate) fn shell_env_pairs(&self) -> Vec<(String, String)> {
        self.extensions.shell_env_pairs()
    }

    /// Run the raw PTY output filter chain. Returns `false` if an extension
    /// dropped the entire chunk.
    pub(crate) fn extension_filter_pty_output(&mut self, tab_id: u64, bytes: &mut Vec<u8>) -> bool {
        if self.extensions.loaded.is_empty() || bytes.is_empty() {
            return true;
        }
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        manager.call_pty_output(tab_id, bytes);
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        let keep = !bytes.is_empty();
        self.flush_extension_events();
        keep
    }

    pub(crate) fn extension_on_frame(&mut self, now: Instant) {
        let elapsed = self
            .extensions
            .bridge
            .as_ref()
            .map(|b| now.saturating_duration_since(b.start).as_secs_f64())
            .unwrap_or(0.0);
        self.queue_extension_event(HookEvent::Frame(elapsed));
    }

    pub(crate) fn extension_on_render(&mut self, frame: &mut Frame) {
        if self.extensions.loaded.is_empty() {
            return;
        }
        let Some(st) = self.state.as_ref() else {
            return;
        };
        let (width, height) = st.renderer.size();
        let scissor = frame.scissor;
        let info = RskoRenderInfo {
            struct_size: std::mem::size_of::<RskoRenderInfo>() as u32,
            width,
            height,
            cell_width: st.font.cell_w,
            cell_height: st.font.cell_h,
            scale_factor: st.scale_factor,
            overview_open: (self.cube.open || self.cube.anim > 0.001) as i32,
            active_tab_id: self.active_tab,
            grid_x: scissor[0] as f32,
            grid_y: scissor[1] as f32,
            grid_width: scissor[2] as f32,
            grid_height: scissor[3] as f32,
        };
        let frame_ptr: *mut Frame = frame;
        let mut manager = std::mem::replace(&mut self.extensions, ExtensionManager::placeholder());
        let app_ptr: *mut App = self;
        manager.bind_app(app_ptr);
        if let Some(bridge) = manager.bridge.as_mut() {
            bridge.frame = frame_ptr;
        }
        manager.call_render(&info);
        if let Some(bridge) = manager.bridge.as_mut() {
            bridge.frame = std::ptr::null_mut();
        }
        let mut placeholder = std::mem::replace(&mut self.extensions, manager);
        self.extensions
            .pending
            .extend(placeholder.pending.drain(..));
        self.flush_extension_events();
    }

    pub(crate) fn notify_extensions_config_loaded(&mut self) {
        self.queue_extension_event(HookEvent::ConfigLoaded);
    }

    pub(crate) fn notify_extensions_tab_created(&mut self, tab_id: u64) {
        self.queue_extension_event(HookEvent::TabCreated(tab_id));
    }

    pub(crate) fn notify_extensions_tab_closed(&mut self, tab_id: u64) {
        self.queue_extension_event(HookEvent::TabClosed(tab_id));
    }

    pub(crate) fn notify_extensions_tab_activated(&mut self, tab_id: u64) {
        self.queue_extension_event(HookEvent::TabActivated(tab_id));
    }

    pub(crate) fn notify_extensions_title_changed(&mut self, tab_id: u64, title: &str) {
        self.queue_extension_event(HookEvent::TitleChanged(tab_id, title.to_string()));
    }

    pub(crate) fn notify_extensions_cwd_changed(&mut self, tab_id: u64, cwd: &str) {
        self.queue_extension_event(HookEvent::CwdChanged(tab_id, cwd.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_value_roundtrip() {
        let cfg = Config::default();
        let root = config_to_value(&cfg).expect("serialize config");
        assert_eq!(
            config_value_to_text(get_dotted(&root, "font.size").unwrap()),
            "14"
        );
        assert_eq!(
            config_value_to_text(get_dotted(&root, "ui.animations").unwrap()),
            "true"
        );
        let mut root = root;
        let parsed = parse_user_toml_value("2.5").unwrap();
        assert!(set_dotted(&mut root, "font.line_height", parsed));
        let text = toml::to_string(&root).unwrap();
        let new_cfg = Config::parse_text(&text).unwrap();
        assert!((new_cfg.font.line_height - 2.5).abs() < f32::EPSILON);

        let color = parse_user_toml_value("#112233").unwrap();
        assert_eq!(color.as_str(), Some("#112233"));
        assert!(set_dotted(&mut root, "colors.background", color));
        let text = toml::to_string(&root).unwrap();
        let new_cfg = Config::parse_text(&text).unwrap();
        assert_eq!(new_cfg.colors.background.as_deref(), Some("#112233"));
        assert!(!set_dotted(
            &mut root,
            "no.such.key",
            toml::Value::Boolean(true)
        ));
    }

    #[test]
    fn updated_config_handles_optional_and_unknown_keys() {
        let cfg = Config::default();
        let changed = updated_config(&cfg, "colors.background", "#112233").unwrap();
        assert_eq!(changed.colors.background.as_deref(), Some("#112233"));
        let changed = updated_config(&changed, "window.title", "my extension").unwrap();
        assert_eq!(changed.window.title, "my extension");
        let changed = updated_config(&changed, "ui.overview_style", "cube").unwrap();
        assert_eq!(
            changed.ui.overview_style,
            crate::config::OverviewStyle::Cube
        );
        assert!(updated_config(&cfg, "no.such.key", "1").is_err());
        assert!(updated_config(&cfg, "font.size", "not-a-number").is_err());
        assert!(updated_config(&cfg, "window.opacity", "9.0").is_err());
    }

    #[test]
    fn config_value_arrays_and_strings() {
        let value = parse_user_toml_value("[\"a\", \"b\"]").unwrap();
        assert_eq!(config_value_to_text(&value), "[\"a\", \"b\"]");
        let quoted = parse_user_toml_value("\"hello world\"").unwrap();
        assert_eq!(quoted.as_str(), Some("hello world"));
        let raw = parse_user_toml_value("hello world").unwrap();
        assert_eq!(raw.as_str(), Some("hello world"));
    }
}
