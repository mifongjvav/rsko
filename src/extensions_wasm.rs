//! Native extension host stub for the browser (wasm32) build.
//! Dynamic library loading is unavailable in WebAssembly; all hooks are no-ops.
//!
//! SPDX-License-Identifier: MPL-2.0

use web_time::Instant;

use winit::event_loop::EventLoopProxy;

use crate::app::App;
use crate::pty::UserEvent;
use crate::renderer::Frame;

#[derive(Debug, Clone, Default)]
pub struct ExtensionInstallReport {
    pub installed_enabled: Vec<String>,
    pub failed: usize,
}

#[derive(Debug, Clone)]
pub struct ExtensionKeyEvent {
    pub mods: u32,
    pub kind: i32,
    pub keypad: bool,
    pub key: String,
    pub text: Option<String>,
    pub keycode: u32,
}

#[derive(Debug, Default)]
pub struct ExtensionManager;

impl ExtensionManager {
    pub fn new(_proxy: EventLoopProxy<UserEvent>) -> Self {
        Self
    }

    pub fn shell_env_pairs(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

impl App {
    pub(crate) fn shell_env_pairs(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    pub(crate) fn init_extensions_early(&mut self) {}
    pub(crate) fn finish_extensions_startup(&mut self) {}
    pub(crate) fn shutdown_extensions(&mut self) {}

    pub(crate) fn extension_on_key(&mut self, _event: &ExtensionKeyEvent) -> bool {
        false
    }

    pub(crate) fn extension_on_mouse_move(&mut self, _x: f32, _y: f32, _mods: u32) -> bool {
        false
    }

    pub(crate) fn extension_on_mouse_button(
        &mut self,
        _x: f32,
        _y: f32,
        _button: i32,
        _pressed: bool,
        _mods: u32,
    ) -> bool {
        false
    }

    pub(crate) fn extension_on_mouse_wheel(
        &mut self,
        _x: f32,
        _y: f32,
        _dx: f32,
        _dy: f32,
        _mods: u32,
    ) -> bool {
        false
    }

    pub(crate) fn extension_filter_pty_output(
        &mut self,
        _tab_id: u64,
        _bytes: &mut Vec<u8>,
    ) -> bool {
        true
    }

    pub(crate) fn extension_on_frame(&mut self, _now: Instant) {}
    pub(crate) fn extension_on_render(&mut self, _frame: &mut Frame) {}
    pub(crate) fn notify_extensions_config_loaded(&mut self) {}
    pub(crate) fn notify_extensions_tab_created(&mut self, _tab_id: u64) {}
    pub(crate) fn notify_extensions_tab_closed(&mut self, _tab_id: u64) {}
    pub(crate) fn notify_extensions_tab_activated(&mut self, _tab_id: u64) {}
    pub(crate) fn notify_extensions_title_changed(&mut self, _tab_id: u64, _title: &str) {}
    pub(crate) fn notify_extensions_cwd_changed(&mut self, _tab_id: u64, _cwd: &str) {}
}
