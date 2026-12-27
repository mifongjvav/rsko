//! Embed the application icon as a Windows PE resource.
//!
//! Runtime window/taskbar icons are set from `assets/icon.png` via winit; this
//! resource additionally gives `rsko.exe` its Explorer/shortcut icon.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/rsko.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=WINDRES");
    println!("cargo:rerun-if-env-changed=RC");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let target = env::var("TARGET").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let rc_path = manifest_dir.join("assets").join("rsko.rc");
    let include_dir = manifest_dir.join("assets");

    if target_env == "msvc" {
        let rc = env::var("RC").unwrap_or_else(|_| "rc.exe".to_string());
        let out = out_dir.join("rsko_icon.res");
        let status = Command::new(&rc)
            .arg("/nologo")
            .arg("/fo")
            .arg(&out)
            .arg(format!("/I{}", include_dir.display()))
            .arg(&rc_path)
            .status();
        match status {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg={}", out.display());
            }
            _ => {
                println!("cargo:warning=resource compiler `{rc}` unavailable; skipping exe icon");
            }
        }
        return;
    }

    let mingw = match target.as_str() {
        "x86_64-pc-windows-gnu" => Some("x86_64-w64-mingw32-windres"),
        "i686-pc-windows-gnu" => Some("i686-w64-mingw32-windres"),
        "aarch64-pc-windows-gnu" => Some("aarch64-w64-mingw32-windres"),
        _ => None,
    };
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(rc) = env::var("WINDRES") {
        if !rc.trim().is_empty() {
            candidates.push(rc);
        }
    }
    if let Some(mingw) = mingw {
        candidates.push(mingw.to_string());
    }
    candidates.push("llvm-windres".to_string());
    candidates.push("windres".to_string());

    let out = out_dir.join("rsko_icon.o");
    for candidate in candidates {
        let status = Command::new(&candidate)
            .arg("-I")
            .arg(&include_dir)
            .arg("-i")
            .arg(&rc_path)
            .arg("-o")
            .arg(&out)
            .status();
        if let Ok(s) = status {
            if s.success() {
                println!("cargo:rustc-link-arg={}", out.display());
                return;
            }
        }
    }
    println!("cargo:warning=no working windres found; skipping exe icon");
}
