//! Minimal nested Wayland compositor/WM rendered inside an rsko tab.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, RawFd};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use memmap2::{Mmap, MmapOptions};
use rsko_ext::{Host, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER};
use wayland_protocols::xdg::decoration::zv1::server::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::server::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_source,
    wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor,
    wl_subsurface, wl_surface, wl_touch,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource, WEnum,
};
use xkbcommon::xkb;

pub const TITLEBAR_H: f32 = 26.0;
pub const EDGE_GRAB: f32 = 6.0;
pub const CLOSE_W: f32 = 22.0;
pub const CLOSE_H: f32 = 18.0;
pub const CLOSE_MARGIN: f32 = 4.0;
pub const MIN_WINDOW_W: f32 = 80.0;
pub const MIN_WINDOW_H: f32 = 50.0;

#[derive(Clone, Debug)]
pub struct WindowView {
    pub id: u64,
    pub title: String,
    /// Full-window top-left in terminal-grid-local physical pixels.
    pub x: f32,
    pub y: f32,
    /// Client content size in logical pixels (excludes titlebar).
    pub width: f32,
    pub height: f32,
    /// Host UI scale used for chrome metrics.
    pub scale: f32,
    pub buffer_version: u64,
    pub pixels: Arc<Vec<u8>>,
    pub pixel_width: u32,
    pub pixel_height: u32,
}

impl WindowView {
    pub fn titlebar_h(&self) -> f32 {
        TITLEBAR_H * self.scale
    }

    pub fn edge_grab(&self) -> f32 {
        EDGE_GRAB * self.scale
    }

    pub fn full_height(&self) -> f32 {
        self.height + self.titlebar_h()
    }

    pub fn close_rect(&self) -> (f32, f32, f32, f32) {
        let cw = CLOSE_W * self.scale;
        let ch = CLOSE_H * self.scale;
        let margin = CLOSE_MARGIN * self.scale;
        (
            self.x + self.width - cw - margin,
            self.y + (self.titlebar_h() - ch) * 0.5,
            cw,
            ch,
        )
    }

    pub fn contains(&self, x: f32, y: f32, margin: f32) -> bool {
        x >= self.x - margin
            && x <= self.x + self.width + margin
            && y >= self.y - margin
            && y <= self.y + self.full_height() + margin
    }

    pub fn contains_client(&self, x: f32, y: f32) -> bool {
        x >= self.x
            && x <= self.x + self.width
            && y >= self.y + self.titlebar_h()
            && y <= self.y + self.full_height()
    }
}

#[derive(Clone, Debug)]
pub struct SharedState {
    pub version: u64,
    /// Windows in bottom-to-top stacking order.
    pub windows: Vec<WindowView>,
    pub focused_id: u64,
    pub pointer_grabbed: bool,
    pub active: bool,
    pub ui_scale: f32,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            version: 0,
            windows: Vec::new(),
            focused_id: 0,
            pointer_grabbed: false,
            active: false,
            ui_scale: 1.0,
        }
    }
}

impl SharedState {
    pub fn window_at(&self, x: f32, y: f32) -> Option<&WindowView> {
        self.windows
            .iter()
            .rev()
            .find(|w| w.contains(x, y, w.edge_grab()))
    }

    pub fn client_at(&self, x: f32, y: f32) -> Option<&WindowView> {
        self.windows.iter().rev().find(|w| w.contains_client(x, y))
    }
}

#[derive(Debug)]
pub enum InputEvent {
    Viewport {
        width: f32,
        height: f32,
        scale: f32,
    },
    SetActive(bool),
    PointerMove {
        x: f32,
        y: f32,
    },
    PointerButton {
        x: f32,
        y: f32,
        button: i32,
        pressed: bool,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Key {
        keycode: u32,
        pressed: bool,
        mods: u32,
    },
    FrameDone,
    Stop,
}

struct EventFd(RawFd);

unsafe impl Send for EventFd {}
unsafe impl Sync for EventFd {}

impl EventFd {
    fn new() -> io::Result<Self> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(fd))
        }
    }

    fn raw_fd(&self) -> RawFd {
        self.0
    }

    fn wake(&self) {
        let one: u64 = 1;
        unsafe {
            let _ = libc::write(
                self.0,
                (&one as *const u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            );
        }
    }

    fn drain(&self) {
        let mut value: u64 = 0;
        unsafe {
            while libc::read(
                self.0,
                (&mut value as *mut u64).cast::<libc::c_void>(),
                std::mem::size_of::<u64>(),
            ) > 0
            {}
        }
    }
}

impl Drop for EventFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

#[derive(Clone)]
pub struct CompositorHandle {
    tx: Sender<InputEvent>,
    eventfd: Arc<EventFd>,
}

impl CompositorHandle {
    pub fn send(&self, event: InputEvent) {
        let _ = self.tx.send(event);
        self.eventfd.wake();
    }

    pub fn set_viewport(&self, width: f32, height: f32, scale: f32) {
        self.send(InputEvent::Viewport {
            width,
            height,
            scale,
        });
    }

    pub fn set_active(&self, active: bool) {
        self.send(InputEvent::SetActive(active));
    }

    pub fn frame_done(&self) {
        self.send(InputEvent::FrameDone);
    }
}

pub struct CompositorRuntime {
    pub handle: CompositorHandle,
    join: Option<JoinHandle<()>>,
}

impl Drop for CompositorRuntime {
    fn drop(&mut self) {
        self.handle.send(InputEvent::Stop);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Clone, Copy)]
struct SurfaceUid(u64);

struct DeadClients(Arc<Mutex<Vec<ClientId>>>);

impl ClientData for DeadClients {
    fn disconnected(&self, client_id: ClientId, _reason: DisconnectReason) {
        if let Ok(mut dead) = self.0.lock() {
            dead.push(client_id);
        }
    }
}

#[derive(Default)]
struct ClientResources {
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    output: Option<wl_output::WlOutput>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    None,
    Toplevel,
    Popup,
    Subsurface,
    Cursor,
}

struct BufferPixels {
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
    version: u64,
}

struct SurfaceState {
    resource: wl_surface::WlSurface,
    pending_attach: Option<Option<wl_buffer::WlBuffer>>,
    buffer_scale: i32,
    current_buffer: Option<BufferPixels>,
    next_buffer_version: u64,
    pending_frame_callbacks: Vec<wl_callback::WlCallback>,
    frame_callbacks: Vec<wl_callback::WlCallback>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    xdg_toplevel: Option<xdg_toplevel::XdgToplevel>,
    role: Role,
    title: String,
    app_id: String,
    configure_sent: bool,
    mapped: bool,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    resize_target: Option<(f32, f32)>,
    last_configure_serial: u32,
}

impl SurfaceState {
    fn new(resource: wl_surface::WlSurface) -> Self {
        Self {
            resource,
            pending_attach: None,
            buffer_scale: 1,
            current_buffer: None,
            next_buffer_version: 0,
            pending_frame_callbacks: Vec::new(),
            frame_callbacks: Vec::new(),
            xdg_surface: None,
            xdg_toplevel: None,
            role: Role::None,
            title: String::new(),
            app_id: String::new(),
            configure_sent: false,
            mapped: false,
            x: 24.0,
            y: 24.0,
            width: 320.0,
            height: 200.0,
            resize_target: None,
            last_configure_serial: 0,
        }
    }
}

struct ShmPoolState {
    client: ClientId,
    file: File,
    mmap: Option<Arc<Mmap>>,
}

struct ShmBufferState {
    client: ClientId,
    mmap: Arc<Mmap>,
    offset: usize,
    width: u32,
    height: u32,
    stride: u32,
    argb: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    Resize,
}

struct DragState {
    kind: DragKind,
    uid: u64,
    start_pointer: (f32, f32),
    start_x: f32,
    start_y: f32,
    start_width: f32,
    start_height: f32,
    offset: (f32, f32),
    edges: u32,
}

const EDGE_LEFT: u32 = 1;
const EDGE_RIGHT: u32 = 2;
const EDGE_TOP: u32 = 4;
const EDGE_BOTTOM: u32 = 8;

struct XkbState {
    keymap_fd: File,
    keymap_size: u32,
    shift_mask: u32,
    ctrl_mask: u32,
    alt_mask: u32,
    super_mask: u32,
}

struct CompositorState {
    shared: Arc<Mutex<SharedState>>,
    host: Host,
    dead_clients: Arc<Mutex<Vec<ClientId>>>,
    next_surface_id: u64,
    surfaces: HashMap<u64, SurfaceState>,
    z_order: Vec<u64>,
    pools: HashMap<wayland_server::backend::ObjectId, ShmPoolState>,
    buffers: HashMap<wayland_server::backend::ObjectId, ShmBufferState>,
    clients: HashMap<ClientId, ClientResources>,
    viewport_w: f32,
    viewport_h: f32,
    ui_scale: f32,
    active: bool,
    focused: u64,
    pointer_focus: u64,
    pointer_pos: (f32, f32),
    pointer_grabbed: bool,
    button_grab: Option<u64>,
    drag: Option<DragState>,
    pressed_buttons: HashMap<u32, u64>,
    serial: u32,
    started: Instant,
    xkb: Option<XkbState>,
    last_mods_mask: u32,
}

impl CompositorState {
    fn new(
        host: Host,
        shared: Arc<Mutex<SharedState>>,
        dead_clients: Arc<Mutex<Vec<ClientId>>>,
        viewport: (f32, f32),
    ) -> Self {
        let xkb = Self::make_xkb().ok();
        Self {
            shared,
            host,
            dead_clients,
            next_surface_id: 1,
            surfaces: HashMap::new(),
            z_order: Vec::new(),
            pools: HashMap::new(),
            buffers: HashMap::new(),
            clients: HashMap::new(),
            viewport_w: viewport.0.max(80.0),
            viewport_h: viewport.1.max(60.0),
            ui_scale: 1.0,
            active: false,
            focused: 0,
            pointer_focus: 0,
            pointer_pos: (0.0, 0.0),
            pointer_grabbed: false,
            button_grab: None,
            drag: None,
            pressed_buttons: HashMap::new(),
            serial: 1,
            started: Instant::now(),
            xkb,
            last_mods_mask: 0,
        }
    }

    fn make_xkb() -> Result<XkbState, String> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "",
            "",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| "failed to compile xkb keymap".to_string())?;
        let mut text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        text.push('\0');
        let name = std::ffi::CString::new("rsko-keymap").unwrap();
        let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(format!(
                "memfd_create failed: {}",
                io::Error::last_os_error()
            ));
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(text.as_bytes())
            .map_err(|e| format!("write keymap: {e}"))?;
        let _ = file.seek(SeekFrom::Start(0));
        let mod_mask = |name: &str| -> u32 {
            let idx = keymap.mod_get_index(name);
            if idx < 32 {
                1u32 << idx
            } else {
                0
            }
        };
        Ok(XkbState {
            keymap_fd: file,
            keymap_size: text.len() as u32,
            shift_mask: mod_mask("Shift"),
            ctrl_mask: mod_mask("Control"),
            alt_mask: mod_mask("Mod1"),
            super_mask: mod_mask("Mod4"),
        })
    }

    fn next_serial(&mut self) -> u32 {
        let s = self.serial;
        self.serial = self.serial.wrapping_add(1).max(1);
        s
    }

    fn time_ms(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn mods_mask(&self, mods: u32) -> u32 {
        let Some(xkb) = &self.xkb else {
            return 0;
        };
        let mut mask = 0;
        if mods & MOD_SHIFT != 0 {
            mask |= xkb.shift_mask;
        }
        if mods & MOD_CTRL != 0 {
            mask |= xkb.ctrl_mask;
        }
        if mods & MOD_ALT != 0 {
            mask |= xkb.alt_mask;
        }
        if mods & MOD_SUPER != 0 {
            mask |= xkb.super_mask;
        }
        mask
    }

    fn client_id_of_surface(&self, uid: u64) -> Option<ClientId> {
        self.surfaces
            .get(&uid)?
            .resource
            .client()
            .map(|client| client.id())
    }

    fn pointer_for_surface(&self, uid: u64) -> Option<wl_pointer::WlPointer> {
        let cid = self.client_id_of_surface(uid)?;
        self.clients.get(&cid)?.pointer.clone()
    }

    fn keyboard_for_surface(&self, uid: u64) -> Option<wl_keyboard::WlKeyboard> {
        let cid = self.client_id_of_surface(uid)?;
        self.clients.get(&cid)?.keyboard.clone()
    }

    fn output_for_surface(&self, uid: u64) -> Option<wl_output::WlOutput> {
        let cid = self.client_id_of_surface(uid)?;
        self.clients.get(&cid)?.output.clone()
    }

    fn publish(&mut self) {
        let mut windows = Vec::new();
        for &uid in &self.z_order {
            let Some(surface) = self.surfaces.get(&uid) else {
                continue;
            };
            if surface.role != Role::Toplevel || !surface.mapped {
                continue;
            }
            let Some(buffer) = &surface.current_buffer else {
                continue;
            };
            let title = if !surface.title.is_empty() {
                surface.title.clone()
            } else if !surface.app_id.is_empty() {
                surface.app_id.clone()
            } else {
                format!("window {}", uid)
            };
            windows.push(WindowView {
                id: uid,
                title,
                x: surface.x,
                y: surface.y,
                width: surface.width,
                height: surface.height,
                scale: self.ui_scale,
                buffer_version: buffer.version,
                pixels: buffer.pixels.clone(),
                pixel_width: buffer.width,
                pixel_height: buffer.height,
            });
        }
        if let Ok(mut shared) = self.shared.lock() {
            shared.version = shared.version.wrapping_add(1);
            shared.windows = windows;
            shared.focused_id = self.focused;
            shared.pointer_grabbed = self.pointer_grabbed;
            shared.active = self.active;
            shared.ui_scale = self.ui_scale;
        }
        self.host.wake();
    }

    fn focus_surface(&mut self, uid: u64, raise: bool) {
        if uid != 0 {
            if let Some(pos) = self.z_order.iter().position(|&id| id == uid) {
                if raise && pos + 1 != self.z_order.len() {
                    self.z_order.remove(pos);
                    self.z_order.push(uid);
                }
            } else if self.surfaces.contains_key(&uid) {
                self.z_order.push(uid);
            }
        }
        let old = self.focused;
        if old != uid {
            if old != 0 {
                let old_surface = self.surfaces.get(&old).map(|s| s.resource.clone());
                if let (Some(surface), Some(kb)) = (old_surface, self.keyboard_for_surface(old)) {
                    let serial = self.next_serial();
                    let _ = kb.leave(serial, &surface);
                }
            }
            self.focused = uid;
            if uid != 0 {
                if let (Some(surface), Some(kb)) = (
                    self.surfaces.get(&uid).map(|s| s.resource.clone()),
                    self.keyboard_for_surface(uid),
                ) {
                    let serial = self.next_serial();
                    let _ = kb.enter(serial, &surface, Vec::new());
                    let _ = kb.modifiers(serial, self.last_mods_mask, 0, 0, 0);
                }
            }
        }
        self.publish();
    }

    fn clear_client_interaction(&mut self) {
        let old_focus = self.focused;
        if old_focus != 0 {
            let old_surface = self.surfaces.get(&old_focus).map(|s| s.resource.clone());
            if let (Some(surface), Some(kb)) = (old_surface, self.keyboard_for_surface(old_focus)) {
                let serial = self.next_serial();
                let _ = kb.leave(serial, &surface);
            }
        }
        let old_ptr = self.pointer_focus;
        if old_ptr != 0 {
            let old_surface = self.surfaces.get(&old_ptr).map(|s| s.resource.clone());
            if let (Some(surface), Some(ptr)) = (old_surface, self.pointer_for_surface(old_ptr)) {
                let serial = self.next_serial();
                let _ = ptr.leave(serial, &surface);
            }
        }
        self.focused = 0;
        self.pointer_focus = 0;
        self.pointer_grabbed = false;
        self.button_grab = None;
        self.drag = None;
        self.pressed_buttons.clear();
    }

    fn titlebar_h(&self) -> f32 {
        TITLEBAR_H * self.ui_scale
    }

    fn edge_grab(&self) -> f32 {
        EDGE_GRAB * self.ui_scale
    }

    fn window_at(&self, x: f32, y: f32) -> Option<u64> {
        let margin = self.edge_grab();
        for &uid in self.z_order.iter().rev() {
            let Some(s) = self.surfaces.get(&uid) else {
                continue;
            };
            if s.role != Role::Toplevel || !s.mapped || s.current_buffer.is_none() {
                continue;
            }
            let full_h = s.height + self.titlebar_h();
            if x >= s.x - margin
                && x <= s.x + s.width + margin
                && y >= s.y - margin
                && y <= s.y + full_h + margin
            {
                return Some(uid);
            }
        }
        None
    }

    fn client_at(&self, x: f32, y: f32) -> Option<u64> {
        let tb = self.titlebar_h();
        for &uid in self.z_order.iter().rev() {
            let Some(s) = self.surfaces.get(&uid) else {
                continue;
            };
            if s.role != Role::Toplevel || !s.mapped || s.current_buffer.is_none() {
                continue;
            }
            if x >= s.x && x <= s.x + s.width && y >= s.y + tb && y <= s.y + s.height + tb {
                return Some(uid);
            }
        }
        None
    }

    fn clamp_window(surface: &mut SurfaceState, viewport_w: f32, viewport_h: f32, ui_scale: f32) {
        let full_h = surface.height + TITLEBAR_H * ui_scale;
        surface.x = surface.x.clamp(0.0, (viewport_w - surface.width).max(0.0));
        surface.y = surface.y.clamp(0.0, (viewport_h - full_h).max(0.0));
    }

    fn update_pointer_focus(&mut self, x: f32, y: f32) {
        if !self.active {
            return;
        }
        let target = self
            .button_grab
            .or_else(|| self.client_at(x, y))
            .unwrap_or(0);
        if target != self.pointer_focus {
            if self.pointer_focus != 0 {
                let old_surface = self
                    .surfaces
                    .get(&self.pointer_focus)
                    .map(|s| s.resource.clone());
                if let (Some(surf), Some(ptr)) =
                    (old_surface, self.pointer_for_surface(self.pointer_focus))
                {
                    let serial = self.next_serial();
                    let _ = ptr.leave(serial, &surf);
                }
            }
            self.pointer_focus = target;
            if target != 0 {
                let surface = self
                    .surfaces
                    .get(&target)
                    .map(|s| (s.resource.clone(), s.x, s.y));
                if let (Some((surface, sx, sy)), Some(ptr)) =
                    (surface, self.pointer_for_surface(target))
                {
                    let lx = (x - sx) as f64;
                    let ly = (y - (sy + self.titlebar_h())) as f64;
                    let serial = self.next_serial();
                    let _ = ptr.enter(serial, &surface, lx, ly);
                    if ptr.version() >= 5 {
                        let _ = ptr.frame();
                    }
                }
            }
        } else if target != 0 {
            let surface = self
                .surfaces
                .get(&target)
                .map(|s| (s.resource.clone(), s.x, s.y));
            if let (Some((surface, sx, sy)), Some(ptr)) =
                (surface, self.pointer_for_surface(target))
            {
                let _ = surface;
                let lx = (x - sx) as f64;
                let ly = (y - (sy + self.titlebar_h())) as f64;
                let _ = ptr.motion(self.time_ms(), lx, ly);
                if ptr.version() >= 5 {
                    let _ = ptr.frame();
                }
            }
        }
    }

    fn send_configure(&mut self, uid: u64, width: i32, height: i32) {
        let Some(s) = self.surfaces.get(&uid) else {
            return;
        };
        let (Some(xs), Some(tl)) = (s.xdg_surface.clone(), s.xdg_toplevel.clone()) else {
            return;
        };
        let serial = self.next_serial();
        if let Some(s) = self.surfaces.get_mut(&uid) {
            s.last_configure_serial = serial;
        }
        let _ = tl.configure(width, height, Vec::new());
        let _ = xs.configure(serial);
    }

    fn send_initial_configure(&mut self, uid: u64) {
        let Some(s) = self.surfaces.get(&uid) else {
            return;
        };
        if s.configure_sent || s.xdg_toplevel.is_none() {
            return;
        }
        if let Some(s) = self.surfaces.get_mut(&uid) {
            s.configure_sent = true;
        }
        self.send_configure(uid, 0, 0);
    }

    fn place_new_window(&mut self, uid: u64, width: f32, height: f32) {
        let idx = self.z_order.len() as f32;
        let offset = (idx * 24.0) % 180.0;
        if let Some(s) = self.surfaces.get_mut(&uid) {
            s.width = width.max(MIN_WINDOW_W);
            s.height = height.max(MIN_WINDOW_H);
            let scale = self.ui_scale;
            s.x = 24.0 + offset;
            s.y = 24.0 + offset * 0.75;
            Self::clamp_window(s, self.viewport_w, self.viewport_h, scale);
        }
    }

    fn handle_event(&mut self, event: InputEvent, dhandle: &DisplayHandle) -> bool {
        match event {
            InputEvent::Viewport {
                width,
                height,
                scale,
            } => {
                self.viewport_w = width.max(80.0);
                self.viewport_h = height.max(60.0);
                let new_scale = if scale.is_finite() {
                    scale.clamp(0.5, 4.0)
                } else {
                    1.0
                };
                let scale_changed = (self.ui_scale - new_scale).abs() > 0.001;
                self.ui_scale = new_scale;
                let mut changed = scale_changed;
                for s in self.surfaces.values_mut() {
                    if s.role == Role::Toplevel && s.mapped {
                        let ox = s.x;
                        let oy = s.y;
                        Self::clamp_window(s, self.viewport_w, self.viewport_h, self.ui_scale);
                        if (s.x - ox).abs() > 0.01 || (s.y - oy).abs() > 0.01 {
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.publish();
                }
            }
            InputEvent::SetActive(active) => {
                if self.active == active {
                    return false;
                }
                self.active = active;
                if !active {
                    self.clear_client_interaction();
                }
                self.publish();
            }
            InputEvent::PointerMove { x, y } => {
                if !self.active {
                    return false;
                }
                self.pointer_pos = (x, y);
                if self.pointer_grabbed {
                    self.update_drag(x, y);
                } else {
                    self.update_pointer_focus(x, y);
                }
            }
            InputEvent::PointerButton {
                x,
                y,
                button,
                pressed,
            } => {
                if !self.active {
                    return false;
                }
                self.pointer_pos = (x, y);
                let evdev = match button {
                    0 => 0x110, // BTN_LEFT
                    1 => 0x112, // BTN_MIDDLE
                    2 => 0x111, // BTN_RIGHT
                    3 => 0x113, // BTN_SIDE
                    4 => 0x114, // BTN_EXTRA
                    _ => 0x115,
                };
                if pressed {
                    if self.pointer_grabbed {
                        return false;
                    }
                    let Some(uid) = self.window_at(x, y) else {
                        if self.focused != 0 || self.pointer_focus != 0 {
                            self.clear_client_interaction();
                            self.publish();
                        }
                        return false;
                    };
                    let (sx, sy, sw, sh, tb, eg) = match self.surfaces.get(&uid) {
                        Some(s) => {
                            let tb = self.titlebar_h();
                            (s.x, s.y, s.width, s.height + tb, tb, self.edge_grab())
                        }
                        None => return false,
                    };
                    if button == 0 {
                        // Close button.
                        let cw = CLOSE_W * self.ui_scale;
                        let ch = CLOSE_H * self.ui_scale;
                        let cm = CLOSE_MARGIN * self.ui_scale;
                        let close_x = sx + sw - cw - cm;
                        let close_y = sy + (tb - ch) * 0.5;
                        if x >= close_x && x <= close_x + cw && y >= close_y && y <= close_y + ch {
                            if let Some(tl) =
                                self.surfaces.get(&uid).and_then(|s| s.xdg_toplevel.clone())
                            {
                                let _ = tl.close();
                            }
                            return false;
                        }
                        // Edge resize only in the frame zone around the content.
                        let bottom = sy + sh;
                        let top_zone = (eg * 0.75).max(2.0);
                        let left = x >= sx - eg && x < sx;
                        let right = x > sx + sw && x <= sx + sw + eg;
                        let top = y >= sy - eg && y <= sy + top_zone;
                        let bottom_edge = y > bottom && y <= bottom + eg;
                        let mut edges = 0;
                        if left {
                            edges |= EDGE_LEFT;
                        }
                        if right {
                            edges |= EDGE_RIGHT;
                        }
                        if top {
                            edges |= EDGE_TOP;
                        }
                        if bottom_edge {
                            edges |= EDGE_BOTTOM;
                        }
                        if edges != 0 {
                            self.focus_surface(uid, true);
                            self.pointer_focus = 0;
                            self.drag = Some(DragState {
                                kind: DragKind::Resize,
                                uid,
                                start_pointer: (x, y),
                                start_x: sx,
                                start_y: sy,
                                start_width: self.surfaces[&uid].width,
                                start_height: self.surfaces[&uid].height,
                                offset: (0.0, 0.0),
                                edges,
                            });
                            self.pointer_grabbed = true;
                            self.publish();
                            return false;
                        }
                        // Titlebar drag.
                        if y >= sy && y < sy + tb {
                            self.focus_surface(uid, true);
                            self.pointer_focus = 0;
                            self.drag = Some(DragState {
                                kind: DragKind::Move,
                                uid,
                                start_pointer: (x, y),
                                start_x: sx,
                                start_y: sy,
                                start_width: self.surfaces[&uid].width,
                                start_height: self.surfaces[&uid].height,
                                offset: (x - sx, y - sy),
                                edges: 0,
                            });
                            self.pointer_grabbed = true;
                            self.publish();
                            return false;
                        }
                    }
                    // Content button (only inside the client rectangle).
                    let inside_client = x >= sx && x <= sx + sw && y >= sy + tb && y <= sy + sh;
                    if !inside_client {
                        self.focus_surface(uid, true);
                        return false;
                    }
                    self.focus_surface(uid, true);
                    self.update_pointer_focus(x, y);
                    if let Some(s) = self.surfaces.get(&uid) {
                        if let Some(ptr) = self.pointer_for_surface(uid) {
                            let lx = (x - s.x) as f64;
                            let ly = (y - (s.y + self.titlebar_h())) as f64;
                            let serial = self.next_serial();
                            let _ = ptr.button(
                                serial,
                                self.time_ms(),
                                evdev,
                                wl_pointer::ButtonState::Pressed,
                            );
                            let _ = ptr.motion(self.time_ms(), lx, ly);
                            if ptr.version() >= 5 {
                                let _ = ptr.frame();
                            }
                            if self.pressed_buttons.is_empty() {
                                self.button_grab = Some(uid);
                            }
                            self.pressed_buttons.insert(evdev, uid);
                        }
                    }
                } else {
                    if self.pointer_grabbed {
                        if let Some(drag) = self.drag.take() {
                            let _ = drag;
                            self.pointer_grabbed = false;
                            self.publish();
                        }
                    }
                    if let Some(uid) = self.pressed_buttons.remove(&evdev) {
                        let geom = self.surfaces.get(&uid).map(|s| (s.x, s.y));
                        if let (Some((sx, sy)), Some(ptr)) = (geom, self.pointer_for_surface(uid)) {
                            let lx = (x - sx) as f64;
                            let ly = (y - (sy + self.titlebar_h())) as f64;
                            let serial = self.next_serial();
                            let _ = ptr.button(
                                serial,
                                self.time_ms(),
                                evdev,
                                wl_pointer::ButtonState::Released,
                            );
                            let _ = ptr.motion(self.time_ms(), lx, ly);
                            if ptr.version() >= 5 {
                                let _ = ptr.frame();
                            }
                        }
                    }
                    if self.pressed_buttons.is_empty() {
                        self.button_grab = None;
                        self.update_pointer_focus(x, y);
                    }
                }
            }
            InputEvent::Wheel { x, y, dx, dy } => {
                if !self.active {
                    return false;
                }
                self.pointer_pos = (x, y);
                self.update_pointer_focus(x, y);
                let Some(uid) = self.client_at(x, y) else {
                    return false;
                };
                if let Some(ptr) = self.pointer_for_surface(uid) {
                    let time = self.time_ms();
                    if dy.abs() > 0.001 {
                        let _ =
                            ptr.axis(time, wl_pointer::Axis::VerticalScroll, (-dy * 15.0) as f64);
                    }
                    if dx.abs() > 0.001 {
                        let _ =
                            ptr.axis(time, wl_pointer::Axis::HorizontalScroll, (dx * 15.0) as f64);
                    }
                    if ptr.version() >= 5 {
                        let _ = ptr.frame();
                    }
                }
            }
            InputEvent::Key {
                keycode,
                pressed,
                mods,
            } => {
                if !self.active || self.focused == 0 {
                    return false;
                }
                let mask = self.mods_mask(mods);
                if mask != self.last_mods_mask {
                    self.last_mods_mask = mask;
                    let uid = self.focused;
                    if let Some(kb) = self.keyboard_for_surface(uid) {
                        let serial = self.next_serial();
                        let _ = kb.modifiers(serial, mask, 0, 0, 0);
                    }
                }
                if keycode > 0 {
                    let uid = self.focused;
                    if let Some(kb) = self.keyboard_for_surface(uid) {
                        let serial = self.next_serial();
                        let state = if pressed {
                            wl_keyboard::KeyState::Pressed
                        } else {
                            wl_keyboard::KeyState::Released
                        };
                        let _ = kb.key(serial, self.time_ms(), keycode, state);
                    }
                }
            }
            InputEvent::FrameDone => {
                let time = self.time_ms();
                for s in self.surfaces.values_mut() {
                    for cb in s.frame_callbacks.drain(..) {
                        let _ = cb.done(time);
                    }
                }
            }
            InputEvent::Stop => return true,
        }
        let _ = dhandle;
        false
    }

    fn update_drag(&mut self, x: f32, y: f32) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        let uid = drag.uid;
        match drag.kind {
            DragKind::Move => {
                let nx = x - drag.offset.0;
                let ny = y - drag.offset.1;
                if let Some(s) = self.surfaces.get_mut(&uid) {
                    s.x = nx;
                    s.y = ny;
                    Self::clamp_window(s, self.viewport_w, self.viewport_h, self.ui_scale);
                }
                self.publish();
            }
            DragKind::Resize => {
                let dx = x - drag.start_pointer.0;
                let dy = y - drag.start_pointer.1;
                let mut new_x = drag.start_x;
                let mut new_y = drag.start_y;
                let mut new_w = drag.start_width;
                let mut new_h = drag.start_height;
                if drag.edges & EDGE_RIGHT != 0 {
                    new_w = (drag.start_width + dx).max(MIN_WINDOW_W);
                }
                if drag.edges & EDGE_LEFT != 0 {
                    let right = drag.start_x + drag.start_width;
                    new_x = (drag.start_x + dx).min(right - MIN_WINDOW_W);
                    new_w = right - new_x;
                }
                if drag.edges & EDGE_BOTTOM != 0 {
                    new_h = (drag.start_height + dy).max(MIN_WINDOW_H);
                }
                if drag.edges & EDGE_TOP != 0 {
                    let bottom = drag.start_y + drag.start_height;
                    new_y = (drag.start_y + dy).min(bottom - MIN_WINDOW_H);
                    new_h = bottom - new_y;
                }
                if new_w != drag.start_width
                    || new_h != drag.start_height
                    || new_x != drag.start_x
                    || new_y != drag.start_y
                {
                    if let Some(s) = self.surfaces.get_mut(&uid) {
                        s.x = new_x;
                        s.y = new_y;
                        s.width = new_w;
                        s.height = new_h;
                        s.resize_target = Some((new_w, new_h));
                    }
                    self.send_configure(uid, new_w.round() as i32, new_h.round() as i32);
                    self.publish();
                }
            }
        }
    }

    fn cleanup_dead_clients(&mut self) {
        let dead: Vec<ClientId> = self
            .dead_clients
            .lock()
            .map(|mut v| v.drain(..).collect())
            .unwrap_or_default();
        let mut removed_any = false;
        if !dead.is_empty() {
            let dead_set: std::collections::HashSet<ClientId> = dead.iter().cloned().collect();
            for cid in &dead {
                self.clients.remove(cid);
            }
            let mut removed_ids = Vec::new();
            for (&uid, s) in &self.surfaces {
                if let Some(cid) = s.resource.client().map(|c| c.id()) {
                    if dead_set.contains(&cid) {
                        removed_ids.push(uid);
                    }
                }
            }
            for uid in removed_ids {
                self.surfaces.remove(&uid);
                self.z_order.retain(|&id| id != uid);
                if self.focused == uid {
                    self.focused = 0;
                }
                if self.pointer_focus == uid {
                    self.pointer_focus = 0;
                }
                if self.drag.as_ref().is_some_and(|d| d.uid == uid) {
                    self.drag = None;
                    self.pointer_grabbed = false;
                }
                if self.button_grab == Some(uid) {
                    self.button_grab = None;
                }
                removed_any = true;
            }
            self.pools
                .retain(|_, pool| !dead_set.contains(&pool.client));
            self.buffers
                .retain(|_, buf| !dead_set.contains(&buf.client));
        }
        // Remove surfaces that are no longer alive (e.g. destroyed protocol object).
        let dead_uids: Vec<u64> = self
            .surfaces
            .iter()
            .filter(|(_, s)| !s.resource.is_alive())
            .map(|(&uid, _)| uid)
            .collect();
        for uid in dead_uids {
            self.surfaces.remove(&uid);
            self.z_order.retain(|&id| id != uid);
            if self.focused == uid {
                self.focused = 0;
            }
            if self.pointer_focus == uid {
                self.pointer_focus = 0;
            }
            removed_any = true;
        }
        if removed_any {
            self.publish();
        }
    }

    fn remove_window_surface(&mut self, uid: u64) {
        if self.focused == uid {
            self.focused = 0;
        }
        if self.pointer_focus == uid {
            self.pointer_focus = 0;
        }
        if self.drag.as_ref().is_some_and(|d| d.uid == uid) {
            self.drag = None;
            self.pointer_grabbed = false;
        }
        if self.button_grab == Some(uid) {
            self.button_grab = None;
        }
        if let Some(s) = self.surfaces.get_mut(&uid) {
            s.mapped = false;
        }
        self.publish();
    }
}

// ---------------------------------------------------------------------------
// Global binds
// ---------------------------------------------------------------------------

impl GlobalDispatch<wl_compositor::WlCompositor, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<wl_compositor::WlCompositor>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

impl GlobalDispatch<wl_subcompositor::WlSubcompositor, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<wl_subcompositor::WlSubcompositor>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

impl GlobalDispatch<wl_data_device_manager::WlDataDeviceManager, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<wl_data_device_manager::WlDataDeviceManager>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

impl GlobalDispatch<wl_shm::WlShm, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<wl_shm::WlShm>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let shm = data_init.init(resource, ());
        let _ = shm.format(wl_shm::Format::Argb8888);
        let _ = shm.format(wl_shm::Format::Xrgb8888);
    }
}

impl GlobalDispatch<wl_seat::WlSeat, ()> for CompositorState {
    fn bind(
        state: &mut Self,
        _dhandle: &DisplayHandle,
        client: &Client,
        resource: New<wl_seat::WlSeat>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let seat = data_init.init(resource, ());
        let caps = wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard;
        let _ = seat.capabilities(caps);
        if seat.version() >= 2 {
            let _ = seat.name("seat0".to_string());
        }
        let entry = state.clients.entry(client.id()).or_default();
        entry.seat = Some(seat);
    }
}

impl GlobalDispatch<wl_output::WlOutput, ()> for CompositorState {
    fn bind(
        state: &mut Self,
        _dhandle: &DisplayHandle,
        client: &Client,
        resource: New<wl_output::WlOutput>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let output = data_init.init(resource, ());
        let _ = output.geometry(
            0,
            0,
            300,
            200,
            wl_output::Subpixel::Unknown,
            "rsko".to_string(),
            "rsko nested output".to_string(),
            wl_output::Transform::Normal,
        );
        let _ = output.mode(
            wl_output::Mode::Current | wl_output::Mode::Preferred,
            1920,
            1080,
            60000,
        );
        let _ = output.scale(1);
        if output.version() >= 4 {
            let _ = output.name("rsko-wm".to_string());
            let _ = output.description("rsko nested Wayland compositor".to_string());
        }
        let _ = output.done();
        state.clients.entry(client.id()).or_default().output = Some(output);
    }
}

impl GlobalDispatch<xdg_wm_base::XdgWmBase, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<xdg_wm_base::XdgWmBase>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

impl GlobalDispatch<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _dhandle: &DisplayHandle,
        _client: &Client,
        resource: New<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let _ = data_init.init(resource, ());
    }
}

// ---------------------------------------------------------------------------
// Core protocol dispatch
// ---------------------------------------------------------------------------

impl Dispatch<wl_compositor::WlCompositor, ()> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &wl_compositor::WlCompositor,
        request: wl_compositor::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                let uid = state.next_surface_id;
                state.next_surface_id += 1;
                let surface = data_init.init(id, SurfaceUid(uid));
                state.surfaces.insert(uid, SurfaceState::new(surface));
            }
            wl_compositor::Request::CreateRegion { id } => {
                let _ = data_init.init(id, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_region::WlRegion, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_region::WlRegion,
        _request: wl_region::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<wl_subcompositor::WlSubcompositor, ()> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &wl_subcompositor::WlSubcompositor,
        request: wl_subcompositor::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_subcompositor::Request::GetSubsurface { id, surface, .. } = request {
            let Some(uid) = surface.data::<SurfaceUid>().map(|d| d.0) else {
                return;
            };
            let _sub = data_init.init(id, SurfaceUid(uid));
            if let Some(s) = state.surfaces.get_mut(&uid) {
                s.role = Role::Subsurface;
            }
        }
    }
}

impl Dispatch<wl_subsurface::WlSubsurface, SurfaceUid> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &wl_subsurface::WlSubsurface,
        request: wl_subsurface::Request,
        data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, wl_subsurface::Request::Destroy) {
            if let Some(s) = state.surfaces.get_mut(&data.0) {
                if s.role == Role::Subsurface {
                    s.role = Role::None;
                }
            }
        }
    }
}

impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_data_device_manager::WlDataDeviceManager,
        request: wl_data_device_manager::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_data_device_manager::Request::CreateDataSource { id } => {
                let _ = data_init.init(id, ());
            }
            wl_data_device_manager::Request::GetDataDevice { id, .. } => {
                let _ = data_init.init(id, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_data_device::WlDataDevice,
        _request: wl_data_device::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_data_source::WlDataSource,
        _request: wl_data_source::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for CompositorState {
    fn request(
        state: &mut Self,
        client: &Client,
        _resource: &wl_shm::WlShm,
        request: wl_shm::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_shm::Request::CreatePool { id, fd, size } => {
                let pool = data_init.init(id, ());
                let size = size.max(0) as usize;
                let file: File = fd.into();
                let mmap = if size > 0 {
                    unsafe { MmapOptions::new().len(size).map(&file) }
                        .ok()
                        .map(Arc::new)
                } else {
                    None
                };
                state.pools.insert(
                    pool.id(),
                    ShmPoolState {
                        client: client.id(),
                        file,
                        mmap,
                    },
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for CompositorState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &wl_shm_pool::WlShmPool,
        request: wl_shm_pool::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_shm_pool::Request::CreateBuffer {
                id,
                offset,
                width,
                height,
                stride,
                format,
            } => {
                let buffer = data_init.init(id, ());
                let Some(pool) = state.pools.get(&resource.id()) else {
                    return;
                };
                let Some(mmap) = pool.mmap.as_ref().cloned() else {
                    return;
                };
                let format = match format {
                    WEnum::Value(f) => f,
                    _ => return,
                };
                let argb = match format {
                    wl_shm::Format::Argb8888 => true,
                    wl_shm::Format::Xrgb8888 => false,
                    _ => return,
                };
                if offset < 0 || width <= 0 || height <= 0 || stride <= 0 {
                    return;
                }
                let (offset, width, height, stride) =
                    (offset as usize, width as u32, height as u32, stride as u32);
                if stride < width.saturating_mul(4) {
                    return;
                }
                let Some(end) = (stride as usize)
                    .checked_mul(height as usize)
                    .and_then(|len| offset.checked_add(len))
                else {
                    return;
                };
                if end > mmap.len() {
                    return;
                }
                state.buffers.insert(
                    buffer.id(),
                    ShmBufferState {
                        client: client.id(),
                        mmap,
                        offset,
                        width,
                        height,
                        stride,
                        argb,
                    },
                );
            }
            wl_shm_pool::Request::Destroy => {
                state.pools.remove(&resource.id());
            }
            wl_shm_pool::Request::Resize { size } => {
                if let Some(pool) = state.pools.get_mut(&resource.id()) {
                    if size > 0 {
                        let size = size as usize;
                        if let Ok(mmap) = unsafe { MmapOptions::new().len(size).map(&pool.file) } {
                            pool.mmap = Some(Arc::new(mmap));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &wl_buffer::WlBuffer,
        request: wl_buffer::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_buffer::Request::Destroy => {
                state.buffers.remove(&resource.id());
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_callback::WlCallback,
        _request: wl_callback::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

fn copy_buffer_pixels(buf: &ShmBufferState) -> Option<Vec<u8>> {
    let width = buf.width as usize;
    let height = buf.height as usize;
    let stride = buf.stride as usize;
    if width == 0 || height == 0 || stride < width * 4 {
        return None;
    }
    let start = buf.offset;
    let end = start.checked_add(stride.checked_mul(height)?)?;
    if end > buf.mmap.len() {
        return None;
    }
    let mut rgba = vec![0u8; width * height * 4];
    let src = &buf.mmap[start..end];
    for y in 0..height {
        let row = &src[y * stride..];
        let dst_row = &mut rgba[y * width * 4..(y + 1) * width * 4];
        for x in 0..width {
            let p = &row[x * 4..x * 4 + 4];
            let b = p[0];
            let g = p[1];
            let r = p[2];
            // wl_shm ARGB8888 is premultiplied. Composite over an opaque
            // dark backing so translucent clients (e.g. foot alpha=0.8) never
            // let the host terminal text bleed through the floating window.
            const BG: [u32; 3] = [28, 32, 40];
            let (r, g, b) = if buf.argb {
                let a = p[3] as u32;
                let inv = 255 - a;
                (
                    ((r as u32) + BG[0] * inv / 255).min(255) as u8,
                    ((g as u32) + BG[1] * inv / 255).min(255) as u8,
                    ((b as u32) + BG[2] * inv / 255).min(255) as u8,
                )
            } else {
                (r, g, b)
            };
            let d = &mut dst_row[x * 4..x * 4 + 4];
            d[0] = r;
            d[1] = g;
            d[2] = b;
            d[3] = 255;
        }
    }
    Some(rgba)
}

impl Dispatch<wl_surface::WlSurface, SurfaceUid> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &wl_surface::WlSurface,
        request: wl_surface::Request,
        data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let uid = data.0;
        match request {
            wl_surface::Request::Attach { buffer, .. } => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.pending_attach = Some(buffer);
                }
            }
            wl_surface::Request::Damage { .. } | wl_surface::Request::DamageBuffer { .. } => {}
            wl_surface::Request::Frame { callback } => {
                let cb = data_init.init(callback, ());
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.pending_frame_callbacks.push(cb);
                }
            }
            wl_surface::Request::SetOpaqueRegion { .. }
            | wl_surface::Request::SetInputRegion { .. } => {}
            wl_surface::Request::Commit => {
                let mut buffer_changed = false;
                let pending_attach = state
                    .surfaces
                    .get_mut(&uid)
                    .and_then(|s| s.pending_attach.take());
                if let Some(attach) = pending_attach {
                    match attach {
                        Some(buffer) => {
                            let pixels =
                                state.buffers.get(&buffer.id()).and_then(copy_buffer_pixels);
                            let _ = buffer.release();
                            if let Some(pixels) = pixels {
                                if let Some(s) = state.surfaces.get_mut(&uid) {
                                    let buf = state.buffers.get(&buffer.id());
                                    let (pw, ph) =
                                        buf.map(|b| (b.width, b.height)).unwrap_or((1, 1));
                                    s.next_buffer_version += 1;
                                    s.current_buffer = Some(BufferPixels {
                                        width: pw,
                                        height: ph,
                                        pixels: Arc::new(pixels),
                                        version: s.next_buffer_version,
                                    });
                                    buffer_changed = true;
                                }
                            }
                        }
                        None => {
                            if let Some(s) = state.surfaces.get_mut(&uid) {
                                s.current_buffer = None;
                                s.mapped = false;
                                buffer_changed = true;
                            }
                        }
                    }
                }
                {
                    let Some(s) = state.surfaces.get_mut(&uid) else {
                        return;
                    };
                    let cbs = std::mem::take(&mut s.pending_frame_callbacks);
                    s.frame_callbacks.extend(cbs);
                }
                let role = state
                    .surfaces
                    .get(&uid)
                    .map(|s| s.role)
                    .unwrap_or(Role::None);
                if role == Role::Toplevel {
                    let need_initial = state
                        .surfaces
                        .get(&uid)
                        .is_some_and(|s| !s.configure_sent && s.xdg_toplevel.is_some());
                    if need_initial {
                        state.send_initial_configure(uid);
                    }
                    if buffer_changed {
                        let (was_mapped, logical_w, logical_h, scale) =
                            match state.surfaces.get(&uid) {
                                Some(s) => {
                                    let scale = s.buffer_scale.max(1) as f32;
                                    let (pw, ph) = s
                                        .current_buffer
                                        .as_ref()
                                        .map(|b| (b.width as f32, b.height as f32))
                                        .unwrap_or((320.0, 200.0));
                                    (
                                        s.mapped,
                                        (pw / scale).max(MIN_WINDOW_W),
                                        (ph / scale).max(MIN_WINDOW_H),
                                        scale,
                                    )
                                }
                                None => return,
                            };
                        let _ = scale;
                        let has_buffer = state
                            .surfaces
                            .get(&uid)
                            .is_some_and(|s| s.current_buffer.is_some());
                        if has_buffer {
                            if !was_mapped {
                                state.place_new_window(uid, logical_w, logical_h);
                                if let Some(s) = state.surfaces.get_mut(&uid) {
                                    s.mapped = true;
                                }
                                let existed =
                                    state.z_order.iter().position(|&id| id == uid).is_some();
                                if !existed {
                                    state.z_order.push(uid);
                                }
                                if let Some(out) = state.output_for_surface(uid) {
                                    if let Some(s) = state.surfaces.get(&uid) {
                                        let _ = s.resource.enter(&out);
                                    }
                                }
                                state.focus_surface(uid, true);
                            } else {
                                let target = state.surfaces.get(&uid).and_then(|s| s.resize_target);
                                let (w, h) = if let Some(target) = target {
                                    let close = (logical_w - target.0).abs() <= 2.0
                                        && (logical_h - target.1).abs() <= 2.0;
                                    if close {
                                        if let Some(s) = state.surfaces.get_mut(&uid) {
                                            s.resize_target = None;
                                        }
                                        (target.0, target.1)
                                    } else {
                                        target
                                    }
                                } else {
                                    (logical_w, logical_h)
                                };
                                let ui_scale = state.ui_scale;
                                if let Some(s) = state.surfaces.get_mut(&uid) {
                                    s.width = w;
                                    s.height = h;
                                    Self::clamp_window(
                                        s,
                                        state.viewport_w,
                                        state.viewport_h,
                                        ui_scale,
                                    );
                                }
                            }
                            state.publish();
                        } else {
                            state.remove_window_surface(uid);
                        }
                    }
                } else if role == Role::Cursor || role == Role::Subsurface {
                    if buffer_changed {
                        if let Some(s) = state.surfaces.get_mut(&uid) {
                            s.current_buffer = None;
                        }
                    }
                }
            }
            wl_surface::Request::SetBufferTransform { .. } | wl_surface::Request::Offset { .. } => {
            }
            wl_surface::Request::SetBufferScale { scale } => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.buffer_scale = scale.max(1);
                }
            }
            wl_surface::Request::GetRelease { callback } => {
                let cb = data_init.init(callback, ());
                let _ = cb.done(0);
            }
            wl_surface::Request::Destroy => {
                state.remove_window_surface(uid);
                state.surfaces.remove(&uid);
                state.z_order.retain(|&id| id != uid);
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Seat / pointer / keyboard / touch / output
// ---------------------------------------------------------------------------

fn send_keyboard_keymap(state: &CompositorState, kb: &wl_keyboard::WlKeyboard) {
    if let Some(xkb) = &state.xkb {
        let _ = kb.keymap(
            wl_keyboard::KeymapFormat::XkbV1,
            xkb.keymap_fd.as_fd(),
            xkb.keymap_size,
        );
    }
    if kb.version() >= 4 {
        let _ = kb.repeat_info(25, 400);
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for CompositorState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &wl_seat::WlSeat,
        request: wl_seat::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_seat::Request::GetPointer { id } => {
                let ptr = data_init.init(id, ());
                state.clients.entry(client.id()).or_default().pointer = Some(ptr);
            }
            wl_seat::Request::GetKeyboard { id } => {
                let kb = data_init.init(id, ());
                send_keyboard_keymap(state, &kb);
                state.clients.entry(client.id()).or_default().keyboard = Some(kb);
            }
            wl_seat::Request::GetTouch { id } => {
                let _ = data_init.init(id, ());
            }
            wl_seat::Request::Release => {
                if let Some(entry) = state.clients.get_mut(&client.id()) {
                    if entry.seat.as_ref().is_some_and(|s| s.id() == resource.id()) {
                        entry.seat = None;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for CompositorState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &wl_pointer::WlPointer,
        request: wl_pointer::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_pointer::Request::SetCursor { surface, .. } => {
                if let Some(surf) = surface {
                    // Mark as cursor surface; do not composite it as a window.
                    if let Some(old_uid) = state
                        .surfaces
                        .iter()
                        .find(|(_, s)| s.resource.id() == surf.id())
                        .map(|(&uid, _)| uid)
                    {
                        if let Some(s) = state.surfaces.get_mut(&old_uid) {
                            s.role = Role::Cursor;
                        }
                    }
                }
            }
            wl_pointer::Request::Release => {
                if let Some(entry) = state.clients.get_mut(&client.id()) {
                    if entry
                        .pointer
                        .as_ref()
                        .is_some_and(|p| p.id() == resource.id())
                    {
                        entry.pointer = None;
                    }
                }
            }
            _ => {
                let _ = data_init;
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for CompositorState {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &wl_keyboard::WlKeyboard,
        request: wl_keyboard::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_keyboard::Request::Release => {
                if let Some(entry) = state.clients.get_mut(&client.id()) {
                    if entry
                        .keyboard
                        .as_ref()
                        .is_some_and(|k| k.id() == resource.id())
                    {
                        entry.keyboard = None;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_touch::WlTouch,
        _request: wl_touch::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &wl_output::WlOutput,
        _request: wl_output::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

// ---------------------------------------------------------------------------
// XDG shell & decorations
// ---------------------------------------------------------------------------

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &xdg_wm_base::XdgWmBase,
        request: xdg_wm_base::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_wm_base::Request::CreatePositioner { id } => {
                let _ = data_init.init(id, ());
            }
            xdg_wm_base::Request::GetXdgSurface { id, surface } => {
                let Some(uid) = surface.data::<SurfaceUid>().map(|d| d.0) else {
                    return;
                };
                let xs = data_init.init(id, SurfaceUid(uid));
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.xdg_surface = Some(xs);
                }
            }
            xdg_wm_base::Request::Pong { .. } | xdg_wm_base::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<xdg_positioner::XdgPositioner, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &xdg_positioner::XdgPositioner,
        _request: xdg_positioner::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<xdg_surface::XdgSurface, SurfaceUid> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &xdg_surface::XdgSurface,
        request: xdg_surface::Request,
        data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let uid = data.0;
        match request {
            xdg_surface::Request::GetToplevel { id } => {
                let tl = data_init.init(id, SurfaceUid(uid));
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.xdg_toplevel = Some(tl);
                    s.role = Role::Toplevel;
                }
            }
            xdg_surface::Request::GetPopup {
                id,
                parent: _,
                positioner: _,
            } => {
                let popup = data_init.init(id, SurfaceUid(uid));
                let _ = popup;
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.role = Role::Popup;
                }
            }
            xdg_surface::Request::SetWindowGeometry { .. }
            | xdg_surface::Request::AckConfigure { .. } => {}
            xdg_surface::Request::Destroy => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.xdg_surface = None;
                }
                state.remove_window_surface(uid);
            }
            _ => {}
        }
    }
}

fn resize_edges(edge: xdg_toplevel::ResizeEdge) -> u32 {
    use xdg_toplevel::ResizeEdge::*;
    match edge {
        Top => EDGE_TOP,
        Bottom => EDGE_BOTTOM,
        Left => EDGE_LEFT,
        Right => EDGE_RIGHT,
        TopLeft => EDGE_TOP | EDGE_LEFT,
        TopRight => EDGE_TOP | EDGE_RIGHT,
        BottomLeft => EDGE_BOTTOM | EDGE_LEFT,
        BottomRight => EDGE_BOTTOM | EDGE_RIGHT,
        _ => 0,
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, SurfaceUid> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &xdg_toplevel::XdgToplevel,
        request: xdg_toplevel::Request,
        data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let uid = data.0;
        match request {
            xdg_toplevel::Request::SetTitle { title } => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.title = title;
                }
                state.publish();
            }
            xdg_toplevel::Request::SetAppId { app_id } => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.app_id = app_id;
                }
                state.publish();
            }
            xdg_toplevel::Request::Move { .. } => {
                if let Some(s) = state.surfaces.get(&uid) {
                    let (x, y) = (s.x, s.y);
                    let (px, py) = state.pointer_pos;
                    state.drag = Some(DragState {
                        kind: DragKind::Move,
                        uid,
                        start_pointer: (px, py),
                        start_x: x,
                        start_y: y,
                        start_width: s.width,
                        start_height: s.height,
                        offset: (px - x, py - y),
                        edges: 0,
                    });
                    state.pointer_grabbed = true;
                    state.focus_surface(uid, true);
                    state.publish();
                }
            }
            xdg_toplevel::Request::Resize { edges, .. } => {
                let bits = match edges {
                    WEnum::Value(edge) => resize_edges(edge),
                    _ => 0,
                };
                if bits != 0 {
                    if let Some(s) = state.surfaces.get(&uid) {
                        let (px, py) = state.pointer_pos;
                        state.drag = Some(DragState {
                            kind: DragKind::Resize,
                            uid,
                            start_pointer: (px, py),
                            start_x: s.x,
                            start_y: s.y,
                            start_width: s.width,
                            start_height: s.height,
                            offset: (0.0, 0.0),
                            edges: bits,
                        });
                        state.pointer_grabbed = true;
                        state.focus_surface(uid, true);
                        state.publish();
                    }
                }
            }
            xdg_toplevel::Request::SetMaxSize { .. } | xdg_toplevel::Request::SetMinSize { .. } => {
            }
            xdg_toplevel::Request::SetMaximized
            | xdg_toplevel::Request::UnsetMaximized
            | xdg_toplevel::Request::SetFullscreen { .. }
            | xdg_toplevel::Request::UnsetFullscreen
            | xdg_toplevel::Request::SetMinimized
            | xdg_toplevel::Request::SetParent { .. }
            | xdg_toplevel::Request::ShowWindowMenu { .. } => {}
            xdg_toplevel::Request::Destroy => {
                if let Some(s) = state.surfaces.get_mut(&uid) {
                    s.xdg_toplevel = None;
                    s.role = Role::None;
                }
                state.remove_window_surface(uid);
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, SurfaceUid> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &xdg_popup::XdgPopup,
        request: xdg_popup::Request,
        data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_popup::Request::Destroy => {
                if let Some(s) = state.surfaces.get_mut(&data.0) {
                    s.role = Role::None;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, ()> for CompositorState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        request: zxdg_decoration_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zxdg_decoration_manager_v1::Request::GetToplevelDecoration { id, toplevel } => {
                let Some(uid) = toplevel.data::<SurfaceUid>().map(|d| d.0) else {
                    return;
                };
                let deco = data_init.init(id, SurfaceUid(uid));
                let _ = deco.configure(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            }
            _ => {}
        }
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, SurfaceUid>
    for CompositorState
{
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        request: zxdg_toplevel_decoration_v1::Request,
        _data: &SurfaceUid,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zxdg_toplevel_decoration_v1::Request::SetMode { .. }
            | zxdg_toplevel_decoration_v1::Request::UnsetMode => {
                let _ = resource.configure(zxdg_toplevel_decoration_v1::Mode::ServerSide);
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Worker thread / socket setup
// ---------------------------------------------------------------------------

pub fn spawn(
    socket_name: &str,
    host: Host,
    shared: Arc<Mutex<SharedState>>,
    viewport: (f32, f32),
) -> Result<CompositorRuntime, String> {
    let listener = ListeningSocket::bind(socket_name)
        .map_err(|e| format!("failed to bind nested Wayland socket {socket_name}: {e}"))?;
    let eventfd = Arc::new(EventFd::new().map_err(|e| format!("eventfd failed: {e}"))?);
    let (tx, rx) = mpsc::channel();
    let handle = CompositorHandle {
        tx,
        eventfd: eventfd.clone(),
    };
    let join = thread::Builder::new()
        .name("rsko-wayland-wm".into())
        .spawn(move || {
            worker_loop(listener, eventfd, rx, host, shared, viewport);
        })
        .map_err(|e| format!("failed to spawn Wayland worker thread: {e}"))?;
    Ok(CompositorRuntime {
        handle,
        join: Some(join),
    })
}

fn worker_loop(
    listener: ListeningSocket,
    eventfd: Arc<EventFd>,
    rx: Receiver<InputEvent>,
    host: Host,
    shared: Arc<Mutex<SharedState>>,
    viewport: (f32, f32),
) {
    let dead_clients = Arc::new(Mutex::new(Vec::new()));
    let mut display = match Display::<CompositorState>::new() {
        Ok(display) => display,
        Err(e) => {
            eprintln!("rsko-wayland-wm: failed to create Wayland display: {e}");
            return;
        }
    };
    let mut dhandle = display.handle();
    let _ = dhandle.create_global::<CompositorState, wl_compositor::WlCompositor, _>(4, ());
    let _ = dhandle.create_global::<CompositorState, wl_subcompositor::WlSubcompositor, _>(1, ());
    let _ = dhandle.create_global::<CompositorState, wl_shm::WlShm, _>(1, ());
    let _ = dhandle
        .create_global::<CompositorState, wl_data_device_manager::WlDataDeviceManager, _>(3, ());
    let _ = dhandle.create_global::<CompositorState, wl_seat::WlSeat, _>(5, ());
    let _ = dhandle.create_global::<CompositorState, wl_output::WlOutput, _>(4, ());
    let _ = dhandle.create_global::<CompositorState, xdg_wm_base::XdgWmBase, _>(2, ());
    let _ = dhandle
        .create_global::<CompositorState, zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, _>(
            1,
            (),
        );

    let mut state = CompositorState::new(host, shared, dead_clients.clone(), viewport);
    let display_fd = display.backend().poll_fd().as_raw_fd();
    let listener_fd = listener.as_raw_fd();
    let event_fd = eventfd.raw_fd();
    let mut stop = false;

    while !stop {
        loop {
            match rx.try_recv() {
                Ok(event) => {
                    if state.handle_event(event, &dhandle) {
                        stop = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    stop = true;
                    break;
                }
            }
        }
        if stop {
            break;
        }
        eventfd.drain();
        let mut fds = [
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: display_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: event_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 100) };
        if ready > 0 {
            if fds[0].revents & libc::POLLIN != 0 {
                loop {
                    match listener.accept() {
                        Ok(Some(stream)) => {
                            let _ = stream.set_nonblocking(true);
                            let marker = Arc::new(DeadClients(dead_clients.clone()));
                            if dhandle.insert_client(stream, marker).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                }
            }
            if fds[2].revents & libc::POLLIN != 0 {
                eventfd.drain();
                loop {
                    match rx.try_recv() {
                        Ok(event) => {
                            if state.handle_event(event, &dhandle) {
                                stop = true;
                                break;
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            stop = true;
                            break;
                        }
                    }
                }
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0 {
                let _ = display.dispatch_clients(&mut state);
            }
        }
        let _ = display.flush_clients();
        state.cleanup_dead_clients();
    }

    // Drop all mapped windows so rsko removes their textures.
    if let Ok(mut shared) = state.shared.lock() {
        shared.windows.clear();
        shared.focused_id = 0;
        shared.pointer_grabbed = false;
        shared.version = shared.version.wrapping_add(1);
    }
    state.host.wake();
}
