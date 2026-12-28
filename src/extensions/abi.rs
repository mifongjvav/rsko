//! C ABI shared with extensions (see `include/rsko_ext.h` and `sdk/rsko-ext`).
//!
//! SPDX-License-Identifier: MPL-2.0

#![allow(dead_code)]

use std::ffi::{c_char, c_void};

pub const ABI_VERSION: u32 = 2;

pub const MOD_SHIFT: u32 = 1 << 0;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_SUPER: u32 = 1 << 3;

pub const LOG_TRACE: i32 = 0;
pub const LOG_DEBUG: i32 = 1;
pub const LOG_INFO: i32 = 2;
pub const LOG_WARN: i32 = 3;
pub const LOG_ERROR: i32 = 4;

pub const KEY_PRESS: i32 = 0;
pub const KEY_REPEAT: i32 = 1;
pub const KEY_RELEASE: i32 = 2;

pub const MOUSE_BUTTON_LEFT: i32 = 0;
pub const MOUSE_BUTTON_MIDDLE: i32 = 1;
pub const MOUSE_BUTTON_RIGHT: i32 = 2;
pub const MOUSE_BUTTON_BACK: i32 = 3;
pub const MOUSE_BUTTON_FORWARD: i32 = 4;
pub const MOUSE_BUTTON_OTHER: i32 = 5;

pub const IMAGE_FORMAT_RGBA8: i32 = 0;
pub const IMAGE_FORMAT_BGRA8: i32 = 1;

pub type HostLogFn = unsafe extern "C" fn(*mut c_void, i32, *const c_char);
pub type HostConfigGetFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, usize) -> usize;
pub type HostConfigSetFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32;
pub type HostTabCountFn = unsafe extern "C" fn(*mut c_void) -> u32;
pub type HostActiveTabIdFn = unsafe extern "C" fn(*mut c_void) -> u64;
pub type HostTabIdAtFn = unsafe extern "C" fn(*mut c_void, u32) -> u64;
pub type HostTabInfoFn =
    unsafe extern "C" fn(*mut c_void, u64, *const c_char, *mut c_char, usize) -> usize;
pub type HostNewTabFn = unsafe extern "C" fn(*mut c_void) -> u64;
pub type HostTabActionFn = unsafe extern "C" fn(*mut c_void, u64) -> i32;
pub type HostWriteActiveFn = unsafe extern "C" fn(*mut c_void, *const u8, usize) -> usize;
pub type HostWriteTabFn = unsafe extern "C" fn(*mut c_void, u64, *const u8, usize) -> usize;
pub type HostSetTitleFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> i32;
pub type HostRequestRedrawFn = unsafe extern "C" fn(*mut c_void);
pub type HostCopyClipboardFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> i32;
pub type HostDrawRectFn = unsafe extern "C" fn(*mut c_void, f32, f32, f32, f32, f32, u32);
pub type HostDrawTextFn = unsafe extern "C" fn(*mut c_void, f32, f32, *const c_char, u32, i32, i32);
pub type HostSetShellEnvFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> i32;
pub type HostWakeFn = unsafe extern "C" fn(*mut c_void);
pub type HostImageUploadFn =
    unsafe extern "C" fn(*mut c_void, u64, u32, u32, u32, *const u8, i32) -> i32;
pub type HostImageRemoveFn = unsafe extern "C" fn(*mut c_void, u64);
pub type HostImageDrawFn = unsafe extern "C" fn(*mut c_void, u64, f32, f32, f32, f32, f32) -> i32;

#[repr(C)]
pub struct RskoHostApi {
    pub abi_version: u32,
    pub struct_size: u32,
    pub ctx: *mut c_void,
    pub log: Option<HostLogFn>,
    pub config_get: Option<HostConfigGetFn>,
    pub config_set: Option<HostConfigSetFn>,
    pub tab_count: Option<HostTabCountFn>,
    pub active_tab_id: Option<HostActiveTabIdFn>,
    pub tab_id_at: Option<HostTabIdAtFn>,
    pub tab_info: Option<HostTabInfoFn>,
    pub new_tab: Option<HostNewTabFn>,
    pub close_tab: Option<HostTabActionFn>,
    pub activate_tab: Option<HostTabActionFn>,
    pub write_active_input: Option<HostWriteActiveFn>,
    pub write_tab_input: Option<HostWriteTabFn>,
    pub set_window_title: Option<HostSetTitleFn>,
    pub request_redraw: Option<HostRequestRedrawFn>,
    pub copy_clipboard: Option<HostCopyClipboardFn>,
    pub draw_rect: Option<HostDrawRectFn>,
    pub draw_text: Option<HostDrawTextFn>,
    pub set_shell_env: Option<HostSetShellEnvFn>,
    pub wake: Option<HostWakeFn>,
    pub image_upload: Option<HostImageUploadFn>,
    pub image_remove: Option<HostImageRemoveFn>,
    pub image_draw: Option<HostImageDrawFn>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RskoKeyEvent {
    pub struct_size: u32,
    pub mods: u32,
    pub kind: i32,
    pub keypad: i32,
    pub key: *const c_char,
    pub text: *const c_char,
    /// Linux evdev keycode / scancode when available, otherwise 0.
    pub keycode: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RskoRenderInfo {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub cell_width: f32,
    pub cell_height: f32,
    pub scale_factor: f32,
    pub overview_open: i32,
    pub active_tab_id: u64,
    /// Terminal grid clip rectangle in physical pixels.
    pub grid_x: f32,
    pub grid_y: f32,
    pub grid_width: f32,
    pub grid_height: f32,
}

pub type HookSimpleFn = unsafe extern "C" fn(*mut c_void);
pub type HookFrameFn = unsafe extern "C" fn(*mut c_void, f64);
pub type HookRenderFn = unsafe extern "C" fn(*mut c_void, *const RskoRenderInfo);
pub type HookKeyFn = unsafe extern "C" fn(*mut c_void, *const RskoKeyEvent) -> i32;
pub type HookPtyOutputFn =
    unsafe extern "C" fn(*mut c_void, u64, *mut u8, *mut usize, usize) -> i32;
pub type HookTabEventFn = unsafe extern "C" fn(*mut c_void, u64);
pub type HookStringEventFn = unsafe extern "C" fn(*mut c_void, u64, *const c_char);
pub type HookMouseMoveFn = unsafe extern "C" fn(*mut c_void, f32, f32, u32) -> i32;
pub type HookMouseButtonFn = unsafe extern "C" fn(*mut c_void, f32, f32, i32, i32, u32) -> i32;
pub type HookMouseWheelFn = unsafe extern "C" fn(*mut c_void, f32, f32, f32, f32, u32) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RskoExtensionHooks {
    pub struct_size: u32,
    pub user_data: *mut c_void,
    pub on_startup: Option<HookSimpleFn>,
    pub on_shutdown: Option<HookSimpleFn>,
    pub on_config_loaded: Option<HookSimpleFn>,
    pub on_frame: Option<HookFrameFn>,
    pub on_render: Option<HookRenderFn>,
    pub on_key: Option<HookKeyFn>,
    pub on_pty_output: Option<HookPtyOutputFn>,
    pub on_tab_created: Option<HookTabEventFn>,
    pub on_tab_closed: Option<HookTabEventFn>,
    pub on_tab_activated: Option<HookTabEventFn>,
    pub on_title_changed: Option<HookStringEventFn>,
    pub on_cwd_changed: Option<HookStringEventFn>,
    /// Called once right after the extension is loaded and before the PTY
    /// shell is spawned. Only early-safe host calls (log/config/set_shell_env/
    /// wake) should be used here.
    pub on_early_init: Option<HookSimpleFn>,
    pub on_mouse_move: Option<HookMouseMoveFn>,
    pub on_mouse_button: Option<HookMouseButtonFn>,
    pub on_mouse_wheel: Option<HookMouseWheelFn>,
}

#[repr(C)]
pub struct RskoExtensionInfo {
    pub abi_version: u32,
    pub name: *const c_char,
    pub hooks: *const RskoExtensionHooks,
}

pub type ExtensionEntryFn = unsafe extern "C" fn(*const RskoHostApi) -> *const RskoExtensionInfo;
