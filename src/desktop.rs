//! Linux/Wayland desktop entry and icon integration.
//!
//! Wayland compositors do not let a client set its own taskbar/window icon
//! through core xdg-shell (winit's `with_window_icon` is a no-op there).
//! Panels resolve the icon from the XDG desktop entry matching the window's
//! `app_id` (`rsko`) and the icon theme. Ensure a managed desktop entry and
//! hicolor icons exist in the user's data directory so the bundled Logo is
//! shown instead of the panel's default letter fallback.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
const ICON_SVG: &[u8] = include_bytes!("../assets/icon.svg");
const MANAGED_MARKER: &str = "X-Rsko-Managed=true";

fn xdg_data_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".local").join("share"))
}

fn desktop_entry_text(exec: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name=rsko\n\
GenericName=Terminal\n\
GenericName[zh_CN]=终端\n\
Comment=A modern, GPU-accelerated terminal emulator for Wayland and Windows\n\
Comment[zh_CN]=现代 GPU 加速终端模拟器（Wayland / Windows）\n\
Exec={}\n\
Icon=rsko\n\
Terminal=false\n\
Categories=System;TerminalEmulator;\n\
Keywords=shell;Console;Command;PTY;\n\
StartupNotify=true\n\
StartupWMClass=rsko\n\
{}\n",
        quote_exec(exec),
        MANAGED_MARKER
    )
}

fn quote_exec(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '\\' | '`' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn write_if_changed(path: &Path, contents: &[u8]) -> io::Result<bool> {
    if let Ok(existing) = fs::read(path) {
        if existing == contents {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, contents)?;
    Ok(true)
}

/// Ensure the user-level desktop entry and hicolor icons exist.
/// Returns the files that were created or updated.
pub(crate) fn ensure_desktop_integration_in(data_home: &Path, exe: &Path) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    let desktop_path = data_home.join("applications").join("rsko.desktop");
    // Never overwrite a desktop entry installed by a distro or the user
    // unless it is one of ours (identified by the management marker).
    let manage_desktop = match fs::read_to_string(&desktop_path) {
        Ok(existing) => existing.contains(MANAGED_MARKER),
        Err(_) => true,
    };
    if manage_desktop {
        let text = desktop_entry_text(exe);
        if write_if_changed(&desktop_path, text.as_bytes())
            .with_context(|| format!("write {}", desktop_path.display()))?
        {
            written.push(desktop_path);
        }
    }

    let svg_path = data_home
        .join("icons")
        .join("hicolor")
        .join("scalable")
        .join("apps")
        .join("rsko.svg");
    if write_if_changed(&svg_path, ICON_SVG)
        .with_context(|| format!("write {}", svg_path.display()))?
    {
        written.push(svg_path);
    }
    let png_path = data_home
        .join("icons")
        .join("hicolor")
        .join("256x256")
        .join("apps")
        .join("rsko.png");
    if write_if_changed(&png_path, ICON_PNG)
        .with_context(|| format!("write {}", png_path.display()))?
    {
        written.push(png_path);
    }
    Ok(written)
}

pub fn ensure_desktop_integration() -> Result<Vec<PathBuf>> {
    if std::env::var_os("RSKO_NO_DESKTOP_INTEGRATION").is_some() {
        return Ok(Vec::new());
    }
    let data_home = xdg_data_home().context("XDG_DATA_HOME and HOME are unset")?;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rsko"));
    ensure_desktop_integration_in(&data_home, &exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_managed_desktop_and_icons_idempotently() {
        let dir = std::env::temp_dir().join(format!(
            "rsko-desktop-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let exe = Path::new("/opt/my rsko/bin/rsko");
        let first = ensure_desktop_integration_in(&dir, exe).unwrap();
        assert_eq!(first.len(), 3);
        let desktop = fs::read_to_string(dir.join("applications/rsko.desktop")).unwrap();
        assert!(desktop.contains("Exec=\"/opt/my rsko/bin/rsko\""));
        assert!(desktop.contains("Icon=rsko"));
        assert!(desktop.contains("Comment[zh_CN]="));
        assert!(desktop.contains(MANAGED_MARKER));
        assert_eq!(
            fs::read(dir.join("icons/hicolor/scalable/apps/rsko.svg")).unwrap(),
            ICON_SVG
        );
        assert_eq!(
            fs::read(dir.join("icons/hicolor/256x256/apps/rsko.png")).unwrap(),
            ICON_PNG
        );
        // Idempotent: nothing rewritten on the second pass.
        let second = ensure_desktop_integration_in(&dir, exe).unwrap();
        assert!(second.is_empty());
        // User/distro managed entries are left untouched.
        fs::write(
            dir.join("applications/rsko.desktop"),
            "[Desktop Entry]\nName=custom\nIcon=custom\n",
        )
        .unwrap();
        ensure_desktop_integration_in(&dir, exe).unwrap();
        let custom = fs::read_to_string(dir.join("applications/rsko.desktop")).unwrap();
        assert!(custom.contains("Name=custom"));
        let _ = fs::remove_dir_all(&dir);
    }
}
