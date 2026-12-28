//! C ABI shared with extensions (see `include/rsko_ext.h` and `sdk/rsko-ext`).
//!
//! SPDX-License-Identifier: MPL-2.0

#![allow(dead_code)]

use std::ffi::{c_char, c_void};

pub const ABI_VERSION: u32 = 1;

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
}

pub type HookSimpleFn = unsafe extern "C" fn(*mut c_void);
pub type HookFrameFn = unsafe extern "C" fn(*mut c_void, f64);
pub type HookRenderFn = unsafe extern "C" fn(*mut c_void, *const RskoRenderInfo);
pub type HookKeyFn = unsafe extern "C" fn(*mut c_void, *const RskoKeyEvent) -> i32;
pub type HookPtyOutputFn =
    unsafe extern "C" fn(*mut c_void, u64, *mut u8, *mut usize, usize) -> i32;
pub type HookTabEventFn = unsafe extern "C" fn(*mut c_void, u64);
pub type HookStringEventFn = unsafe extern "C" fn(*mut c_void, u64, *const c_char);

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
}

#[repr(C)]
pub struct RskoExtensionInfo {
    pub abi_version: u32,
    pub name: *const c_char,
    pub hooks: *const RskoExtensionHooks,
}

pub type ExtensionEntryFn = unsafe extern "C" fn(*const RskoHostApi) -> *const RskoExtensionInfo;
