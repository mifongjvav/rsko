//! Application state, window lifecycle, event dispatch and animation driver.
//!
//! SPDX-License-Identifier: MPL-2.0

mod anim;
mod background;
mod clipboard;
mod cube;
mod cursor;
mod fade;
mod input;
mod links;
mod render;
mod vfx;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

#[inline]
pub(super) fn instant_ago(dur: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(dur).unwrap_or(now)
}

#[inline]
pub(super) fn instant_sub(now: Instant, dur: Duration) -> Instant {
    now.checked_sub(dur).unwrap_or(now)
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn_terminal_shader_compile(
    proxy: EventLoopProxy<UserEvent>,
    tab_id: u64,
    req: crate::term::shaders::ShaderCompileRequest,
) {
    std::thread::spawn(move || {
        let result = crate::term::shaders::compile_glsl_with_mode(&req.source, &req.mode);
        let _ = proxy.send_event(UserEvent::ShaderCompiled {
            tab_id,
            uid: req.uid,
            result,
        });
    });
}

#[cfg(target_arch = "wasm32")]
fn compile_pending_terminal_shaders(term: &mut crate::term::Terminal) {
    for req in term.take_pending_shader_compiles() {
        let result = crate::term::shaders::compile_glsl_with_mode(&req.source, &req.mode);
        let _ = term.shaders.finish_compile(req.uid, result);
    }
}

#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
#[cfg(not(target_arch = "wasm32"))]
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::{MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::ModifiersState;
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
#[cfg(windows)]
use winit::platform::windows::WindowAttributesExtWindows;
use winit::window::{CursorIcon, Window};
#[cfg(not(target_arch = "wasm32"))]
use winit::window::{Icon as WinitIcon, Theme as WinitTheme};

#[cfg(not(target_arch = "wasm32"))]
use crate::config::WindowBackdrop;
use crate::config::{
    Config, CursorBlinkStyle, CursorShapeConfig, FrameRate, LinkClickMode, OverviewStyle,
};
use crate::font::FontEngine;
use crate::keybindings::{KeybindingsConfig, ShortcutStyle};
use crate::pty::{PtySession, UserEvent};
use crate::renderer::Renderer;
use crate::search::SearchState;
use crate::term::input::Mods;

use crate::term::{CursorShape, Terminal};
use crate::theme::Theme;
use cursor::CursorAnim;
use fade::TextFade;
use vfx::VfxSystem;

/// Wait for interactive window resizes to pause before reflowing the active
/// terminal and sending the new dimensions to the shell. Reflowing and
/// signaling the shell on every resize event races shell prompt redraws
/// (notably fish + Tide) and leaves prompt fragments behind; coalescing to one
/// final resize mirrors foot's `resize-delay-ms` behavior.
const ACTIVE_RESIZE_DELAY: Duration = Duration::from_millis(100);

// -------------------------------------------------------------------------
// Small UI state types
// -------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GridPos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub anchor: GridPos,
    pub head: GridPos,
}

impl Selection {
    pub fn normalized(&self) -> (GridPos, GridPos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DragSel {
    pub anchor: GridPos,
    pub head: GridPos,
    pub has_range: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollAnim {
    pub visual: f32,
    pub target: f32,
    /// Velocity (lines/s) for the under-damped spring used by elastic mode.
    pub vel: f32,
    /// Whether the current motion may use the elastic spring. Only automatic
    /// output scrolling sets this; manual wheel/keyboard scrolling keeps the
    /// non-bouncing ease so it does not feel dizzy.
    pub elastic: bool,
    /// Skip decay for the first rendered frame after a fresh output-scroll
    /// impulse so an idle gap before the impulse does not eat the animation.
    pub skip_decay: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchHover {
    None,
    Prev,
    Next,
    Close,
    Regex,
    Case,
    WholeWord,
    Scope,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SearchHits {
    pub prev: [f32; 4],
    pub next: [f32; 4],
    pub close: [f32; 4],
    pub regex: [f32; 4],
    pub case: [f32; 4],
    pub whole_word: [f32; 4],
    pub scope: [f32; 4],
    pub bar: [f32; 4],
}

impl SearchHits {
    fn contains(rect: [f32; 4], x: f32, y: f32) -> bool {
        rect[2] > 0.0
            && rect[3] > 0.0
            && x >= rect[0]
            && x <= rect[0] + rect[2]
            && y >= rect[1]
            && y <= rect[1] + rect[3]
    }
    pub fn hit(&self, x: f32, y: f32) -> Option<SearchHover> {
        if Self::contains(self.close, x, y) {
            Some(SearchHover::Close)
        } else if Self::contains(self.prev, x, y) {
            Some(SearchHover::Prev)
        } else if Self::contains(self.next, x, y) {
            Some(SearchHover::Next)
        } else if Self::contains(self.regex, x, y) {
            Some(SearchHover::Regex)
        } else if Self::contains(self.case, x, y) {
            Some(SearchHover::Case)
        } else if Self::contains(self.whole_word, x, y) {
            Some(SearchHover::WholeWord)
        } else if Self::contains(self.scope, x, y) {
            Some(SearchHover::Scope)
        } else if Self::contains(self.bar, x, y) {
            Some(SearchHover::None)
        } else {
            None
        }
    }
    pub fn in_bar(&self, x: f32, y: f32) -> bool {
        Self::contains(self.bar, x, y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Copy,
    Paste,
    SelectAll,
    OpenLink,
    CopyPath,
    CopyOutput,
    Find,
    Overview,
    ClearScrollback,
}

#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub label: &'static str,
    pub shortcut: String,
    pub action: Option<MenuAction>,
    pub enabled: bool,
}

pub fn menu_entries(
    has_selection: bool,
    link: Option<&HoverLink>,
    open_urls: bool,
    has_output: bool,
    keybinds: &KeybindingsConfig,
) -> Vec<MenuEntry> {
    let copy_shortcut = if keybinds.style == ShortcutStyle::Windows {
        "Ctrl+C".to_string()
    } else {
        keybinds.copy.first().to_string()
    };
    let mut entries = vec![
        MenuEntry {
            label: "复制",
            shortcut: copy_shortcut,
            action: Some(MenuAction::Copy),
            enabled: has_selection,
        },
        MenuEntry {
            label: "粘贴",
            shortcut: keybinds.paste.first().to_string(),
            action: Some(MenuAction::Paste),
            enabled: true,
        },
        MenuEntry {
            label: "全选",
            shortcut: keybinds.select_all.first().to_string(),
            action: Some(MenuAction::SelectAll),
            enabled: true,
        },
    ];
    if let Some(link) = link {
        entries.push(MenuEntry {
            label: if link.is_path {
                "打开路径"
            } else {
                "打开链接"
            },
            shortcut: keybinds.open_link.first().to_string(),
            action: Some(MenuAction::OpenLink),
            enabled: open_urls,
        });
        entries.push(MenuEntry {
            label: if link.is_path {
                "复制路径"
            } else {
                "复制链接"
            },
            shortcut: keybinds.copy_path.first().to_string(),
            action: Some(MenuAction::CopyPath),
            enabled: true,
        });
    }
    if has_output {
        entries.push(MenuEntry {
            label: "复制命令输出",
            shortcut: keybinds.copy_output.first().to_string(),
            action: Some(MenuAction::CopyOutput),
            enabled: true,
        });
    }
    entries.extend([
        MenuEntry {
            label: "查找…",
            shortcut: keybinds.find.first().to_string(),
            action: Some(MenuAction::Find),
            enabled: true,
        },
        MenuEntry {
            label: "概览…",
            shortcut: keybinds.overview.first().to_string(),
            action: Some(MenuAction::Overview),
            enabled: true,
        },
        MenuEntry {
            label: "",
            shortcut: String::new(),
            action: None,
            enabled: false,
        },
        MenuEntry {
            label: "清除回滚历史",
            shortcut: String::new(),
            action: Some(MenuAction::ClearScrollback),
            enabled: true,
        },
    ]);
    entries
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    /// Anchor position (physical pixels) where the right click happened.
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub entries: Vec<MenuEntry>,
    /// Link/path under the pointer when the menu opened.
    pub link: Option<HoverLink>,
    /// Line under the pointer when the menu opened (for command output copy).
    pub block_line: usize,
    /// Index of the hovered / keyboard-selected entry.
    pub hover: Option<usize>,
    /// Clickable rectangles computed during rendering: x, y, w, h, entry index.
    pub rects: Vec<(f32, f32, f32, f32, usize)>,
}

impl ContextMenu {
    pub fn step(&mut self, forward: bool) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        let mut idx = self.hover;
        for _ in 0..count {
            idx = Some(match (idx, forward) {
                (Some(i), true) => (i + 1) % count,
                (Some(i), false) => (i + count - 1) % count,
                (None, true) => 0,
                (None, false) => count - 1,
            });
            if let Some(i) = idx {
                if let Some(e) = self.entries.get(i) {
                    if e.action.is_some() && e.enabled {
                        self.hover = Some(i);
                        return;
                    }
                }
            }
        }
    }
}

/// In-window confirmation shown after background extension installation
/// finishes. The modal asks whether to restart rsko to load/apply changes.
#[derive(Debug, Clone, Default)]
pub struct RestartPrompt {
    /// Enabled extensions that were installed/updated in the background.
    pub ready: Vec<String>,
    /// Number of extension entries whose install failed in the same batch.
    pub failed: usize,
    /// Currently hovered button (`0` = restart, `1` = later).
    pub hover: Option<u8>,
    /// Clickable rectangles computed at render time: x, y, w, h, action id.
    pub rects: Vec<(f32, f32, f32, f32, u8)>,
}

impl RestartPrompt {
    pub fn hit(&self, x: f32, y: f32) -> Option<u8> {
        self.rects.iter().find_map(|&(rx, ry, rw, rh, id)| {
            (x >= rx && x <= rx + rw && y >= ry && y <= ry + rh).then_some(id)
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HoverLink {
    pub line: usize,
    pub start_col: usize,
    pub end_col: usize,
    /// URL or resolved absolute path passed to the opener.
    pub url: String,
    /// On-screen path/URL text used when copying.
    pub raw: String,
    /// True for local filesystem paths, false for URLs/OSC 8 links.
    pub is_path: bool,
}

pub struct LaunchOptions {
    pub cwd: Option<PathBuf>,
    pub command: Vec<String>,
}

#[cfg(windows)]
mod win_backdrop {
    //! Windows 11 DWM system backdrop (Mica / Mica Alt / Acrylic) with an
    //! automatic Windows 10 Acrylic fallback through SetWindowCompositionAttribute.

    use std::ffi::c_void;

    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    use crate::config::WindowBackdrop;

    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct WindowCompositionAttributeData {
        attrib: u32,
        pv_data: *mut c_void,
        cb_data: usize,
    }

    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(*mut c_void, *mut WindowCompositionAttributeData) -> i32;

    const WCA_ACCENT_POLICY: u32 = 19;
    const ACCENT_DISABLED: u32 = 0;
    const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;
    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_MAINWINDOW: i32 = 2;
    const DWMSBT_TRANSIENTWINDOW: i32 = 3;
    const DWMSBT_TABBEDWINDOW: i32 = 4;

    fn hwnd(window: &Window) -> Option<*mut c_void> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut c_void),
            _ => None,
        }
    }

    fn system_value(backdrop: WindowBackdrop) -> i32 {
        match backdrop {
            WindowBackdrop::None => DWMSBT_NONE,
            WindowBackdrop::Mica => DWMSBT_MAINWINDOW,
            WindowBackdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
            WindowBackdrop::Acrylic => DWMSBT_TRANSIENTWINDOW,
        }
    }

    unsafe fn set_accent(hwnd: *mut c_void, state: u32, flags: u32, gradient: u32) -> bool {
        let module = unsafe { GetModuleHandleA(c"user32.dll".as_ptr().cast()) };
        if module.is_null() {
            return false;
        }
        let Some(proc) =
            (unsafe { GetProcAddress(module, c"SetWindowCompositionAttribute".as_ptr().cast()) })
        else {
            return false;
        };
        let func: SetWindowCompositionAttributeFn = unsafe { std::mem::transmute(proc) };
        let mut policy = AccentPolicy {
            accent_state: state,
            accent_flags: flags,
            gradient_color: gradient,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttributeData {
            attrib: WCA_ACCENT_POLICY,
            pv_data: &mut policy as *mut _ as *mut c_void,
            cb_data: std::mem::size_of::<AccentPolicy>(),
        };
        unsafe { func(hwnd, &mut data) != 0 }
    }

    #[repr(C)]
    struct OsVersionInfoW {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }

    /// True on Windows 11 22H2+ (build 22621+), where the official DWM
    /// SYSTEMBACKDROP_TYPE material API is available and does not leak blur
    /// outside the window frame.
    pub fn supports_system_backdrop() -> bool {
        type RtlGetVersionFn = unsafe extern "system" fn(*mut OsVersionInfoW) -> i32;
        let module = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr().cast()) };
        if module.is_null() {
            return false;
        }
        let Some(proc) = (unsafe { GetProcAddress(module, c"RtlGetVersion".as_ptr().cast()) })
        else {
            return false;
        };
        let func: RtlGetVersionFn = unsafe { std::mem::transmute(proc) };
        let mut info = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        let status = unsafe { func(&mut info) };
        status == 0 && info.build >= 22621
    }

    pub fn apply(window: &Window, backdrop: WindowBackdrop) {
        let Some(hwnd) = hwnd(window) else {
            return;
        };
        if backdrop == WindowBackdrop::None {
            let none = system_value(WindowBackdrop::None);
            unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE as u32,
                    &none as *const i32 as *const c_void,
                    std::mem::size_of::<i32>() as u32,
                );
                set_accent(hwnd, ACCENT_DISABLED, 0, 0);
            }
            return;
        }

        if supports_system_backdrop() {
            let value = system_value(backdrop);
            let hr = unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE as u32,
                    &value as *const i32 as *const c_void,
                    std::mem::size_of::<i32>() as u32,
                )
            };
            if hr >= 0 {
                unsafe {
                    set_accent(hwnd, ACCENT_DISABLED, 0, 0);
                }
                return;
            }
        }

        // Windows 10 fallback: Acrylic backdrop via the user32 composition API.
        // The window is frameless in this mode (custom titlebar) so the accent
        // blur cannot leak into the standard frame/shadow region.
        // ABGR gradient; a tiny alpha is required for Acrylic to stay enabled,
        // while the terminal paints its own themed background with `opacity`.
        let gradient = 0x0100_0000u32;
        let ok = unsafe { set_accent(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, 0, gradient) };
        if !ok {
            unsafe {
                set_accent(hwnd, ACCENT_ENABLE_BLURBEHIND, 2, 0);
            }
        }
    }
}

/// On Windows 10 (or pre-22H2 Windows 11) DWM has no system backdrop API, so
/// we fall back to the classic Acrylic accent API. That API leaks outside a
/// standard decorated window frame, therefore use a frameless window with a
/// lightweight client-side titlebar whenever the native backdrop is missing.
fn custom_titlebar_for(cfg: &Config) -> bool {
    if !cfg.window.decorations {
        return false;
    }
    #[cfg(windows)]
    {
        cfg.window.backdrop != WindowBackdrop::None && !win_backdrop::supports_system_backdrop()
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        false
    }
}

fn frameless_for(cfg: &Config) -> bool {
    !cfg.window.decorations || custom_titlebar_for(cfg)
}

fn titlebar_height_for(custom: bool, scale: f32) -> f32 {
    if custom {
        (30.0 * scale).round().max(24.0)
    } else {
        0.0
    }
}

// -------------------------------------------------------------------------
// State
// -------------------------------------------------------------------------

pub struct State {
    pub renderer: Renderer,
    pub font: FontEngine,
    pub term: Terminal,
    pub parser: vte::Parser,
    pub pty: PtySession,

    pub scale_factor: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    /// Height of the client-side custom titlebar (0 when using native frame
    /// or hidden decorations).
    pub titlebar_h: f32,
    pub titlebar_hover: Option<u8>,
    pub cols: usize,
    pub rows: usize,

    pub now: Instant,
    pub last_frame: Instant,

    pub scroll: ScrollAnim,
    pub scroll_accum: f32,
    pub zoom_accum: f32,
    pub scrollbar_alpha: f32,
    pub last_scroll_activity: Instant,

    pub cursor: CursorAnim,
    pub vfx: VfxSystem,
    pub text_fade: TextFade,
    /// Foreground process name of this tab's PTY (Linux), used to disable
    /// text fade-in for configured apps such as cava.
    pub foreground_app: Option<String>,
    pub blink_origin: Instant,
    pub search_blink_origin: Instant,
    /// Blink phases as of the last rendered frame, used by the event loop to
    /// notice when a scheduled blink boundary has been reached.
    pub last_cursor_phase: bool,
    pub last_search_phase: bool,
    pub last_text_blink_slow: bool,
    pub last_text_blink_fast: bool,
    pub text_blink_origin: Instant,
    /// Deadline for new-content rendering while synchronized output (mode
    /// 2026) is active; `None` once disabled or after a timeout fallback.
    pub sync_deadline: Option<Instant>,

    pub focused: bool,
    pub mods: Mods,
    pub ime_preedit: String,

    pub selection: Option<Selection>,
    pub drag: Option<DragSel>,
    pub last_click: Option<(Instant, f32, f32, MouseButton, u8)>,

    pub search: SearchState,
    pub search_anim: f32,
    pub search_hover: SearchHover,
    pub search_hits: SearchHits,

    pub menu: Option<ContextMenu>,
    pub menu_anim: f32,

    pub hover_url: Option<HoverLink>,
    pub cursor_icon: CursorIcon,
    pub last_mouse_pos: Option<(f32, f32)>,
    pub reported_buttons: u8,
    pub last_motion_cell: Option<(usize, usize)>,

    pub last_epoch: u64,
    pub last_title: String,
    pub clipboard_cache: String,
    pub primary_cache: String,
}

/// State belonging to one terminal tab. The active tab's fields live directly
/// in `State` (so the rendering/input code stays flat); inactive tabs store
/// this snapshot and are swapped in/out on tab switches.
pub struct TabSession {
    pub id: u64,
    pub term: Terminal,
    pub parser: vte::Parser,
    pub pty: PtySession,
    pub scroll: ScrollAnim,
    pub scrollbar_alpha: f32,
    pub last_scroll_activity: Instant,
    pub cursor: CursorAnim,
    pub vfx: VfxSystem,
    pub text_fade: TextFade,
    pub blink_origin: Instant,
    pub search_blink_origin: Instant,
    pub last_cursor_phase: bool,
    pub last_search_phase: bool,
    pub selection: Option<Selection>,
    pub drag: Option<DragSel>,
    pub last_click: Option<(Instant, f32, f32, MouseButton, u8)>,
    pub search: SearchState,
    pub search_hits: SearchHits,
    pub last_epoch: u64,
    pub last_title: String,
    pub clipboard_cache: String,
    pub primary_cache: String,
    pub sync_deadline: Option<Instant>,
}

impl State {
    pub fn refresh_foreground_app(&mut self) {
        let app = self.pty.foreground_process_name();
        if app != self.foreground_app {
            log::debug!("foreground app: {app:?}");
            self.foreground_app = app;
        }
    }

    pub fn text_fade_disabled_for_app(&self, cfg: &Config) -> bool {
        cfg.ui
            .text_fade_disabled_for(self.foreground_app.as_deref())
    }

    /// Replace the active tab's fields with `new`, returning the previous
    /// active tab's session under `old_id`.
    pub fn swap_session(&mut self, old_id: u64, new: TabSession) -> TabSession {
        TabSession {
            id: old_id,
            term: std::mem::replace(&mut self.term, new.term),
            parser: std::mem::replace(&mut self.parser, new.parser),
            pty: std::mem::replace(&mut self.pty, new.pty),
            scroll: std::mem::replace(&mut self.scroll, new.scroll),
            scrollbar_alpha: std::mem::replace(&mut self.scrollbar_alpha, new.scrollbar_alpha),
            last_scroll_activity: std::mem::replace(
                &mut self.last_scroll_activity,
                new.last_scroll_activity,
            ),
            cursor: std::mem::replace(&mut self.cursor, new.cursor),
            vfx: std::mem::replace(&mut self.vfx, new.vfx),
            text_fade: std::mem::replace(&mut self.text_fade, new.text_fade),
            blink_origin: std::mem::replace(&mut self.blink_origin, new.blink_origin),
            search_blink_origin: std::mem::replace(
                &mut self.search_blink_origin,
                new.search_blink_origin,
            ),
            last_cursor_phase: std::mem::replace(
                &mut self.last_cursor_phase,
                new.last_cursor_phase,
            ),
            last_search_phase: std::mem::replace(
                &mut self.last_search_phase,
                new.last_search_phase,
            ),
            selection: std::mem::replace(&mut self.selection, new.selection),
            drag: std::mem::replace(&mut self.drag, new.drag),
            last_click: std::mem::replace(&mut self.last_click, new.last_click),
            search: std::mem::replace(&mut self.search, new.search),
            search_hits: std::mem::replace(&mut self.search_hits, new.search_hits),
            last_epoch: std::mem::replace(&mut self.last_epoch, new.last_epoch),
            last_title: std::mem::replace(&mut self.last_title, new.last_title),
            clipboard_cache: std::mem::replace(&mut self.clipboard_cache, new.clipboard_cache),
            primary_cache: std::mem::replace(&mut self.primary_cache, new.primary_cache),
            sync_deadline: std::mem::replace(&mut self.sync_deadline, new.sync_deadline),
        }
    }
}

pub struct ImportedTab {
    pub terminal: Terminal,
    pub fd: i32,
    pub pid: Option<u32>,
}

pub struct App {
    pub config: Config,
    pub config_path: std::path::PathBuf,
    pub config_text: String,
    pub next_config_poll: Instant,
    pub launch: LaunchOptions,
    pub window: Option<Arc<Window>>,
    pub state: Option<State>,
    pub proxy: EventLoopProxy<UserEvent>,
    pub gpu_power: String,
    /// Font engine preloaded (and inherited across fork) from `--server`.
    pub preloaded_font: Option<FontEngine>,
    /// Tab order (IDs) shown in the cube switcher.
    pub tabs: Vec<u64>,
    pub active_tab: u64,
    pub next_tab_id: u64,
    pub inactive_tabs: HashMap<u64, TabSession>,
    pub cube: cube::CubeState,
    /// Visual style of the tab overview (stack cards or 3D cube).
    pub overview_style: OverviewStyle,
    /// Client-side custom titlebar active (Windows 10 Acrylic fallback).
    pub custom_titlebar: bool,
    pub last_titlebar_click: Option<Instant>,
    pub quit_requested: bool,
    pub last_preview_update: Instant,
    /// Round-robin cursor for incremental cube preview rendering.
    pub preview_cursor: usize,
    /// Tabs whose preview content changed since the last preview render.
    pub preview_dirty: HashSet<u64>,
    /// Remaining jittered TAA frames to render after cube motion settles.
    pub taa_frames_left: u32,
    pub taa_frame: u32,
    pub taa_was_moving: bool,
    pub taa_reset_pending: bool,
    /// Fixed-cadence frame pacing state (see `[ui] frame_pacing/frame_rate`).
    pub next_frame_at: Option<Instant>,
    pub frame_requested: bool,
    pub frame_dirty: bool,
    /// Reusable Frame buffers (avoids reallocating vertex vectors per frame).
    pub frame_scratch: Option<crate::renderer::Frame>,
    /// Current monitor refresh rate in millihertz for `frame_rate = "display"`.
    pub display_refresh_mhz: Option<u32>,
    /// Latest window size waiting to be applied to the active tab after the
    /// interactive resize settles.
    pub pending_window_size: Option<(u32, u32)>,
    /// Deadline for applying `pending_window_size`.
    pub active_resize_due: Option<Instant>,
    /// Deferred resize of inactive tabs while the window is being resized.
    pub inactive_resize_due: Option<Instant>,
    /// Remaining inactive tab ids to resize incrementally after a resize.
    pub inactive_resize_queue: Vec<u64>,
    /// Direct in-place tab-content rotation (Ctrl+Shift+Left/Right).
    pub tab_rotate: Option<cube::TabRotate>,
    /// Installed/loaded native extensions (see `src/extensions`).
    pub extensions: crate::extensions::ExtensionManager,
    /// Modal confirmation after background extension installation completes.
    pub restart_prompt: Option<RestartPrompt>,
    /// Configurable per-tab backgrounds (image / GLSL / video).
    pub background: background::BackgroundManager,
    pub imported_tab: Option<ImportedTab>,
    #[cfg(unix)]
    pub pending_drop: Option<crate::tab_transfer::PendingDrop>,
    #[cfg(unix)]
    pub drop_seq: u64,
    #[cfg(unix)]
    pub last_drop_scan: Instant,
    #[cfg(target_arch = "wasm32")]
    pub web_init_result: Option<Rc<RefCell<Option<Result<Renderer, String>>>>>,
    /// winit-web emits KeyboardInput before ModifiersChanged for the same DOM
    /// event, so key events are briefly buffered until modifiers catch up.
    #[cfg(target_arch = "wasm32")]
    pub pending_wasm_keys: std::collections::VecDeque<winit::event::KeyEvent>,
}

impl App {
    pub fn new(
        config: Config,
        config_path: std::path::PathBuf,
        launch: LaunchOptions,
        proxy: EventLoopProxy<UserEvent>,
        preloaded_font: Option<FontEngine>,
        imported_tab: Option<ImportedTab>,
    ) -> Self {
        let config_text = std::fs::read_to_string(&config_path).unwrap_or_default();
        let overview_style = config.ui.overview_style;
        let extensions = crate::extensions::ExtensionManager::new(proxy.clone());
        let background = background::BackgroundManager::new(proxy.clone(), &config_path);
        Self {
            config,
            config_path,
            config_text,
            next_config_poll: Instant::now() + Duration::from_millis(400),
            launch,
            window: None,
            state: None,
            proxy,
            gpu_power: std::env::var("RSKO_GPU_POWER").unwrap_or_else(|_| "high".into()),
            preloaded_font,
            tabs: Vec::new(),
            active_tab: 0,
            next_tab_id: 1,
            inactive_tabs: HashMap::new(),
            cube: cube::CubeState::default(),
            overview_style,
            custom_titlebar: false,
            last_titlebar_click: None,
            quit_requested: false,
            last_preview_update: instant_ago(Duration::from_secs(10)),
            preview_cursor: 0,
            preview_dirty: HashSet::new(),
            taa_frames_left: 0,
            taa_frame: 0,
            taa_was_moving: false,
            taa_reset_pending: false,
            next_frame_at: None,
            frame_requested: false,
            frame_dirty: false,
            frame_scratch: None,
            display_refresh_mhz: None,
            pending_window_size: None,
            active_resize_due: None,
            inactive_resize_due: None,
            inactive_resize_queue: Vec::new(),
            tab_rotate: None,
            extensions,
            restart_prompt: None,
            background,
            imported_tab,
            #[cfg(unix)]
            pending_drop: None,
            #[cfg(unix)]
            drop_seq: 0,
            #[cfg(unix)]
            last_drop_scan: instant_ago(Duration::from_secs(5)),
            #[cfg(target_arch = "wasm32")]
            web_init_result: None,
            #[cfg(target_arch = "wasm32")]
            pending_wasm_keys: std::collections::VecDeque::new(),
        }
    }

    fn make_tab_session(&self, id: u64) -> Result<TabSession> {
        let st = self
            .state
            .as_ref()
            .context("terminal state not initialized")?;
        let theme = Theme::from_config(&self.config.colors)?;
        let cursor_shape = match self.config.cursor.style {
            CursorShapeConfig::Block => CursorShape::Block,
            CursorShapeConfig::Bar => CursorShape::Bar,
            CursorShapeConfig::Underline => CursorShape::Underline,
        };
        let term = Terminal::new(
            st.cols,
            st.rows,
            theme,
            cursor_shape,
            self.config.cursor.blink,
        );
        let px_w = (st.cols as f32 * st.font.cell_w).round() as usize;
        let px_h = (st.rows as f32 * st.font.cell_h).round() as usize;
        let cwd = st
            .term
            .cwd
            .as_deref()
            .and_then(parse_osc7_cwd)
            .or_else(|| std::env::current_dir().ok());
        let shell_env = self.extensions.shell_env_pairs();
        let pty = PtySession::spawn(
            st.cols,
            st.rows,
            px_w,
            px_h,
            &self.config.shell,
            None,
            cwd.as_deref(),
            id,
            self.proxy.clone(),
            &shell_env,
        )?;
        let now = Instant::now();
        Ok(TabSession {
            id,
            term,
            parser: vte::Parser::new(),
            pty,
            scroll: ScrollAnim::default(),
            scrollbar_alpha: 0.0,
            last_scroll_activity: instant_sub(now, Duration::from_secs(5)),
            cursor: CursorAnim::new(),
            vfx: VfxSystem::new(),
            text_fade: TextFade::new(),
            blink_origin: now,
            search_blink_origin: now,
            last_cursor_phase: true,
            last_search_phase: true,
            selection: None,
            drag: None,
            last_click: None,
            search: SearchState::new(),
            search_hits: SearchHits::default(),
            last_epoch: 0,
            last_title: self.config.window.title.clone(),
            clipboard_cache: String::new(),
            primary_cache: String::new(),
            sync_deadline: None,
        })
    }

    pub fn create_tab(&mut self) -> Option<u64> {
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1).max(1);
        match self.make_tab_session(id) {
            Ok(tab) => {
                self.inactive_tabs.insert(id, tab);
                self.tabs.push(id);
                log::info!("created tab {id} ({} tabs total)", self.tabs.len());
                self.notify_extensions_tab_created(id);
                Some(id)
            }
            Err(e) => {
                log::error!("failed to create tab: {e:#}");
                None
            }
        }
    }

    pub fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|&t| t == id)
    }

    pub fn activate_tab(&mut self, id: u64) {
        if id == self.active_tab || !self.tabs.contains(&id) {
            return;
        }
        let Some(mut new_tab) = self.inactive_tabs.remove(&id) else {
            return;
        };
        log::debug!("activating tab {} ({})", new_tab.id, id);
        self.tab_rotate = None;
        let old_id = self.active_tab;
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let px_w = (st.cols as f32 * st.font.cell_w).round() as usize;
        let px_h = (st.rows as f32 * st.font.cell_h).round() as usize;
        Self::resize_inactive_tab(&mut new_tab, st.cols, st.rows, px_w, px_h);
        let old = st.swap_session(old_id, new_tab);
        self.inactive_tabs.insert(old_id, old);
        self.active_tab = id;
        self.background.begin_entry(id, Instant::now());
        if let Some(st) = self.state.as_mut() {
            st.menu = None;
            st.menu_anim = 0.0;
            st.hover_url = None;
            st.ime_preedit.clear();
            st.search_anim = if st.search.open { 1.0 } else { 0.0 };
            st.search_hover = SearchHover::None;
            st.scroll_accum = 0.0;
            st.zoom_accum = 0.0;
            st.reported_buttons = 0;
            st.last_motion_cell = None;
            st.cursor_icon = CursorIcon::Text;
            st.sync_epoch();
            st.refresh_foreground_app();
        }
        self.apply_active_title();
        self.notify_extensions_tab_activated(id);
        if let Some(w) = &self.window {
            w.set_cursor(CursorIcon::Text);
            w.request_redraw();
        }
    }

    fn apply_active_title(&mut self) {
        let default_title = self.config.window.title.clone();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let clean: String = st.term.title.chars().filter(|c| !c.is_control()).collect();
        let title = if clean.trim().is_empty() {
            default_title
        } else {
            clean
        };
        if let Some(w) = &self.window {
            w.set_title(&title);
        }
        st.last_title = title;
    }

    /// Close a tab by id. Closing the last remaining tab quits the window.
    pub fn close_tab(&mut self, id: u64) {
        let Some(idx) = self.tab_index(id) else {
            return;
        };
        self.background.remove_tab(id);
        if id != self.active_tab {
            self.tabs.remove(idx);
            if let Some(mut tab) = self.inactive_tabs.remove(&id) {
                tab.pty.shutdown();
            }
            self.notify_extensions_tab_closed(id);
            return;
        }
        if self.tabs.len() == 1 {
            self.quit_requested = true;
            self.notify_extensions_tab_closed(id);
            return;
        }
        let next_idx = if idx + 1 < self.tabs.len() {
            idx + 1
        } else {
            0
        };
        let next_id = self.tabs[next_idx];
        self.activate_tab(next_id);
        self.tabs.retain(|&t| t != id);
        if let Some(mut old) = self.inactive_tabs.remove(&id) {
            old.pty.shutdown();
        }
        self.notify_extensions_tab_closed(id);
    }

    /// Resize one inactive tab to the active layout. Returns whether the grid
    /// dimensions changed (which is when the PTY needs a TIOCSWINSZ ioctl too).
    fn resize_inactive_tab(
        tab: &mut TabSession,
        cols: usize,
        rows: usize,
        px_w: usize,
        px_h: usize,
    ) -> bool {
        let mut changed = false;
        if tab.term.cols != cols || tab.term.rows != rows {
            tab.term.resize(cols, rows);
            tab.scroll.visual = 0.0;
            tab.scroll.target = 0.0;
            tab.scroll.vel = 0.0;
            tab.scroll.elastic = false;
            tab.scroll.skip_decay = false;
            tab.selection = None;
            tab.drag = None;
            changed = true;
        }
        tab.term.set_pixel_size(px_w, px_h);
        if changed {
            tab.pty.resize(cols, rows, px_w, px_h);
        }
        changed
    }

    /// Debounce inactive-tab resizes: while the user drags the window border
    /// only the active tab reflows, avoiding N-tab reflow + N PTY ioctls on
    /// every resize event.
    fn schedule_inactive_resize(&mut self) {
        self.inactive_resize_due = Some(Instant::now() + Duration::from_millis(120));
        self.inactive_resize_queue.clear();
    }

    /// Process a few deferred inactive-tab resizes per event-loop turn so
    /// large scrollbacks are reflowed incrementally instead of one long stall.
    fn process_inactive_resize(&mut self, now: Instant) {
        let Some(due) = self.inactive_resize_due else {
            return;
        };
        if now < due {
            return;
        }
        if self.inactive_resize_queue.is_empty() {
            self.inactive_resize_queue = self.inactive_tabs.keys().copied().collect();
        }
        let Some((cols, rows, px_w, px_h)) = self.state.as_ref().map(|st| {
            let px_w = (st.cols as f32 * st.font.cell_w).round() as usize;
            let px_h = (st.rows as f32 * st.font.cell_h).round() as usize;
            (st.cols, st.rows, px_w, px_h)
        }) else {
            self.inactive_resize_due = None;
            self.inactive_resize_queue.clear();
            return;
        };
        let mut processed = 0;
        while processed < 3 {
            let Some(id) = self.inactive_resize_queue.pop() else {
                break;
            };
            if let Some(tab) = self.inactive_tabs.get_mut(&id) {
                let changed = Self::resize_inactive_tab(tab, cols, rows, px_w, px_h);
                if !changed {
                    tab.pty.resize(cols, rows, px_w, px_h);
                }
            }
            processed += 1;
        }
        if self.inactive_resize_queue.is_empty() {
            self.inactive_resize_due = None;
            // Force stale previews to re-render incrementally at the new size.
            self.last_preview_update = instant_sub(now, Duration::from_secs(5));
            self.preview_cursor = self.tab_index(self.active_tab).unwrap_or(0);
            self.preview_dirty.extend(self.tabs.iter().copied());
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        } else {
            self.inactive_resize_due = Some(now + Duration::from_millis(4));
        }
    }

    fn handle_background_pty_output(&mut self, tab_id: u64, mut bytes: Vec<u8>) {
        if !self.extension_filter_pty_output(tab_id, &mut bytes) {
            return;
        }
        if bytes.is_empty() || !self.inactive_tabs.contains_key(&tab_id) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let proxy = self.proxy.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let shader_requests;
        let (title_event, cwd_event) = {
            let Some(tab) = self.inactive_tabs.get_mut(&tab_id) else {
                return;
            };
            let old_title = tab.term.title.clone();
            let old_cwd = tab.term.cwd.clone();
            crate::term::parser::feed(&mut tab.parser, &mut tab.term, &bytes);
            #[cfg(not(target_arch = "wasm32"))]
            {
                shader_requests = tab.term.take_pending_shader_compiles();
            }
            #[cfg(target_arch = "wasm32")]
            compile_pending_terminal_shaders(&mut tab.term);
            if !tab.term.responses.is_empty() {
                let resp = std::mem::take(&mut tab.term.responses);
                let _ = tab.pty.write_all(&resp);
            }
            tab.term.clipboard_sets.clear();
            tab.term.clipboard_queries.clear();
            tab.term.bell = false;
            let title_changed = tab.term.title_changed && tab.term.title != old_title;
            let title = tab.term.title.clone();
            let cwd_changed = tab.term.cwd != old_cwd;
            let cwd = tab.term.cwd.clone().unwrap_or_default();
            tab.term.title_changed = false;
            (title_changed.then_some(title), cwd_changed.then_some(cwd))
        };
        #[cfg(not(target_arch = "wasm32"))]
        for req in shader_requests {
            spawn_terminal_shader_compile(proxy.clone(), tab_id, req);
        }
        if let Some(title) = title_event {
            self.notify_extensions_title_changed(tab_id, &title);
        }
        if let Some(cwd) = cwd_event {
            self.notify_extensions_cwd_changed(tab_id, &cwd);
        }
    }

    #[cfg(unix)]
    pub(super) fn start_tab_drop(&mut self, idx: usize) {
        let Some(&id) = self.tabs.get(idx) else {
            return;
        };
        let result: Result<(Vec<u8>, i32, Option<u32>)> = if id == self.active_tab {
            if let Some(st) = self.state.as_mut() {
                (|| {
                    let snapshot = st.term.encode_state();
                    let fd = st.pty.prepare_transfer()?;
                    let dup = unsafe { libc::dup(fd) };
                    if dup < 0 {
                        return Err(std::io::Error::last_os_error()).context("dup PTY fd failed");
                    }
                    Ok((snapshot, dup, st.pty.pid))
                })()
            } else {
                return;
            }
        } else if let Some(tab) = self.inactive_tabs.get_mut(&id) {
            (|| {
                let snapshot = tab.term.encode_state();
                let fd = tab.pty.prepare_transfer()?;
                let dup = unsafe { libc::dup(fd) };
                if dup < 0 {
                    return Err(std::io::Error::last_os_error()).context("dup PTY fd failed");
                }
                Ok((snapshot, dup, tab.pty.pid))
            })()
        } else {
            return;
        };
        match result {
            Ok((snapshot, dup, pid)) => {
                let seq = self.drop_seq;
                self.drop_seq = self.drop_seq.wrapping_add(1);
                match crate::tab_transfer::PendingDrop::create(id, snapshot, dup, pid, seq) {
                    Ok(pending) => {
                        log::info!("tab {id} offered for transfer ({idx})");
                        self.pending_drop = Some(pending);
                        self.cube.open = false;
                        self.cube.pending_switch = None;
                        self.cube.transient_switch = false;
                        self.cube.drag = None;
                        self.cube.drag_outside = true;
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                    Err(e) => {
                        crate::tab_transfer::close_fd(dup);
                        log::error!("failed to publish tab drop offer: {e:#}");
                    }
                }
            }
            Err(e) => log::error!("failed to prepare tab transfer: {e:#}"),
        }
    }

    #[cfg(unix)]
    pub(super) fn poll_tab_drop(&mut self, now: Instant) {
        let Some(pending) = self.pending_drop.as_mut() else {
            return;
        };
        let mut completed: Option<u64> = None;
        let mut failed = false;
        if let Some(mut stream) = pending.try_accept() {
            match pending.send(&mut stream) {
                Ok(()) => {
                    completed = Some(pending.tab_id);
                }
                Err(e) => {
                    log::error!("tab transfer send failed: {e:#}");
                    failed = true;
                    completed = Some(pending.tab_id);
                }
            }
        }
        if completed.is_none() {
            if !pending.tearing_off && pending.offer_ready(now) {
                match std::env::current_exe() {
                    Ok(exe) => {
                        let cfg_path = self.config_path.clone();
                        if let Err(e) = pending.spawn_tearoff(&exe, &cfg_path) {
                            log::error!("tear-off window failed to start: {e:#}");
                            failed = true;
                            completed = Some(pending.tab_id);
                        }
                    }
                    Err(e) => {
                        log::error!("cannot locate rsko executable for tear-off: {e}");
                        failed = true;
                        completed = Some(pending.tab_id);
                    }
                }
            } else if pending.tearing_off && pending.tearoff_expired(now) {
                log::error!("tear-off window did not connect for tab transfer");
                failed = true;
                completed = Some(pending.tab_id);
            }
        }
        if let Some(id) = completed {
            if let Some(p) = self.pending_drop.take() {
                p.cleanup_files();
            }
            self.cube.drag_outside = false;
            if failed {
                self.close_tab(id);
            } else {
                self.remove_tab_after_transfer(id);
            }
        }
    }

    #[cfg(unix)]
    fn remove_tab_after_transfer(&mut self, id: u64) {
        let Some(idx) = self.tab_index(id) else {
            return;
        };
        self.background.remove_tab(id);
        if id != self.active_tab {
            self.tabs.remove(idx);
            if let Some(mut tab) = self.inactive_tabs.remove(&id) {
                tab.pty.mark_transferred();
            }
            let active_idx = self.tab_index(self.active_tab).unwrap_or(0);
            self.cube_tabs_changed(active_idx);
            self.notify_extensions_tab_closed(id);
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            return;
        }
        if self.tabs.len() == 1 {
            if let Some(st) = self.state.as_mut() {
                st.pty.mark_transferred();
            }
            self.quit_requested = true;
            self.notify_extensions_tab_closed(id);
            return;
        }
        if let Some(st) = self.state.as_mut() {
            st.pty.mark_transferred();
        }
        let next_idx = if idx + 1 < self.tabs.len() {
            idx + 1
        } else {
            0
        };
        let next_id = self.tabs[next_idx];
        self.activate_tab(next_id);
        self.tabs.retain(|&t| t != id);
        if let Some(tab) = self.inactive_tabs.remove(&id) {
            drop(tab);
        }
        let active_idx = self.tab_index(self.active_tab).unwrap_or(0);
        self.cube_tabs_changed(active_idx);
        self.notify_extensions_tab_closed(id);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    #[cfg(unix)]
    pub(super) fn import_received_tab(&mut self, data: Vec<u8>, fd: i32, pid: Option<u32>) {
        let Some(st) = self.state.as_ref() else {
            crate::tab_transfer::close_fd(fd);
            return;
        };
        let cols = st.cols;
        let rows = st.rows;
        let px_w = (cols as f32 * st.font.cell_w).round() as usize;
        let px_h = (rows as f32 * st.font.cell_h).round() as usize;
        let mut term = match crate::term::Terminal::decode_state(&data) {
            Ok(term) => term,
            Err(e) => {
                crate::tab_transfer::close_fd(fd);
                log::error!("failed to decode transferred tab: {e:#}");
                return;
            }
        };
        if term.cols != cols || term.rows != rows {
            term.resize(cols, rows);
        }
        term.set_pixel_size(px_w, px_h);
        let id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1).max(1);
        let pty = match PtySession::adopt(fd, pid, cols, rows, px_w, px_h, id, self.proxy.clone()) {
            Ok(pty) => pty,
            Err(e) => {
                log::error!("failed to adopt transferred PTY: {e:#}");
                return;
            }
        };
        let now = Instant::now();
        let tab = TabSession {
            id,
            term,
            parser: vte::Parser::new(),
            pty,
            scroll: ScrollAnim::default(),
            scrollbar_alpha: 0.0,
            last_scroll_activity: instant_sub(now, Duration::from_secs(5)),
            cursor: CursorAnim::new(),
            vfx: VfxSystem::new(),
            text_fade: TextFade::new(),
            blink_origin: now,
            search_blink_origin: now,
            last_cursor_phase: true,
            last_search_phase: true,
            selection: None,
            drag: None,
            last_click: None,
            search: SearchState::new(),
            search_hits: SearchHits::default(),
            last_epoch: 0,
            last_title: self.config.window.title.clone(),
            clipboard_cache: String::new(),
            primary_cache: String::new(),
            sync_deadline: None,
        };
        self.inactive_tabs.insert(id, tab);
        self.tabs.push(id);
        let idx = self.tabs.len() - 1;
        log::info!("imported transferred tab {id} as tab index {idx}");
        self.notify_extensions_tab_created(id);
        self.cube_animate_to_tab(idx);
    }

    #[cfg(unix)]
    pub(super) fn handle_cursor_entered(&mut self) {
        self.maybe_claim_drop(Instant::now(), true);
    }

    #[cfg(unix)]
    pub(super) fn maybe_claim_drop(&mut self, now: Instant, force: bool) {
        if self.cube.drag.is_some() || self.pending_drop.is_some() {
            return;
        }
        if !force && now.duration_since(self.last_drop_scan).as_millis() < 80 {
            return;
        }
        self.last_drop_scan = now;
        if let Some((data, fd, pid)) = crate::tab_transfer::claim_pending_offer() {
            self.import_received_tab(data, fd, pid);
        }
    }

    /// Poll the config file (called from `about_to_wait`). On a successful
    /// parse/validation the new settings are applied live; on failure the old
    /// config stays active and the error is logged once per edit.
    fn reload_config_if_changed(&mut self, now: Instant) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = now;
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let path = self.config_path.clone();
            let text = match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(_) => return,
            };
            if text == self.config_text {
                return;
            }
            self.config_text = text.clone();
            match Config::parse_text(&text) {
                Ok(cfg) => match Theme::from_config(&cfg.colors) {
                    Ok(_) => self.apply_config(cfg, now),
                    Err(e) => log::error!("config reload rejected (colors): {e:#}"),
                },
                Err(e) => log::error!("config reload rejected, keeping previous config: {e:#}"),
            }
        }
    }

    fn frame_interval(&self) -> Duration {
        frame_interval_for(self.config.ui.frame_rate, self.display_refresh_mhz)
    }

    fn refresh_display_rate(&mut self) {
        let mhz = self
            .window
            .as_ref()
            .and_then(|w| w.current_monitor())
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&mhz| (1000..=1_000_000).contains(&mhz));
        if let Some(mhz) = mhz {
            if self.display_refresh_mhz != Some(mhz) {
                self.display_refresh_mhz = Some(mhz);
                if matches!(self.config.ui.frame_rate, FrameRate::Display) {
                    self.next_frame_at = None;
                }
            }
        }
    }

    pub(super) fn advance_frame_deadline(&mut self, now: Instant) {
        let interval = self.frame_interval();
        self.next_frame_at = Some(next_paced_deadline(self.next_frame_at, now, interval));
    }

    pub(crate) fn apply_config(&mut self, new_cfg: Config, now: Instant) {
        let bg_changed = self.config.background != new_cfg.background;
        let old_cfg = std::mem::replace(&mut self.config, new_cfg);
        // Re-align the pacing phase when pacing settings or any config changed.
        self.next_frame_at = None;
        self.frame_requested = false;
        self.frame_dirty = true;
        self.refresh_display_rate();
        let cfg = self.config.clone();
        let window = self.window.clone();
        if bg_changed {
            self.background.reload(&cfg, &self.config_path, now);
            self.background.begin_entry(self.active_tab, now);
            if let Some(w) = &window {
                w.request_redraw();
            }
        }
        // The layout is recomputed below with the current window size.
        self.cancel_pending_active_resize();
        if self.overview_style != cfg.ui.overview_style {
            self.overview_style = cfg.ui.overview_style;
            self.reset_overview_style_motion();
        }
        let new_custom_titlebar = custom_titlebar_for(&cfg);
        let new_frameless = frameless_for(&cfg);
        if new_custom_titlebar != self.custom_titlebar
            || cfg.window.decorations != old_cfg.window.decorations
        {
            self.custom_titlebar = new_custom_titlebar;
            if let Some(w) = &window {
                w.set_decorations(!new_frameless);
            }
        }
        #[cfg(windows)]
        if cfg.window.backdrop != old_cfg.window.backdrop
            || new_custom_titlebar != custom_titlebar_for(&old_cfg)
        {
            if let Some(w) = &window {
                win_backdrop::apply(w, cfg.window.backdrop);
            }
        }
        let Some(st) = self.state.as_mut() else {
            return;
        };
        st.titlebar_h = titlebar_height_for(new_custom_titlebar, st.scale_factor);
        st.titlebar_hover = None;
        if let Ok(theme) = Theme::from_config(&cfg.colors) {
            st.term.theme = theme.clone();
            st.term.base_theme = theme;
        }
        if cfg.font != old_cfg.font {
            match FontEngine::new(&cfg.font, st.scale_factor) {
                Ok(font) => {
                    st.font = font;
                    st.renderer.clear_atlas();
                    st.cursor.reset();
                    st.vfx.reset();
                }
                Err(e) => log::error!("config reload: font rebuild failed: {e:#}"),
            }
        }
        st.pad_x = (cfg.window.padding_x * st.scale_factor).round();
        st.pad_y = (cfg.window.padding_y * st.scale_factor).round() + st.titlebar_h;
        let shape = match cfg.cursor.style {
            CursorShapeConfig::Block => CursorShape::Block,
            CursorShapeConfig::Bar => CursorShape::Bar,
            CursorShapeConfig::Underline => CursorShape::Underline,
        };
        if st.term.default_cursor_shape != shape || st.term.default_cursor_blink != cfg.cursor.blink
        {
            st.term.default_cursor_shape = shape;
            st.term.default_cursor_blink = cfg.cursor.blink;
            st.term.cursor_shape = shape;
            st.term.cursor_blink = cfg.cursor.blink;
            st.cursor.reset();
        }
        st.text_fade.reset();
        st.blink_origin = now;
        st.search_blink_origin = now;
        if let Some(w) = &window {
            let size = w.inner_size();
            let (ww, wh) = (size.width.max(1), size.height.max(1));
            st.renderer.resize(ww, wh);
            st.recompute_layout(ww, wh, &cfg);
            if st.last_title == old_cfg.window.title {
                w.set_title(&cfg.window.title);
                st.last_title = cfg.window.title.clone();
            }
            w.request_redraw();
        }
        let theme = Theme::from_config(&cfg.colors).ok();
        let shape = match cfg.cursor.style {
            CursorShapeConfig::Block => CursorShape::Block,
            CursorShapeConfig::Bar => CursorShape::Bar,
            CursorShapeConfig::Underline => CursorShape::Underline,
        };
        for tab in self.inactive_tabs.values_mut() {
            if let Some(theme) = &theme {
                tab.term.theme = theme.clone();
                tab.term.base_theme = theme.clone();
            }
            if tab.term.default_cursor_shape != shape
                || tab.term.default_cursor_blink != cfg.cursor.blink
            {
                tab.term.default_cursor_shape = shape;
                tab.term.default_cursor_blink = cfg.cursor.blink;
                tab.term.cursor_shape = shape;
                tab.term.cursor_blink = cfg.cursor.blink;
            }
            tab.text_fade.reset();
            tab.blink_origin = now;
            tab.search_blink_origin = now;
        }
        self.schedule_inactive_resize();
        self.last_preview_update = instant_ago(Duration::from_secs(5));
        self.preview_dirty.extend(self.tabs.iter().copied());
        self.notify_extensions_config_loaded();
        log::info!("configuration reloaded from {}", self.config_path.display());
    }

    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        if self.web_init_result.is_some() {
            return Ok(());
        }
        let (window, font, transparent_requested) = self.prepare_init(event_loop)?;
        self.window = Some(window.clone());
        #[cfg(not(target_arch = "wasm32"))]
        {
            let renderer = Renderer::new(window.clone(), transparent_requested, &self.gpu_power)?;
            self.finish_init(&window, font, renderer)
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.preloaded_font = Some(font);
            let slot: Rc<RefCell<Option<Result<Renderer, String>>>> = Rc::new(RefCell::new(None));
            self.web_init_result = Some(slot.clone());
            let proxy = self.proxy.clone();
            let power = self.gpu_power.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let result = Renderer::new_async(window, transparent_requested, &power)
                    .await
                    .map_err(|e| format!("{e:#}"));
                *slot.borrow_mut() = Some(result);
                let _ = proxy.send_event(UserEvent::WebInitDone);
            });
            Ok(())
        }
    }

    fn prepare_init(
        &mut self,
        event_loop: &ActiveEventLoop,
    ) -> Result<(Arc<Window>, FontEngine, bool)> {
        #[cfg(target_os = "linux")]
        match crate::desktop::ensure_desktop_integration() {
            Ok(written) if !written.is_empty() => log::debug!(
                "desktop integration: installed {} metadata file(s)",
                written.len()
            ),
            Ok(_) => {}
            Err(e) => log::debug!("desktop integration skipped: {e:#}"),
        }
        let cfg = self.config.clone();
        let _ = Theme::from_config(&cfg.colors)?;
        #[cfg(target_arch = "wasm32")]
        let transparent_requested = false;
        #[cfg(not(target_arch = "wasm32"))]
        let transparent_requested = cfg.window.opacity < 1.0
            || cfg.window.backdrop != WindowBackdrop::None
            || cfg!(windows);
        #[cfg(not(target_arch = "wasm32"))]
        let (window_icon, frameless) = (load_window_icon(), frameless_for(&cfg));
        let custom_titlebar = custom_titlebar_for(&cfg);
        self.custom_titlebar = custom_titlebar;
        let attrs = Window::default_attributes().with_title(&cfg.window.title);
        #[cfg(not(target_arch = "wasm32"))]
        let attrs = attrs
            .with_inner_size(LogicalSize::new(1120.0, 720.0))
            .with_min_inner_size(LogicalSize::new(320.0, 200.0))
            .with_theme(Some(WinitTheme::Dark))
            .with_decorations(!frameless)
            .with_window_icon(window_icon.clone());
        #[cfg(not(any(windows, target_arch = "wasm32")))]
        let attrs = attrs.with_transparent(transparent_requested);
        #[cfg(target_os = "linux")]
        let attrs = attrs.with_name("rsko", "rsko");
        #[cfg(target_arch = "wasm32")]
        let attrs = {
            use wasm_bindgen::JsCast;
            use winit::platform::web::WindowAttributesExtWebSys;
            let canvas = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id("rsko-canvas"))
                .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok());
            let attrs = attrs.with_prevent_default(true).with_focusable(true);
            if let Some(canvas) = canvas {
                attrs.with_canvas(Some(canvas)).with_append(false)
            } else {
                attrs.with_append(true)
            }
        };
        #[cfg(windows)]
        let attrs = {
            let attrs = attrs.with_class_name("rsko").with_taskbar_icon(window_icon);
            if crate::renderer::uses_direct_composition() {
                attrs.with_no_redirection_bitmap(true)
            } else {
                attrs.with_transparent(transparent_requested)
            }
        };
        let window = Arc::new(event_loop.create_window(attrs)?);
        self.display_refresh_mhz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .filter(|&mhz| (1000..=1_000_000).contains(&mhz));
        #[cfg(windows)]
        win_backdrop::apply(&window, cfg.window.backdrop);
        let sf = window.scale_factor() as f32;
        let font = match self.preloaded_font.take() {
            Some(mut font) => {
                font.reconfigure(&cfg.font, sf)?;
                font
            }
            None => FontEngine::new(&cfg.font, sf)?,
        };
        Ok((window, font, transparent_requested))
    }

    fn finish_init(
        &mut self,
        window: &Arc<Window>,
        font: FontEngine,
        mut renderer: Renderer,
    ) -> Result<()> {
        let cfg = self.config.clone();
        let theme = Theme::from_config(&cfg.colors)?;
        let sf = window.scale_factor() as f32;
        let custom_titlebar = self.custom_titlebar;
        self.init_extensions_early();
        let shell_env = self.shell_env_pairs();
        // Snap padding to whole physical pixels so grid lines, block elements
        // and glyph bitmaps stay pixel-aligned.
        let pad_x = (cfg.window.padding_x * sf).round();
        let base_pad_y = (cfg.window.padding_y * sf).round();
        let titlebar_h = titlebar_height_for(custom_titlebar, sf);
        let pad_y = base_pad_y + titlebar_h;
        let cols0 = cfg.window.cols;
        let rows0 = cfg.window.rows;
        let cursor_shape = match cfg.cursor.style {
            CursorShapeConfig::Block => CursorShape::Block,
            CursorShapeConfig::Bar => CursorShape::Bar,
            CursorShapeConfig::Underline => CursorShape::Underline,
        };
        let px_w0 = (cols0 as f32 * font.cell_w).round() as usize;
        let px_h0 = (rows0 as f32 * font.cell_h).round() as usize;
        let (term, pty) = if let Some(imported) = self.imported_tab.take() {
            let mut term = imported.terminal;
            if term.cols != cols0 || term.rows != rows0 {
                term.resize(cols0, rows0);
            }
            term.set_pixel_size(px_w0, px_h0);
            let pty = PtySession::adopt(
                imported.fd,
                imported.pid,
                cols0,
                rows0,
                px_w0,
                px_h0,
                1,
                self.proxy.clone(),
            )?;
            (term, pty)
        } else {
            let term = Terminal::new(cols0, rows0, theme, cursor_shape, cfg.cursor.blink);
            let cwd = self
                .launch
                .cwd
                .clone()
                .or_else(|| std::env::current_dir().ok());
            let cmd_ref: Option<&[String]> = if self.launch.command.is_empty() {
                None
            } else {
                Some(&self.launch.command)
            };
            let pty = PtySession::spawn(
                cols0,
                rows0,
                px_w0,
                px_h0,
                &cfg.shell,
                cmd_ref,
                cwd.as_deref(),
                1,
                self.proxy.clone(),
                &shell_env,
            )?;
            (term, pty)
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let desired_w = cols0 as f32 * font.cell_w + 2.0 * pad_x;
            let desired_h = rows0 as f32 * font.cell_h + 2.0 * base_pad_y + titlebar_h;
            let _ = window.request_inner_size(PhysicalSize::new(
                desired_w.round().max(320.0) as u32,
                desired_h.round().max(200.0) as u32,
            ));
        }
        let inner = window.inner_size();
        renderer.resize(inner.width.max(1), inner.height.max(1));

        let now = Instant::now();
        let mut st = State {
            renderer,
            font,
            term,
            parser: vte::Parser::new(),
            pty,
            scale_factor: sf,
            pad_x,
            pad_y,
            titlebar_h,
            titlebar_hover: None,
            cols: cols0,
            rows: rows0,
            now,
            last_frame: now,
            scroll: ScrollAnim::default(),
            scroll_accum: 0.0,
            zoom_accum: 0.0,
            scrollbar_alpha: 0.0,
            last_scroll_activity: instant_sub(now, Duration::from_secs(5)),
            cursor: CursorAnim::new(),
            vfx: VfxSystem::new(),
            text_fade: TextFade::new(),
            foreground_app: None,
            blink_origin: now,
            search_blink_origin: now,
            last_cursor_phase: true,
            last_search_phase: true,
            last_text_blink_slow: true,
            last_text_blink_fast: true,
            text_blink_origin: now,
            sync_deadline: None,
            focused: true,
            mods: Mods::default(),
            ime_preedit: String::new(),
            selection: None,
            drag: None,
            last_click: None,
            search: SearchState::new(),
            search_anim: 0.0,
            search_hover: SearchHover::None,
            search_hits: SearchHits::default(),
            menu: None,
            menu_anim: 0.0,
            hover_url: None,
            cursor_icon: CursorIcon::Text,
            last_mouse_pos: None,
            reported_buttons: 0,
            last_motion_cell: None,
            last_epoch: 0,
            last_title: cfg.window.title.clone(),
            clipboard_cache: String::new(),
            primary_cache: String::new(),
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = window.set_ime_allowed(true);
            let _ = window.set_ime_cursor_area(
                winit::dpi::PhysicalPosition::new(pad_x as i32, pad_y as i32),
                winit::dpi::PhysicalSize::new(st.font.cell_w as u32, st.font.cell_h as u32),
            );
        }
        st.recompute_layout(inner.width.max(1), inner.height.max(1), &cfg);
        st.refresh_foreground_app();
        st.last_frame = Instant::now();
        st.blink_origin = st.last_frame;
        st.search_blink_origin = st.last_frame;
        self.tabs.clear();
        self.tabs.push(1);
        self.active_tab = 1;
        self.next_tab_id = 2;
        self.inactive_tabs.clear();
        self.quit_requested = false;
        self.cube.reset_for_open(self.tabs.len(), 0);

        log::info!(
            "rsko {} ready: {}x{} cells, font {} (cell {:.1}x{:.1}px @ {:.0}%), {}x{} window, gpu {} ({})",
            env!("CARGO_PKG_VERSION"),
            st.term.cols,
            st.term.rows,
            st.font.families_hint(),
            st.font.cell_w,
            st.font.cell_h,
            sf * 100.0,
            inner.width,
            inner.height,
            st.renderer.adapter_name(),
            st.renderer.backend_name(),
        );

        self.state = Some(st);
        let entry_now = Instant::now();
        self.background
            .reload(&self.config, &self.config_path, entry_now);
        self.background.begin_entry(1, entry_now);
        self.finish_extensions_startup();
        window.request_redraw();
        Ok(())
    }
}

impl State {
    pub fn sync_epoch(&mut self) {
        if self.term.buffer_epoch != self.last_epoch {
            self.last_epoch = self.term.buffer_epoch;
            self.selection = None;
            self.drag = None;
            self.hover_url = None;
            self.scroll.visual = 0.0;
            self.scroll.target = 0.0;
            self.scroll.vel = 0.0;
            self.scroll.elastic = false;
            self.scroll.skip_decay = false;
            self.scroll_accum = 0.0;
            self.zoom_accum = 0.0;
            self.cursor.reset();
            self.vfx.reset();
            self.text_fade.reset();
            self.search.on_epoch_change(&self.term);
            self.reported_buttons = 0;
        }
    }

    pub fn recompute_layout(&mut self, win_w: u32, win_h: u32, cfg: &Config) {
        let cell_w = self.font.cell_w;
        let cell_h = self.font.cell_h;
        let avail_w = (win_w as f32 - 2.0 * self.pad_x).max(cell_w);
        let bottom_pad = (self.pad_y - self.titlebar_h).max(0.0);
        let avail_h = (win_h as f32 - self.pad_y - bottom_pad).max(cell_h);
        let cols = (avail_w / cell_w).floor().max(1.0) as usize;
        let rows = (avail_h / cell_h).floor().max(1.0) as usize;
        let cols = cols.clamp(2, 2000);
        let rows = rows.clamp(1, 1000);
        if cols != self.term.cols || rows != self.term.rows {
            self.term.resize(cols, rows);
            let px_w = (cols as f32 * cell_w).round() as usize;
            let px_h = (rows as f32 * cell_h).round() as usize;
            self.term.set_pixel_size(px_w, px_h);
            self.pty.resize(cols, rows, px_w, px_h);
            self.cols = cols;
            self.rows = rows;
            self.sync_epoch();
            self.scroll.visual = 0.0;
            self.scroll.target = 0.0;
            self.scroll.vel = 0.0;
            self.scroll_accum = 0.0;
            self.hover_url = None;
            self.drag = None;
            self.selection = None;
        }
        let _ = cfg;
    }

    pub fn cell_size(&self) -> (f32, f32) {
        (self.font.cell_w, self.font.cell_h)
    }

    pub fn titlebar_button_at(&self, x: f32, y: f32) -> Option<u8> {
        if self.titlebar_h <= 0.0 || y < 0.0 || y >= self.titlebar_h {
            return None;
        }
        let w = self.renderer.size().0 as f32;
        let scale = self.scale_factor.clamp(0.75, 2.5);
        let bw = (46.0 * scale).min(w / 4.0);
        if x >= w - bw {
            Some(2)
        } else if x >= w - 2.0 * bw {
            Some(1)
        } else if x >= w - 3.0 * bw {
            Some(0)
        } else {
            None
        }
    }

    /// Convert a pixel position to a grid cell. Rows use the logical target
    /// scroll offset (clicks never land mid-animation by accident).
    pub fn grid_pos_at(&self, px: f32, py: f32) -> Option<GridPos> {
        let (cw, ch) = self.cell_size();
        let gx = px - self.pad_x;
        let gy = py - self.pad_y;
        if gx < 0.0 || gy < 0.0 {
            return None;
        }
        let col = (gx / cw).floor() as usize;
        let vis_row = (gy / ch).floor() as usize;
        if col >= self.term.cols || vis_row >= self.term.rows {
            return None;
        }
        let h = self.term.history.len();
        let line = if self.term.alt_active {
            h + vis_row
        } else {
            let top = h.saturating_sub(self.term.display_offset);
            top.saturating_add(vis_row)
        };
        if line >= self.term.line_count() {
            return None;
        }
        Some(GridPos { line, col })
    }

    /// Current cursor blink pulse in `[0, 1]` (1 = fully visible). Used by
    /// the renderer for the breathing / vertical-expand animation.
    pub fn cursor_blink_pulse(&self, cfg: &Config, now: Instant) -> f32 {
        if !self.focused || !self.term.cursor_blink {
            return 1.0;
        }
        let interval = cfg.cursor.blink_interval_ms.max(100) as f32 / 1000.0;
        let elapsed = now
            .saturating_duration_since(self.blink_origin)
            .as_secs_f32();
        cursor::blink_pulse(cfg.cursor.blink_style, elapsed, interval)
    }

    pub fn cursor_visible_phase(&self, cfg: &Config, now: Instant) -> bool {
        self.cursor_blink_pulse(cfg, now) > 0.001
    }

    /// Visibility phase for SGR 5 (slow, 1s period) / SGR 6 (fast, 0.5s)
    /// blinking text. The first half of each period is visible.
    pub fn text_blink_phase(&self, now: Instant, fast: bool) -> bool {
        let period_ms = if fast { 500u128 } else { 1000u128 };
        let elapsed = now
            .saturating_duration_since(self.text_blink_origin)
            .as_millis()
            % period_ms;
        elapsed < period_ms / 2
    }

    /// Smooth opacity for SGR 5/6 blinking text when `ui.text_blink_fade` is
    /// enabled: 1 at the start of the period, fading to 0 at the midpoint and
    /// back to 1.
    pub fn text_blink_alpha(&self, now: Instant, fast: bool) -> f32 {
        let period_ms = if fast { 500.0f64 } else { 1000.0f64 };
        let elapsed_ms = now
            .saturating_duration_since(self.text_blink_origin)
            .as_secs_f64()
            * 1000.0;
        let phase = (elapsed_ms % period_ms) / period_ms;
        (0.5 + 0.5 * (phase * std::f64::consts::TAU).cos()) as f32
    }

    /// Whether new terminal content should be held back by synchronized
    /// output (DEC private mode 2026) until its deadline expires.
    pub fn sync_output_blocking(&self, now: Instant) -> bool {
        self.term.modes.synchronized_output
            && self.sync_deadline.is_some_and(|deadline| now < deadline)
    }

    /// True while the cursor blink animation needs continuous frame updates
    /// (smooth / expand styles while the blinking cursor is on screen).
    pub fn cursor_blink_animating(&self, cfg: &Config) -> bool {
        self.focused
            && self.term.cursor_blink
            && self.term.cursor_visible
            && !matches!(cfg.cursor.blink_style, CursorBlinkStyle::Blink)
            && (self.term.alt_active || self.term.display_offset == 0)
    }

    pub fn search_caret_visible(&self, cfg: &Config, now: Instant) -> bool {
        if !self.focused || !cfg.cursor.blink {
            return true;
        }
        let interval = cfg.cursor.blink_interval_ms.max(100) as u128;
        let elapsed = now.duration_since(self.search_blink_origin).as_millis();
        (elapsed / interval) % 2 == 0
    }

    /// Advance time-based animations. Called at the start of every rendered frame.
    pub fn update_animations(&mut self, cfg: &Config, now: Instant) {
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_frame = now;
        self.now = now;

        // Smooth scrolling: critically damped exponential normally, or an
        // under-damped spring with visible bounce in elastic mode.
        if cfg.scrolling.smooth && cfg.scrolling.duration_ms > 0 {
            let duration = (cfg.scrolling.duration_ms as f32 / 1000.0).max(0.005);
            let dt_scroll = if self.scroll.skip_decay {
                self.scroll.skip_decay = false;
                0.0
            } else {
                dt
            };
            if cfg.ui.spring_animations && self.scroll.elastic {
                let omega = 6.0 / duration;
                let (v, vel) = anim::spring_step(
                    self.scroll.visual,
                    self.scroll.vel,
                    self.scroll.target,
                    omega,
                    anim::ELASTIC_ZETA,
                    dt_scroll,
                );
                self.scroll.visual = v;
                self.scroll.vel = vel;
                if (self.scroll.visual - self.scroll.target).abs() < 0.003
                    && self.scroll.vel.abs() < 0.01
                {
                    self.scroll.visual = self.scroll.target;
                    self.scroll.vel = 0.0;
                }
            } else {
                self.scroll.vel = 0.0;
                self.scroll.elastic = false;
                let tau = duration / 3.0;
                let k = 1.0 - (-dt_scroll / tau).exp();
                self.scroll.visual += (self.scroll.target - self.scroll.visual) * k;
                if (self.scroll.visual - self.scroll.target).abs() < 0.003 {
                    self.scroll.visual = self.scroll.target;
                }
            }
        } else {
            self.scroll.visual = self.scroll.target;
            self.scroll.vel = 0.0;
            self.scroll.elastic = false;
            self.scroll.skip_decay = false;
        }

        // Neovide-style cursor: four corners follow the target cell with
        // critically damped springs; trailing corners lag according to
        // `cursor.trail_size`, and short horizontal hops animate faster.
        let allow_ghosts =
            self.term.cursor_visible && (self.term.alt_active || self.term.display_offset == 0);
        let cursor_changed = self.cursor.update(
            dt,
            now,
            self.term.cursor_col,
            self.term.cursor_row,
            self.term.cursor_shape,
            cfg,
            allow_ghosts,
        );
        if cursor_changed {
            self.blink_origin = now;
        }

        // Neovide-style particle cursor VFX. The cell center is in
        // grid-relative pixels; smooth scroll is applied at render time so
        // particles stick to the text while scrolling.
        let (cw, ch) = (self.font.cell_w, self.font.cell_h);
        let center = [
            (self.term.cursor_col as f32 + 0.5) * cw,
            (self.term.cursor_row as f32 + 0.5) * ch,
        ];
        let cursor_on_screen =
            self.term.cursor_visible && (self.term.alt_active || self.term.display_offset == 0);
        let smooth_cursor = cfg.cursor.smooth && cfg.cursor.duration_ms > 0;
        self.vfx
            .update(dt, center, cfg, smooth_cursor, cw, ch, cursor_on_screen);

        // Overlay fades.
        let fade_s = (cfg.ui.fade_ms.max(1) as f32) / 1000.0;
        if cfg.ui.animations && dt > 0.0 {
            let step = dt / fade_s;
            if self.search.open {
                self.search_anim = (self.search_anim + step).min(1.0);
            } else {
                self.search_anim = 0.0;
            }
            if self.menu.is_some() {
                self.menu_anim = (self.menu_anim + step).min(1.0);
            } else {
                self.menu_anim = 0.0;
            }
        } else {
            self.search_anim = if self.search.open { 1.0 } else { 0.0 };
            self.menu_anim = if self.menu.is_some() { 1.0 } else { 0.0 };
        }

        // Scrollbar indicator fade (delay, then linear fade).
        if !cfg.ui.scrollbar {
            self.scrollbar_alpha = 0.0;
        } else {
            let idle = now.duration_since(self.last_scroll_activity).as_secs_f32();
            let delay = 0.45;
            let fade = (cfg.ui.scrollbar_fade_ms.max(1) as f32) / 1000.0;
            if idle <= delay {
                self.scrollbar_alpha = 1.0;
            } else if idle >= delay + fade {
                self.scrollbar_alpha = 0.0;
            } else {
                self.scrollbar_alpha = (1.0 - (idle - delay) / fade).clamp(0.0, 1.0);
            }
        }
    }

    pub fn has_frame_animations(&self, cfg: &Config, now: Instant) -> bool {
        if (self.scroll.visual - self.scroll.target).abs() > 0.002 || self.scroll.vel.abs() > 0.01 {
            return true;
        }
        if !self.cursor.is_settled() || self.vfx.is_active() {
            return true;
        }
        if self
            .term
            .shaders
            .placements()
            .iter()
            .any(|p| p.alt == self.term.alt_active && p.shader.is_some())
        {
            return true;
        }
        if self.cursor_blink_animating(cfg) {
            return true;
        }
        if cfg.ui.animations
            && cfg.ui.text_fade
            && cfg.ui.text_fade_ms > 0
            && !self.text_fade_disabled_for_app(cfg)
            && !self.term.alt_active
            && self.text_fade.is_active(now, cfg.ui.text_fade_ms)
        {
            return true;
        }
        if cfg.ui.text_blink_fade {
            let (slow, fast) = self.term.has_blinking_cells();
            if slow || fast {
                return true;
            }
        }
        if self.search.open && self.search_anim < 1.0 {
            return true;
        }
        if self.menu.is_some() && self.menu_anim < 1.0 {
            return true;
        }
        let ghost_life = Duration::from_secs_f32(CursorAnim::ghost_life_secs(cfg));
        if self
            .cursor
            .ghosts()
            .iter()
            .any(|g| now.duration_since(g.born) < ghost_life)
        {
            return true;
        }
        if cfg.ui.scrollbar && self.scrollbar_alpha > 0.001 {
            let idle = now.duration_since(self.last_scroll_activity).as_secs_f32();
            if idle > 0.45 {
                return true;
            }
        }
        false
    }

    pub fn next_wake_time(&self, cfg: &Config, now: Instant) -> Option<Instant> {
        let mut wake: Option<Instant> = None;
        let mut consider = |t: Instant| {
            wake = Some(match wake {
                Some(cur) => cur.min(t),
                None => t,
            });
        };
        if self.focused {
            let interval = cfg.cursor.blink_interval_ms.max(100);
            if self.term.cursor_blink && self.term.cursor_visible {
                let elapsed = now.duration_since(self.blink_origin).as_millis() as u64;
                let rem = interval - (elapsed % interval);
                consider(now + Duration::from_millis(rem.max(1)));
            }
            if self.search.open && cfg.cursor.blink {
                let elapsed = now.duration_since(self.search_blink_origin).as_millis() as u64;
                let rem = interval - (elapsed % interval);
                consider(now + Duration::from_millis(rem.max(1)));
            }
        }
        if cfg.ui.scrollbar && self.scrollbar_alpha > 0.001 {
            let delay = Duration::from_millis(450);
            let start = self.last_scroll_activity + delay;
            if start > now {
                consider(start + Duration::from_millis(2));
            }
        }
        let (slow_blink, fast_blink) = self.term.has_blinking_cells();
        for (active, period_ms) in [(slow_blink, 1000u64), (fast_blink, 500u64)] {
            if active {
                let half = period_ms / 2;
                let elapsed = now
                    .saturating_duration_since(self.text_blink_origin)
                    .as_millis() as u64;
                let rem = half - (elapsed % half);
                consider(now + Duration::from_millis(rem.max(1)));
            }
        }
        wake
    }
}

// -------------------------------------------------------------------------
// ApplicationHandler
// -------------------------------------------------------------------------

impl App {
    #[cfg(target_arch = "wasm32")]
    fn flush_pending_wasm_keys(&mut self, event_loop: &ActiveEventLoop) {
        while let Some(event) = self.pending_wasm_keys.pop_front() {
            self.handle_keyboard(event, event_loop);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        if let Err(e) = self.init(event_loop) {
            eprintln!("rsko: failed to start: {e:#}");
            log::error!("initialization failed: {e:#}");
            event_loop.exit();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        if self.state.is_none() {
            if matches!(event, WindowEvent::CloseRequested) {
                event_loop.exit();
            }
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                self.handle_resize(size.width, size.height);
                self.refresh_display_rate();
            }
            WindowEvent::Moved(_) => {
                self.refresh_display_rate();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.handle_scale_factor(scale_factor);
                self.refresh_display_rate();
            }
            WindowEvent::Focused(focused) => {
                if let Some(st) = self.state.as_mut() {
                    st.focused = focused;
                    if !focused {
                        st.mods = Mods::default();
                        st.ime_preedit.clear();
                        st.drag = None;
                        st.hover_url = None;
                        st.reported_buttons = 0;
                    } else {
                        let now = Instant::now();
                        st.blink_origin = now;
                        st.search_blink_origin = now;
                    }
                    if let Some(st) = self.state.as_mut() {
                        st.set_cursor_icon(CursorIcon::Default, self.window.as_ref());
                    }
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let m = modifiers.state();
                let mods = mods_from_state(m);
                let changed = self
                    .state
                    .as_ref()
                    .map(|st| st.mods != mods)
                    .unwrap_or(false);
                if let Some(st) = self.state.as_mut() {
                    st.mods = mods;
                }
                if changed {
                    self.refresh_hover(Instant::now());
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
                #[cfg(target_arch = "wasm32")]
                self.flush_pending_wasm_keys(event_loop);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                #[cfg(target_arch = "wasm32")]
                self.pending_wasm_keys.push_back(event);
                #[cfg(not(target_arch = "wasm32"))]
                self.handle_keyboard(event, event_loop);
            }
            WindowEvent::Ime(ime) => {
                self.handle_ime(ime);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.handle_cursor_moved(position.x as f32, position.y as f32);
            }
            WindowEvent::CursorEntered { .. } => {
                #[cfg(unix)]
                self.handle_cursor_entered();
            }
            WindowEvent::CursorLeft { .. } => {
                let mut redraw = false;
                if let Some(st) = self.state.as_mut() {
                    st.last_mouse_pos = None;
                    if st.hover_url.take().is_some() {
                        redraw = true;
                    }
                }
                if let Some(prompt) = self.restart_prompt.as_mut() {
                    if prompt.hover.take().is_some() {
                        redraw = true;
                    }
                }
                if redraw {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_button(state, button);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.handle_wheel(delta);
            }
            WindowEvent::RedrawRequested => {
                self.render();
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::PtyOutput(tab_id, bytes) => {
                self.preview_dirty.insert(tab_id);
                if tab_id == self.active_tab {
                    self.handle_pty_output(bytes);
                } else {
                    self.handle_background_pty_output(tab_id, bytes);
                    if self.cube.open {
                        if let Some(w) = &self.window {
                            w.request_redraw();
                        }
                    }
                }
            }
            UserEvent::PtyEof(tab_id) => {
                if !self.tabs.contains(&tab_id) {
                    return;
                }
                if self.tabs.len() == 1 && tab_id == self.active_tab {
                    if let Some(st) = self.state.as_mut() {
                        st.pty.shutdown();
                    }
                    event_loop.exit();
                } else {
                    self.close_tab(tab_id);
                    if self.quit_requested {
                        event_loop.exit();
                    }
                }
            }
            UserEvent::ExtensionWake => {
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            UserEvent::ShaderCompiled {
                tab_id,
                uid,
                result,
            } => {
                let changed = if tab_id == self.active_tab {
                    self.state
                        .as_mut()
                        .map(|st| st.term.shaders.finish_compile(uid, result))
                        .unwrap_or(false)
                } else {
                    self.inactive_tabs
                        .get_mut(&tab_id)
                        .map(|tab| tab.term.shaders.finish_compile(uid, result))
                        .unwrap_or(false)
                };
                if changed {
                    self.preview_dirty.insert(tab_id);
                    self.frame_dirty = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            UserEvent::BackgroundShaderCompiled {
                key,
                generation,
                result,
            } => {
                if self
                    .background
                    .finish_shader_compile(key, generation, result)
                {
                    self.preview_dirty.insert(self.active_tab);
                    self.frame_dirty = true;
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            UserEvent::BackgroundFrame {
                tab_id,
                generation,
                width,
                height,
                rgba,
            } => {
                if self
                    .background
                    .handle_video_frame(tab_id, generation, width, height, rgba)
                {
                    self.frame_dirty = true;
                    self.preview_dirty.insert(tab_id);
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                }
            }
            UserEvent::ExtensionsInstalled(report) => {
                if report.installed_enabled.is_empty() {
                    log::debug!(
                        "extensions: background install finished with no new enabled extensions"
                    );
                    return;
                }
                log::info!(
                    "extensions: background install finished ({} enabled extension(s) ready); asking to restart",
                    report.installed_enabled.len()
                );
                if let Some(st) = self.state.as_mut() {
                    st.ime_preedit.clear();
                }
                self.restart_prompt = Some(RestartPrompt {
                    ready: report.installed_enabled,
                    failed: report.failed,
                    hover: None,
                    rects: Vec::new(),
                });
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            #[cfg(target_arch = "wasm32")]
            UserEvent::ClipboardPaste(text) => {
                if !text.is_empty() {
                    let now = Instant::now();
                    self.send_paste_text(&text, now);
                }
            }
            #[cfg(target_arch = "wasm32")]
            UserEvent::WebInitDone => {
                let Some(slot) = self.web_init_result.take() else {
                    return;
                };
                let result = slot.borrow_mut().take();
                let Some(window) = self.window.clone() else {
                    return;
                };
                let Some(font) = self.preloaded_font.take() else {
                    return;
                };
                match result {
                    Some(Ok(renderer)) => {
                        if let Err(err) = self.finish_init(&window, font, renderer) {
                            let msg = format!("rsko web init failed: {err:#}");
                            log::error!("{msg}");
                            web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(&msg));
                            event_loop.exit();
                        }
                    }
                    Some(Err(err)) => {
                        let msg = format!("rsko web renderer failed: {err}");
                        log::error!("{msg}");
                        web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(&msg));
                        event_loop.exit();
                    }
                    None => {}
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_arch = "wasm32")]
        self.flush_pending_wasm_keys(event_loop);
        let now = Instant::now();
        if now >= self.next_config_poll {
            self.next_config_poll = now + Duration::from_millis(400);
            self.refresh_display_rate();
            self.reload_config_if_changed(now);
        }
        if self.quit_requested {
            event_loop.exit();
            return;
        }
        if self.state.is_some() {
            self.extension_on_frame(now);
            if self.quit_requested {
                event_loop.exit();
                return;
            }
        }
        #[cfg(unix)]
        if self.pending_drop.is_some() {
            self.poll_tab_drop(now);
        }
        if self.active_resize_due.is_some_and(|due| now >= due) {
            self.active_resize_due = None;
            self.apply_pending_active_resize(now);
        }
        if self.inactive_resize_due.is_some() {
            self.process_inactive_resize(now);
        }
        let poll_at = self.next_config_poll;
        let pacing = self.config.ui.frame_pacing;
        let cube_animating = self.cube_animating();
        let rotate_animating = self.tab_rotate.is_some();
        let bg_animating = if self.state.is_some() {
            self.tab_index(self.active_tab)
                .map(|i| {
                    self.background
                        .is_animating(&self.config, now, self.active_tab, i + 1)
                })
                .unwrap_or(false)
        } else {
            false
        };
        let cube_visible = self.cube.open || self.cube.anim > 0.001;
        let preview_pending = cube_visible
            && !rotate_animating
            && self.active_resize_due.is_none()
            && self.inactive_resize_due.is_none()
            && self.state.as_ref().is_some_and(|st| {
                !st.renderer.has_fresh_previews(&self.tabs) || !self.preview_dirty.is_empty()
            });
        let preview_due = self.last_preview_update + Duration::from_millis(40);
        let mut wake_cap = poll_at;
        if preview_pending {
            if now >= preview_due {
                if pacing {
                    self.frame_dirty = true;
                } else if let Some(w) = &self.window {
                    w.request_redraw();
                }
            } else {
                wake_cap = wake_cap.min(preview_due);
            }
        }
        if let Some(due) = self.active_resize_due {
            wake_cap = wake_cap.min(due);
        }
        if let Some(due) = self.inactive_resize_due {
            wake_cap = wake_cap.min(due);
        }
        let Some(st) = self.state.as_mut() else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(wake_cap));
            return;
        };
        st.now = now;
        let _ = &self.cube;
        if let Some(deadline) = st.sync_deadline {
            if now >= deadline {
                st.sync_deadline = None;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
        }
        if st.sync_output_blocking(now) {
            let until = st
                .sync_deadline
                .map(|deadline| deadline.min(poll_at))
                .unwrap_or(poll_at);
            event_loop.set_control_flow(ControlFlow::WaitUntil(until));
            return;
        }
        let cursor_phase = st.cursor_visible_phase(&self.config, now);
        let search_phase = st.search_caret_visible(&self.config, now);
        let (slow_blink, fast_blink) = st.term.has_blinking_cells();
        let text_blink_due = (slow_blink
            && st.text_blink_phase(now, false) != st.last_text_blink_slow)
            || (fast_blink && st.text_blink_phase(now, true) != st.last_text_blink_fast);
        let blink_due = cursor_phase != st.last_cursor_phase
            || (if st.search.open {
                search_phase != st.last_search_phase
            } else {
                !st.last_search_phase
            })
            || text_blink_due;
        if cube_visible && (blink_due || bg_animating) {
            let active = self.active_tab;
            self.preview_dirty.insert(active);
        }
        let animations_active = st.has_frame_animations(&self.config, now)
            || blink_due
            || cube_animating
            || rotate_animating
            || bg_animating;
        let next_wake = st.next_wake_time(&self.config, now);
        if animations_active && pacing {
            self.frame_dirty = true;
        }
        if pacing {
            if self.frame_dirty {
                if self.next_frame_at.is_none() {
                    self.next_frame_at = Some(now);
                }
                let due = self.next_frame_at.unwrap_or(now);
                if !self.frame_requested && now >= due {
                    if let Some(w) = &self.window {
                        w.request_redraw();
                    }
                    self.frame_requested = true;
                }
                let mut wake = wake_cap;
                if !self.frame_requested {
                    wake = wake.min(due);
                }
                if let Some(t) = next_wake {
                    wake = wake.min(t);
                }
                event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
            } else if let Some(t) = next_wake {
                event_loop.set_control_flow(ControlFlow::WaitUntil(t.min(wake_cap)));
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(wake_cap));
            }
        } else if animations_active {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Wait);
        } else if let Some(t) = next_wake {
            event_loop.set_control_flow(ControlFlow::WaitUntil(t.min(wake_cap)));
        } else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(wake_cap));
        }
        #[cfg(unix)]
        if self.pending_drop.is_some() {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(12)));
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.shutdown_extensions();
        if let Some(st) = self.state.as_mut() {
            st.pty.shutdown();
        }
        for (_, mut tab) in self.inactive_tabs.drain() {
            tab.pty.shutdown();
        }
        self.state = None;
        self.window = None;
    }
}

/// Decode the bundled PNG icon into a winit window/taskbar icon.
#[cfg(not(target_arch = "wasm32"))]
fn load_window_icon() -> Option<WinitIcon> {
    const ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => bytes.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(info.width as usize * info.height as usize * 4);
            for px in bytes.chunks_exact(3) {
                out.extend_from_slice(px);
                out.push(255);
            }
            out
        }
        _ => return None,
    };
    WinitIcon::from_rgba(rgba, info.width, info.height).ok()
}

fn parse_osc7_cwd(raw: &str) -> Option<PathBuf> {
    let rest = raw.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let encoded = &rest[slash..];
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&out).into_owned());
    if path.is_dir() {
        Some(path)
    } else {
        None
    }
}

fn mods_from_state(m: ModifiersState) -> Mods {
    Mods {
        shift: m.shift_key(),
        ctrl: m.control_key(),
        alt: m.alt_key(),
        super_key: m.super_key(),
    }
}

impl App {
    /// Spawn a fresh rsko process with the same config/cwd/initial command,
    /// then quit this window. The new process picks up freshly installed
    /// extensions from the cache on startup.
    #[cfg(target_arch = "wasm32")]
    fn restart_rsko(&mut self) -> bool {
        false
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn restart_rsko(&mut self) -> bool {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => {
                log::error!("failed to locate rsko executable for restart: {e}");
                return false;
            }
        };
        let config_path =
            std::fs::canonicalize(&self.config_path).unwrap_or_else(|_| self.config_path.clone());
        let mut command = Command::new(exe);
        command.arg("--config").arg(&config_path);
        if let Some(cwd) = &self.launch.cwd {
            let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.clone());
            if cwd.is_dir() {
                command.arg("-C").arg(cwd);
            }
        }
        if !self.launch.command.is_empty() {
            command.arg("-e").args(&self.launch.command);
        }
        command.stdin(Stdio::null());
        #[cfg(unix)]
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            command.creation_flags(DETACHED_PROCESS);
        }
        match command.spawn() {
            Ok(_) => {
                log::info!("restarting rsko to apply extension changes");
                self.restart_prompt = None;
                self.quit_requested = true;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                true
            }
            Err(e) => {
                log::error!("failed to restart rsko: {e}");
                false
            }
        }
    }

    fn handle_resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if let Some(st) = self.state.as_mut() {
            st.renderer.resize(width, height);
        }
        // Keep the current grid visible (clipped/extended by the renderer)
        // while the user drags; apply the actual reflow and PTY size change
        // once the resize has been idle for ACTIVE_RESIZE_DELAY.
        self.pending_window_size = Some((width, height));
        self.active_resize_due = Some(Instant::now() + ACTIVE_RESIZE_DELAY);
        self.schedule_inactive_resize();
        self.last_preview_update = instant_ago(Duration::from_secs(5));
        self.preview_cursor = self.tab_index(self.active_tab).unwrap_or(0);
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn apply_pending_active_resize(&mut self, now: Instant) {
        let Some((width, height)) = self.pending_window_size.take() else {
            self.active_resize_due = None;
            return;
        };
        if let Some(st) = self.state.as_mut() {
            st.recompute_layout(width, height, &self.config);
            self.last_preview_update = instant_sub(now, Duration::from_secs(5));
            self.preview_cursor = self.tab_index(self.active_tab).unwrap_or(0);
            self.preview_dirty.insert(self.active_tab);
            if let Some(st) = self.state.as_mut() {
                st.now = now;
            }
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn cancel_pending_active_resize(&mut self) {
        self.pending_window_size = None;
        self.active_resize_due = None;
    }

    pub(super) fn zoom_font(&mut self, steps: f32) {
        let old_size = self.config.font.size;
        let new_size = zoomed_font_size(old_size, steps);
        if (new_size - old_size).abs() < 0.001 {
            return;
        }
        self.config.font.size = new_size;
        let cfg = self.config.clone();
        let window = self.window.clone();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let mut applied = false;
        match FontEngine::new(&cfg.font, st.scale_factor) {
            Ok(font) => {
                applied = true;
                st.font = font;
                st.pad_x = (cfg.window.padding_x * st.scale_factor).round();
                st.pad_y = (cfg.window.padding_y * st.scale_factor).round() + st.titlebar_h;
                st.renderer.clear_atlas();
                st.cursor.reset();
                st.vfx.reset();
                st.text_fade.reset();
                st.scroll.visual = 0.0;
                st.scroll.target = 0.0;
                st.scroll.vel = 0.0;
                st.scroll.elastic = false;
                st.scroll.skip_decay = false;
                st.scroll_accum = 0.0;
                st.zoom_accum = 0.0;
                let (win_w, win_h) = window
                    .as_ref()
                    .map(|w| {
                        let s = w.inner_size();
                        (s.width.max(1), s.height.max(1))
                    })
                    .unwrap_or((1, 1));
                st.recompute_layout(win_w, win_h, &cfg);
                let px_w = (st.cols as f32 * st.font.cell_w).round() as usize;
                let px_h = (st.rows as f32 * st.font.cell_h).round() as usize;
                st.term.set_pixel_size(px_w, px_h);
                st.pty.resize(st.cols, st.rows, px_w, px_h);
                if let Some(w) = &window {
                    w.request_redraw();
                }
                log::info!("font zoom: {:.1}pt", cfg.font.size);
            }
            Err(e) => {
                self.config.font.size = old_size;
                log::error!("font zoom failed: {e:#}");
            }
        }
        if applied {
            self.cancel_pending_active_resize();
        }
        self.schedule_inactive_resize();
        self.last_preview_update = instant_ago(Duration::from_secs(5));
        self.preview_cursor = self.tab_index(self.active_tab).unwrap_or(0);
        self.preview_dirty.extend(self.tabs.iter().copied());
    }

    fn handle_scale_factor(&mut self, scale_factor: f64) {
        let sf = scale_factor as f32;
        let cfg = self.config.clone();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if (sf - st.scale_factor).abs() < 1e-4 {
            return;
        }
        let mut applied = false;
        match FontEngine::new(&cfg.font, sf) {
            Ok(font) => {
                applied = true;
                st.font = font;
                st.scale_factor = sf;
                st.pad_x = (cfg.window.padding_x * sf).round();
                let custom = custom_titlebar_for(&cfg);
                st.titlebar_h = titlebar_height_for(custom, sf);
                st.pad_y = (cfg.window.padding_y * sf).round() + st.titlebar_h;
                st.renderer.clear_atlas();
                st.cursor.reset();
                st.vfx.reset();
                st.text_fade.reset();
                st.scroll.visual = 0.0;
                st.scroll.target = 0.0;
                st.scroll.vel = 0.0;
                st.scroll.elastic = false;
                st.scroll.skip_decay = false;
                let (win_w, win_h) = self
                    .window
                    .as_ref()
                    .map(|w| (w.inner_size().width.max(1), w.inner_size().height.max(1)))
                    .unwrap_or((1, 1));
                st.recompute_layout(win_w, win_h, &cfg);
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            Err(e) => log::error!("failed to rebuild fonts for new scale factor: {e:#}"),
        }
        if applied {
            self.cancel_pending_active_resize();
        }
        self.schedule_inactive_resize();
        self.last_preview_update = instant_ago(Duration::from_secs(5));
        self.preview_cursor = self.tab_index(self.active_tab).unwrap_or(0);
        self.preview_dirty.extend(self.tabs.iter().copied());
    }

    fn handle_pty_output(&mut self, mut bytes: Vec<u8>) {
        let active_id = self.active_tab;
        if !self.extension_filter_pty_output(active_id, &mut bytes) {
            return;
        }
        if bytes.is_empty() || self.active_tab != active_id {
            return;
        }
        let osc52_enabled = self.config.behavior.osc52;
        let track_foreground = !self.config.ui.text_fade_exclude_apps.is_empty();
        let window = self.window.clone();
        let default_title = self.config.window.title.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let proxy = self.proxy.clone();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let now = Instant::now();
        let old_history = st.term.history.len();
        let old_cwd = st.term.cwd.clone();
        let was_following = st.term.display_offset == 0 && st.scroll.target <= 0.01;
        let was_sync = st.term.modes.synchronized_output;
        crate::term::parser::feed(&mut st.parser, &mut st.term, &bytes);
        #[cfg(not(target_arch = "wasm32"))]
        for req in st.term.take_pending_shader_compiles() {
            spawn_terminal_shader_compile(proxy.clone(), active_id, req);
        }
        #[cfg(target_arch = "wasm32")]
        compile_pending_terminal_shaders(&mut st.term);
        if track_foreground {
            st.refresh_foreground_app();
        }
        let (title_event, title_update) = if st.term.title_changed {
            let clean: String = st.term.title.chars().filter(|c| !c.is_control()).collect();
            let title = if clean.trim().is_empty() {
                default_title.clone()
            } else {
                clean
            };
            let event = (title != st.last_title).then(|| title.clone());
            (event, Some(title))
        } else {
            (None, None)
        };
        let cwd_event = if st.term.cwd != old_cwd {
            st.term.cwd.clone()
        } else {
            None
        };
        let sync_active = st.term.modes.synchronized_output;
        if sync_active && !was_sync {
            // Hold rendered frames until mode 2026 is disabled, with a short
            // safety timeout so an application forgetting `l` cannot freeze
            // the window forever.
            st.sync_deadline = Some(now + Duration::from_millis(150));
        } else if !sync_active {
            st.sync_deadline = None;
        }
        let new_history = st.term.history.len();

        // Keep a scrolled-back view anchored when new lines enter scrollback.
        let new_off = st.term.display_offset as f32;
        if (new_off - st.scroll.target).abs() > 0.001 {
            let diff = new_off - st.scroll.target;
            st.scroll.visual += diff;
            st.scroll.target = new_off;
            st.scroll.vel = 0.0;
        }

        // Smooth output scrolling: when following the live output, new lines
        // pushed into scrollback start as a temporary visual offset that eases
        // back to zero, so output slides up instead of jumping.
        let added = new_history.saturating_sub(old_history) as f32;
        let smooth_output = self.config.scrolling.smooth && self.config.scrolling.duration_ms > 0;
        let old_visual = st.scroll.visual;
        st.scroll.visual = smooth_output_scroll(
            st.scroll.visual,
            added,
            st.rows as f32,
            smooth_output,
            was_following,
            st.term.alt_active,
        );
        if st.scroll.visual > old_visual + 0.001 {
            // Automatic smooth output scrolling keeps the elastic spring.
            st.scroll.skip_decay = true;
            st.scroll.elastic = true;
            st.scroll.vel = 0.0;
        }

        // Terminal replies (DA, DSR, colors, kitty keyboard, ...).
        if !st.term.responses.is_empty() {
            let resp = std::mem::take(&mut st.term.responses);
            let _ = st.pty.write_all(&resp);
        }

        // OSC 52 clipboard writes / queries.
        if !st.term.clipboard_sets.is_empty() || !st.term.clipboard_queries.is_empty() {
            let sets = std::mem::take(&mut st.term.clipboard_sets);
            let queries = std::mem::take(&mut st.term.clipboard_queries);
            clipboard::apply_osc52(st, sets, queries, osc52_enabled);
        }

        // Window title from OSC 0/2.
        if st.term.title_changed {
            st.term.title_changed = false;
            if let Some(title) = title_update {
                if title != st.last_title {
                    if let Some(w) = &window {
                        w.set_title(&title);
                    }
                    st.last_title = title;
                }
            }
        }
        st.term.bell = false;

        st.sync_epoch();
        if st.search.open {
            st.search.on_terminal_update(&st.term);
        }
        // Output should make the cursor solid again.
        st.blink_origin = now;
        if let Some(w) = &window {
            if !st.sync_output_blocking(now) {
                w.request_redraw();
            }
        }
        if let Some(title) = title_event {
            self.notify_extensions_title_changed(active_id, &title);
        }
        if let Some(cwd) = cwd_event {
            self.notify_extensions_cwd_changed(active_id, &cwd);
        }
    }

    fn refresh_hover(&mut self, _now: Instant) {
        let open_urls = self.config.behavior.open_urls;
        let direct_click = self.config.behavior.link_click == LinkClickMode::Direct;
        let window = self.window.clone();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let Some((x, y)) = st.last_mouse_pos else {
            return;
        };
        let hover_links = open_urls && (direct_click || st.mods.ctrl);
        let changed = st.update_hover_at(x, y, hover_links, window.as_ref());
        if changed {
            if let Some(w) = &window {
                w.request_redraw();
            }
        }
    }

    fn open_url_external(&self, url: &str) {
        log::info!("opening link/path {url}");
        #[cfg(target_arch = "wasm32")]
        {
            if let Some(window) = web_sys::window() {
                let _ = window.open_with_url_and_target(url, "_blank");
            }
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            #[cfg(windows)]
            let mut cmd = {
                let mut c = std::process::Command::new("rundll32.exe");
                c.arg("url.dll,FileProtocolHandler").arg(url);
                c
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut c = std::process::Command::new("xdg-open");
                c.arg(url);
                c
            };
            let _ = cmd
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
}

impl State {
    pub fn set_cursor_icon(&mut self, icon: CursorIcon, window: Option<&Arc<Window>>) {
        if self.cursor_icon != icon {
            self.cursor_icon = icon;
            if let Some(w) = window {
                w.set_cursor(icon);
            }
        }
    }
}

fn zoomed_font_size(current: f32, steps: f32) -> f32 {
    (current + steps).clamp(6.0, 72.0)
}

/// Compute the new visual scroll offset after `added_lines` of new output.
/// While following the live bottom, new lines are applied as a temporary
/// scrollback offset (showing the previous frame's content) that the existing
/// smooth-scroll animation eases back to zero. The lag is capped so fast
/// streaming output stays close to live.
fn smooth_output_scroll(
    visual: f32,
    added_lines: f32,
    rows: f32,
    smooth: bool,
    following: bool,
    alt: bool,
) -> f32 {
    if !smooth || !following || alt || added_lines <= 0.0 {
        return visual;
    }
    let rows = rows.max(1.0);
    // Allow up to four screens of smooth glide before falling back to a
    // tightly bounded lag for very fast bulk output.
    let max_lag = (rows * 4.0).clamp(4.0, 400.0);
    (visual + added_lines).min(max_lag)
}

fn frame_interval_for(rate: FrameRate, display_refresh_mhz: Option<u32>) -> Duration {
    match rate {
        FrameRate::Fixed(fps) => {
            Duration::from_nanos((1_000_000_000u64 / fps.clamp(1, 1000) as u64).max(1))
        }
        FrameRate::Display => {
            let mhz = display_refresh_mhz
                .filter(|&m| (1000..=1_000_000).contains(&m))
                .unwrap_or(60_000);
            Duration::from_nanos((1_000_000_000_000u64 / mhz as u64).max(1))
        }
    }
}

/// Next fixed-cadence frame deadline: preserve the phase from the previous
/// deadline; after a stall/suspend skip missed slots instead of bursting
/// catch-up frames.
fn next_paced_deadline(prev: Option<Instant>, now: Instant, interval: Duration) -> Instant {
    match prev {
        Some(prev) => {
            let mut candidate = prev.checked_add(interval).unwrap_or(now);
            if candidate <= now {
                let behind = now.saturating_duration_since(candidate);
                let step_ns = interval.as_nanos().max(1);
                let steps = ((behind.as_nanos() / step_ns) + 1).min(u32::MAX as u128) as u32;
                candidate = candidate
                    .checked_add(interval.saturating_mul(steps))
                    .unwrap_or_else(|| now + interval);
            }
            candidate
        }
        None => now + interval,
    }
}

#[cfg(test)]
mod tests {
    use super::{frame_interval_for, next_paced_deadline, smooth_output_scroll, zoomed_font_size};
    use crate::config::FrameRate;
    use std::time::Duration;
    use web_time::Instant;

    #[test]
    fn font_zoom_steps_and_clamps() {
        assert_eq!(zoomed_font_size(14.0, 1.0), 15.0);
        assert_eq!(zoomed_font_size(14.0, -1.0), 13.0);
        assert_eq!(zoomed_font_size(71.5, 2.0), 72.0);
        assert_eq!(zoomed_font_size(6.5, -2.0), 6.0);
    }

    #[test]
    fn frame_pacing_keeps_phase_and_skips_missed_frames() {
        let t0 = Instant::now();
        let interval = Duration::from_nanos(1_000_000_000 / 60);
        let first = next_paced_deadline(None, t0, interval);
        assert_eq!(first, t0 + interval);
        // On time: advance exactly one interval from the previous deadline.
        let second = next_paced_deadline(Some(first), first + Duration::from_millis(1), interval);
        assert_eq!(second, first + interval);
        // Early/just-before-deadline updates still target the same next slot.
        let same = next_paced_deadline(
            Some(first),
            first.checked_sub(Duration::from_millis(1)).unwrap(),
            interval,
        );
        assert_eq!(same, first + interval);
        // A long stall skips missed slots and lands strictly in the future.
        let late = second + interval * 5 + Duration::from_millis(3);
        let next = next_paced_deadline(Some(second), late, interval);
        assert!(next > late);
        assert!(next - late <= interval);
        // Display-refresh mode uses monitor millihertz and falls back to 60Hz.
        assert_eq!(
            frame_interval_for(FrameRate::Fixed(60), Some(144_000)),
            interval
        );
        assert_eq!(
            frame_interval_for(FrameRate::Display, Some(144_000)),
            Duration::from_nanos(1_000_000_000_000 / 144_000)
        );
        assert_eq!(
            frame_interval_for(FrameRate::Display, Some(60_000)),
            frame_interval_for(FrameRate::Fixed(60), None)
        );
        assert_eq!(
            frame_interval_for(FrameRate::Display, None),
            frame_interval_for(FrameRate::Fixed(60), None)
        );
    }

    #[test]
    fn output_scroll_offsets_and_caps() {
        // One new line while at the bottom starts a 1-line offset.
        assert_eq!(smooth_output_scroll(0.0, 1.0, 55.0, true, true, false), 1.0);
        // Additional output accumulates while the previous ease is running.
        assert_eq!(smooth_output_scroll(0.5, 1.0, 55.0, true, true, false), 1.5);
        // Medium bulk output (e.g. seq 1 100 / fastfetch) keeps the previous
        // screen and glides through all lines without jumping.
        assert_eq!(
            smooth_output_scroll(0.0, 100.0, 55.0, true, true, false),
            100.0
        );
        assert_eq!(
            smooth_output_scroll(15.0, 5.0, 55.0, true, true, false),
            20.0
        );
        // Very fast streaming is capped at four screens (220 lines here).
        assert_eq!(
            smooth_output_scroll(200.0, 50.0, 55.0, true, true, false),
            220.0
        );
        // No offset when scrolled back, in alt screen, or smooth scrolling off.
        assert_eq!(
            smooth_output_scroll(0.0, 3.0, 55.0, true, false, false),
            0.0
        );
        assert_eq!(smooth_output_scroll(0.0, 3.0, 55.0, true, true, true), 0.0);
        assert_eq!(
            smooth_output_scroll(0.0, 3.0, 55.0, false, true, false),
            0.0
        );
        assert_eq!(smooth_output_scroll(0.0, 0.0, 55.0, true, true, false), 0.0);
    }
}
