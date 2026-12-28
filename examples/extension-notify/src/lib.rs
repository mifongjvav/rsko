//! Test extension: sends a desktop notification through the XDG Desktop
//! Notifications protocol (org.freedesktop.Notifications on the session bus)
//! every time rsko starts (i.e. when an rsko window loads the extension).
//!
//! SPDX-License-Identifier: MPL-2.0

use std::process::Command;

use rsko_ext::*;

#[derive(Default)]
struct NotifyExtension;

impl Extension for NotifyExtension {
    fn on_startup(&mut self, host: &Host) {
        match send_test_notification() {
            Ok(()) => host.log_info("sent XDG test notification"),
            Err(e) => host.log_warn(&format!("failed to send XDG notification: {e}")),
        }
    }
}

fn send_test_notification() -> Result<(), String> {
    // notify-send (libnotify) calls org.freedesktop.Notifications.Notify on
    // the session D-Bus, i.e. the XDG Desktop Notifications specification.
    let output = Command::new("notify-send")
        .arg("--app-name=rsko")
        .arg("--icon=dialog-information")
        .arg("--urgency=normal")
        .arg("--expire-time=5000")
        .arg("rsko 扩展测试通知")
        .arg("这是一条由 rsko 测试扩展在启动时通过 XDG 通知协议发送的通知。")
        .output()
        .map_err(|e| format!("failed to run notify-send (install libnotify): {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    Err(format!(
        "notify-send exited with {}{}",
        output.status,
        if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        }
    ))
}

export_extension!(NotifyExtension, "rsko-notify-test");
