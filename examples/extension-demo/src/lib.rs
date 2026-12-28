//! Example rsko extension demonstrating the Rust SDK and host API.
//!
//! SPDX-License-Identifier: MPL-2.0

use rsko_ext::*;

#[derive(Default)]
struct DemoExtension {
    toggled: bool,
}

impl Extension for DemoExtension {
    fn on_startup(&mut self, host: &Host) {
        host.log_info("demo extension loaded");
    }

    fn on_config_loaded(&mut self, host: &Host) {
        host.log_info("demo extension saw config reload");
    }

    fn on_key(&mut self, host: &Host, event: &KeyEvent<'_>) -> bool {
        if event.kind == KeyKind::Release {
            return false;
        }
        // Ctrl+Alt+F2 toggles a title/border color example.
        if event.mods == (MOD_CTRL | MOD_ALT) && event.key.eq_ignore_ascii_case("F2") {
            self.toggled = !self.toggled;
            if self.toggled {
                let _ = host.config_set("window.title", "rsko + extension");
            } else {
                let _ = host.config_set("window.title", "rsko");
            }
            host.request_redraw();
            return true;
        }
        false
    }

    fn on_pty_output(&mut self, _host: &Host, _tab_id: u64, data: &mut [u8]) -> Option<usize> {
        // Return `None` to drop a chunk or edit `data[..n]` and return Some(n).
        Some(data.len())
    }

    fn on_render(&mut self, host: &Host, info: &RenderInfo) {
        if info.overview_open {
            return;
        }
        let label = "EXT";
        host.draw_rect(info.width as f32 - 58.0, 6.0, 48.0, 22.0, 8.0, 0x61afefcc);
        host.draw_text(
            info.width as f32 - 51.0,
            9.0,
            label,
            0xffffffff,
            true,
            false,
        );
    }

    fn on_title_changed(&mut self, host: &Host, tab_id: u64, title: &str) {
        host.log_info(&format!("tab {tab_id} title changed: {title}"));
    }
}

export_extension!(DemoExtension, "rsko-demo");
