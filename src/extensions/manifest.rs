//! `extensions.toml` manifest parsing and extension fetching/installing.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MARKER_FILE: &str = ".rsko-installed";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExtensionsFile {
    pub extensions: Vec<ExtensionEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExtensionEntry {
    pub name: String,
    pub description: Option<String>,
    pub git: Option<String>,
    pub get: Option<GetSpec>,
    pub sha256: Option<String>,
    pub author: Option<String>,
    pub email: Option<String>,
    /// Extensions are installed automatically at startup but only loaded when
    /// explicitly enabled here.
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GetSpec {
    /// `true` means clone `git` (the URL on the extension entry) and build it.
    pub git: Option<bool>,
    /// Base64-encoded dynamic library bytes.
    pub binary: Option<String>,
    /// Run a custom command that must end with `!["path"]!`.
    pub command: Option<CommandSpec>,
    /// Load a dynamic library directly from a local file or directory path.
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CommandSpec {
    Shell(String),
    Args(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchKind {
    Git,
    Binary,
    Command,
    Path,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InstalledExtension {
    pub name: String,
    pub dir: PathBuf,
    pub library: PathBuf,
    pub fingerprint: String,
}

/// Fetch mode of an entry, validating that exactly one `get` method is active.
pub fn fetch_kind(entry: &ExtensionEntry) -> Result<FetchKind> {
    let get = entry
        .get
        .as_ref()
        .ok_or_else(|| anyhow!("missing `get` table"))?;
    let git = get.git.unwrap_or(false);
    let binary = get.binary.as_ref().is_some_and(|s| !s.trim().is_empty());
    let command = get.command.as_ref().is_some_and(|c| match c {
        CommandSpec::Shell(s) => !s.trim().is_empty(),
        CommandSpec::Args(args) => !args.is_empty() && !args[0].trim().is_empty(),
    });
    let path = get.path.as_deref().is_some_and(|p| !p.trim().is_empty());
    let count = git as u8 + binary as u8 + command as u8 + path as u8;
    if count != 1 {
        bail!("`get` must specify exactly one of git = true, binary, command or path");
    }
    if git {
        if entry.git.as_deref().map_or(true, |u| u.trim().is_empty()) {
            bail!("`get.git = true` requires a non-empty top-level `git` URL");
        }
        return Ok(FetchKind::Git);
    }
    if binary {
        return Ok(FetchKind::Binary);
    }
    if path {
        return Ok(FetchKind::Path);
    }
    Ok(FetchKind::Command)
}

/// Parse `extensions.toml`. Supports standard TOML:
///   - `extensions = [ { ... }, ... ]`
///   - `[[extensions]]` tables
/// and a literal top-level array (`[ { ... } ]`), which is accepted by
/// wrapping it in `extensions = ...` before parsing.
pub fn parse_extensions(text: &str) -> Result<Vec<ExtensionEntry>> {
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    match toml::from_str::<ExtensionsFile>(text) {
        Ok(doc) => Ok(doc.extensions),
        Err(first) => {
            // Locate the first non-comment line so a leading `# ...` header
            // before a top-level array still works after wrapping.
            let mut offset = 0usize;
            let mut first_code = "";
            for line in text.split_inclusive('\n') {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    first_code = trimmed;
                    break;
                }
                offset += line.len();
            }
            if first_code.starts_with('[') && !first_code.starts_with("[[") {
                let wrapped = format!("extensions = {}", &text[offset..]);
                return match toml::from_str::<ExtensionsFile>(&wrapped) {
                    Ok(doc) => Ok(doc.extensions),
                    Err(e) => Err(e).context("failed to parse extensions.toml"),
                };
            }
            Err(first).context("failed to parse extensions.toml")
        }
    }
}

pub fn parse_extensions_file(path: &Path) -> Result<Vec<ExtensionEntry>> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    parse_extensions(&text)
}

/// User data directory: `$XDG_DATA_HOME/rsko` (or `~/.local/share/rsko`) on
/// Unix; `%APPDATA%\rsko` on Windows.
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("rsko");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile)
                .join(".local")
                .join("share")
                .join("rsko");
        }
        return PathBuf::from("rsko-data");
    }
    #[cfg(not(windows))]
    {
        if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(dir).join("rsko")
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("rsko")
        } else {
            PathBuf::from("rsko-data")
        }
    }
}

pub fn extensions_root() -> PathBuf {
    data_dir().join("extensions")
}

/// Sanitize an extension name into a safe single directory component.
pub fn sanitize_name(name: &str) -> Option<String> {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Platform dynamic-library filename for a base64 `get.binary` extension.
pub fn library_filename(slug: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("{slug}.dll")
    }
    #[cfg(target_os = "macos")]
    {
        format!("lib{slug}.dylib")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        format!("lib{slug}.so")
    }
}

pub fn is_dynamic_library(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::DLL_EXTENSION))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Fingerprint of everything affecting the installed artifact. Used to decide
/// whether an existing installation in the cache directory can be reused.
pub fn entry_fingerprint(entry: &ExtensionEntry) -> String {
    let mut h = Sha256::new();
    let mut field = |tag: &str, value: &[u8]| {
        h.update((tag.len() as u64).to_le_bytes());
        h.update(tag.as_bytes());
        h.update((value.len() as u64).to_le_bytes());
        h.update(value);
    };
    field("format", b"rsko-ext-install-v1");
    if let Some(get) = &entry.get {
        if get.git == Some(true) {
            field("get", b"git");
            if let Some(url) = &entry.git {
                field("git", url.trim().as_bytes());
            }
        } else if let Some(binary) = &get.binary {
            field("get", b"binary");
            field("binary", binary.trim().as_bytes());
            if let Some(sha) = &entry.sha256 {
                field("sha256", sha.trim().as_bytes());
            }
        } else if let Some(command) = &get.command {
            field("get", b"command");
            match command {
                CommandSpec::Shell(s) => {
                    field("command-kind", b"shell");
                    field("command", s.as_bytes());
                }
                CommandSpec::Args(args) => {
                    field("command-kind", b"args");
                    for arg in args {
                        field("arg", arg.as_bytes());
                    }
                }
            }
        } else if let Some(path) = &get.path {
            field("get", b"path");
            field("path", path.trim().as_bytes());
        }
    }
    hex(&h.finalize())
}

/// Parse the mandatory trailing `!["path", ...]!` block from a `get.command`
/// output. Text printed before that final block is ignored.
pub fn parse_command_paths(output: &str) -> Result<Vec<String>> {
    let trimmed = output.trim_end();
    let Some(start) = trimmed.rfind("![") else {
        bail!("command output does not contain a trailing `![\"path\"]!` block");
    };
    let tail = &trimmed[start..];
    if !tail.ends_with("]!") {
        bail!("command output must end with `![\"path\"]!`");
    }
    let inner = &tail[2..tail.len() - 2];
    let paths: Vec<String> = serde_json::from_str(&format!("[{inner}]"))
        .context("invalid JSON array in command path block")?;
    if paths.is_empty() {
        bail!("command path block contains no file paths");
    }
    if paths.iter().any(|p| p.trim().is_empty()) {
        bail!("command path block contains an empty path");
    }
    Ok(paths)
}

fn read_marker(dir: &Path) -> Option<(String, String)> {
    let text = fs::read_to_string(dir.join(MARKER_FILE)).ok()?;
    let mut lines = text.lines();
    let fingerprint = lines.next()?.trim().to_string();
    let library = lines.next()?.trim().to_string();
    if fingerprint.is_empty() || library.is_empty() {
        return None;
    }
    Some((fingerprint, library))
}

fn write_marker(dir: &Path, fingerprint: &str, library: &str) -> Result<()> {
    let mut f = fs::File::create(dir.join(MARKER_FILE))?;
    writeln!(f, "{fingerprint}")?;
    writeln!(f, "{library}")?;
    Ok(())
}

/// Resolve a `get.path` extension to the local dynamic library file. Relative
/// paths are resolved against the directory containing `extensions.toml`.
/// A directory may be given if it contains a uniquely selectable library.
pub fn resolve_path_library(entry: &ExtensionEntry, config_dir: &Path) -> Result<PathBuf> {
    let raw = entry
        .get
        .as_ref()
        .and_then(|g| g.path.as_deref())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow!("missing get.path"))?;
    let path = PathBuf::from(raw);
    let path = if path.is_absolute() {
        path
    } else {
        config_dir.join(path)
    };
    let meta = fs::metadata(&path)
        .with_context(|| format!("extension path does not exist: {}", path.display()))?;
    if meta.is_file() {
        return Ok(path);
    }
    if meta.is_dir() {
        let mut names = Vec::new();
        for entry in fs::read_dir(&path).with_context(|| {
            format!("failed to read extension path directory {}", path.display())
        })? {
            let entry = entry?;
            let candidate = entry.path();
            if candidate.is_file() && is_dynamic_library(&candidate) {
                if let Some(name) = candidate.file_name().and_then(|n| n.to_str()) {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        let slug = sanitize_name(&entry.name).unwrap_or_else(|| entry.name.clone());
        if let Some(selected) = select_library(&names, &slug) {
            return Ok(path.join(selected));
        }
        bail!(
            "no uniquely selectable dynamic library found in directory {}",
            path.display()
        );
    }
    bail!(
        "extension path is not a file or directory: {}",
        path.display()
    )
}

/// Return the cached installation for `entry` when the marker fingerprint
/// matches and the recorded dynamic library still exists.
pub fn cached_install(entry: &ExtensionEntry, root: &Path) -> Option<InstalledExtension> {
    let slug = sanitize_name(&entry.name)?;
    let fingerprint = entry_fingerprint(entry);
    let install_dir = root.join(&slug);
    let (cached_fp, cached_lib) = read_marker(&install_dir)?;
    let library = install_dir.join(&cached_lib);
    if cached_fp == fingerprint && library.is_file() {
        Some(InstalledExtension {
            name: entry.name.clone(),
            dir: install_dir,
            library,
            fingerprint,
        })
    } else {
        None
    }
}

pub fn install_entry(
    entry: &ExtensionEntry,
    config_dir: &Path,
    root: &Path,
) -> Result<InstalledExtension> {
    let slug = sanitize_name(&entry.name)
        .ok_or_else(|| anyhow!("invalid or empty extension name {:?}", entry.name))?;
    let kind = fetch_kind(entry)?;
    let fingerprint = entry_fingerprint(entry);
    if kind == FetchKind::Path {
        let library = resolve_path_library(entry, config_dir)?;
        let dir = library
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return Ok(InstalledExtension {
            name: entry.name.clone(),
            dir,
            library,
            fingerprint,
        });
    }
    let install_dir = root.join(&slug);

    // Reuse the cached installation when the entry and artifact match.
    if let Some((cached_fp, cached_lib)) = read_marker(&install_dir) {
        let lib_path = install_dir.join(&cached_lib);
        if cached_fp == fingerprint && lib_path.is_file() {
            return Ok(InstalledExtension {
                name: entry.name.clone(),
                dir: install_dir,
                library: lib_path,
                fingerprint,
            });
        }
    }

    fs::create_dir_all(root).with_context(|| format!("failed to create {}", root.display()))?;
    let pid = std::process::id();
    let staging = root.join(format!(".{slug}.stage-{pid}"));
    let work = root.join(format!(".{slug}.work-{pid}"));
    let _ = fs::remove_dir_all(&staging);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&staging)?;

    let result = (|| -> Result<String> {
        match kind {
            FetchKind::Binary => install_binary(entry, &slug, &staging),
            FetchKind::Command => install_command(entry, config_dir, &slug, &staging),
            FetchKind::Git => install_git(entry, &slug, &work, &staging),
            FetchKind::Path => bail!("get.path extensions are loaded directly, not installed"),
        }
    })();

    let library_name = match result {
        Ok(name) => name,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_dir_all(&work);
            return Err(e);
        }
    };
    let _ = fs::remove_dir_all(&work);

    if let Err(e) = write_marker(&staging, &fingerprint, &library_name) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e.into());
    }
    if install_dir.exists() {
        fs::remove_dir_all(&install_dir)
            .with_context(|| format!("failed to replace {}", install_dir.display()))?;
    }
    if let Err(e) = fs::rename(&staging, &install_dir) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e).with_context(|| format!("failed to install {}", install_dir.display()));
    }
    let library = install_dir.join(&library_name);
    Ok(InstalledExtension {
        name: entry.name.clone(),
        dir: install_dir,
        library,
        fingerprint,
    })
}

fn install_binary(entry: &ExtensionEntry, slug: &str, staging: &Path) -> Result<String> {
    let b64 = entry
        .get
        .as_ref()
        .and_then(|g| g.binary.as_deref())
        .ok_or_else(|| anyhow!("missing get.binary"))?;
    let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .context("get.binary is not valid base64")?;
    if let Some(expected) = entry
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let actual = hex(&Sha256::digest(&bytes));
        if !actual.eq_ignore_ascii_case(expected) {
            bail!(
                "sha256 mismatch: expected {expected}, got {actual}; refusing to enable extension"
            );
        }
    }
    let filename = library_filename(slug);
    fs::write(staging.join(&filename), &bytes).context("failed to write extension binary")?;
    Ok(filename)
}

fn run_captured(cmd: &mut Command, description: &str) -> Result<std::process::Output> {
    let out = cmd
        .output()
        .with_context(|| format!("failed to run {description}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        let detail: String = detail
            .chars()
            .rev()
            .take(1200)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        bail!("{description} failed with {}: {}", out.status, detail);
    }
    Ok(out)
}

fn install_command(
    entry: &ExtensionEntry,
    config_dir: &Path,
    slug: &str,
    staging: &Path,
) -> Result<String> {
    let spec = entry
        .get
        .as_ref()
        .and_then(|g| g.command.as_ref())
        .ok_or_else(|| anyhow!("missing get.command"))?;
    let mut cmd = match spec {
        CommandSpec::Shell(shell) => {
            #[cfg(windows)]
            {
                let mut c = Command::new("cmd");
                c.arg("/C").arg(shell);
                c
            }
            #[cfg(not(windows))]
            {
                let mut c = Command::new("sh");
                c.arg("-c").arg(shell);
                c
            }
        }
        CommandSpec::Args(args) => {
            let mut c = Command::new(&args[0]);
            c.args(&args[1..]);
            c
        }
    };
    cmd.current_dir(config_dir);
    let out = run_captured(&mut cmd, "extension download command")?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let paths = parse_command_paths(&stdout)?;
    let mut copied = Vec::new();
    for raw in paths {
        let path = PathBuf::from(&raw);
        let path = if path.is_absolute() {
            path
        } else {
            config_dir.join(path)
        };
        let meta = fs::metadata(&path)
            .with_context(|| format!("downloaded path does not exist: {}", path.display()))?;
        if !meta.is_file() {
            bail!("downloaded path is not a file: {}", path.display());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && *n != "." && *n != "..")
            .ok_or_else(|| anyhow!("invalid downloaded file name: {}", path.display()))?
            .to_string();
        if copied.iter().any(|(existing, _)| existing == &name) {
            bail!("duplicate downloaded file name: {name}");
        }
        fs::copy(&path, staging.join(&name))
            .with_context(|| format!("failed to copy {}", path.display()))?;
        copied.push((name, path));
    }
    let names: Vec<String> = copied.into_iter().map(|(n, _)| n).collect();
    select_library(&names, slug)
        .cloned()
        .ok_or_else(|| anyhow!("download command did not produce a dynamic library"))
}

fn select_library<'a>(names: &'a [String], slug: &str) -> Option<&'a String> {
    let libs: Vec<&String> = names
        .iter()
        .filter(|name| is_dynamic_library(Path::new(name)))
        .collect();
    if libs.is_empty() {
        return None;
    }
    let slug_norm = slug.replace('-', "_");
    libs.iter()
        .find(|name| {
            let lower = name.to_ascii_lowercase();
            lower.contains(&slug_norm.to_ascii_lowercase())
        })
        .copied()
        .or_else(|| if libs.len() == 1 { Some(libs[0]) } else { None })
}

fn install_git(entry: &ExtensionEntry, slug: &str, work: &Path, staging: &Path) -> Result<String> {
    let url = entry
        .git
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| anyhow!("missing git URL"))?;
    fs::create_dir_all(work)?;
    let repo = work.join("repo");
    let mut clone = Command::new("git");
    clone
        .arg("clone")
        .arg("--depth")
        .arg("1")
        .arg("--")
        .arg(url)
        .arg(&repo);
    run_captured(&mut clone, "git clone")?;

    let mut library: Option<PathBuf> = None;

    if repo.join("Cargo.toml").is_file() {
        let mut build = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        build.arg("build").arg("--release").current_dir(&repo);
        run_captured(&mut build, "cargo build --release")?;
        let out_dir = repo.join("target").join("release");
        let candidates = collect_direct_libraries(&out_dir);
        let preferred = cargo_library_names(&repo).ok();
        library = Some(
            choose_built_library(&candidates, preferred.as_deref(), slug)
                .with_context(|| format!("no dynamic library produced in {}", out_dir.display()))?,
        );
    } else if repo.join("build.sh").is_file() {
        let mut build = Command::new("sh");
        build.arg("build.sh").current_dir(&repo);
        run_captured(&mut build, "build.sh")?;
        library = find_built_library(&repo, slug);
    } else if repo.join("Makefile").is_file() || repo.join("makefile").is_file() {
        let mut build = Command::new("make");
        build.current_dir(&repo);
        run_captured(&mut build, "make")?;
        library = find_built_library(&repo, slug);
    }

    let library = match library {
        Some(lib) => lib,
        None => find_built_library(&repo, slug)
            .ok_or_else(|| anyhow!("no dynamic library found in cloned repository"))?,
    };
    let name = library
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("invalid library filename {}", library.display()))?
        .to_string();
    fs::copy(&library, staging.join(&name))
        .with_context(|| format!("failed to copy built library {}", library.display()))?;
    Ok(name)
}

fn collect_direct_libraries(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && is_dynamic_library(&path) {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// Derive candidate library filenames from the repository's Cargo.toml
/// (`[lib] name` or `[package] name`).
fn cargo_library_names(repo: &Path) -> Result<Vec<String>> {
    let text = fs::read_to_string(repo.join("Cargo.toml"))?;
    let value: toml::Value = toml::from_str(&text)?;
    let mut names = Vec::new();
    if let Some(lib_name) = value
        .get("lib")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
    {
        names.push(target_library_file(lib_name));
    }
    if let Some(pkg_name) = value
        .get("package")
        .and_then(|v| v.get("name"))
        .and_then(|v| v.as_str())
    {
        let norm = pkg_name.replace('-', "_");
        let candidate = target_library_file(&norm);
        if !names.contains(&candidate) {
            names.push(candidate);
        }
    }
    Ok(names)
}

fn target_library_file(crate_name: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("{crate_name}.dll")
    }
    #[cfg(target_os = "macos")]
    {
        format!("lib{crate_name}.dylib")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        format!("lib{crate_name}.so")
    }
}

fn choose_built_library(
    candidates: &[PathBuf],
    preferred: Option<&[String]>,
    slug: &str,
) -> Option<PathBuf> {
    if let Some(preferred) = preferred {
        for want in preferred {
            if let Some(found) = candidates
                .iter()
                .find(|p| p.file_name().and_then(|n| n.to_str()) == Some(want.as_str()))
            {
                return Some(found.clone());
            }
        }
    }
    if candidates.len() == 1 {
        return Some(candidates[0].clone());
    }
    let slug_norm = slug.replace('-', "_").to_ascii_lowercase();
    candidates
        .iter()
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains(&slug_norm))
        })
        .cloned()
}

fn find_built_library(repo: &Path, slug: &str) -> Option<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(repo.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if depth < 5
                    && !matches!(name.as_ref(), ".git" | "target" | "node_modules" | "deps")
                {
                    stack.push((path, depth + 1));
                }
            } else if is_dynamic_library(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    if let Some(preferred) = cargo_library_names(repo).ok() {
        let prefs: Vec<&str> = preferred.iter().map(String::as_str).collect();
        if let Some(p) = found.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| prefs.contains(&n))
        }) {
            return Some(p.clone());
        }
    }
    if found.len() == 1 {
        return Some(found.remove(0));
    }
    let slug_norm = slug.replace('-', "_").to_ascii_lowercase();
    found.into_iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().contains(&slug_norm))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_variants() {
        let inline = r#"
extensions = [
  { name = "demo", description = "d", author = "a", enabled = true,
    git = "https://example.com/demo.git", get = { git = true } },
  { name = "bin", get = { binary = "AA==" }, sha256 = "00", email = "e@x" },
]
"#;
        let entries = parse_extensions(inline).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "demo");
        assert!(entries[0].enabled);
        assert_eq!(fetch_kind(&entries[0]).unwrap(), FetchKind::Git);
        assert!(!entries[1].enabled);
        assert_eq!(fetch_kind(&entries[1]).unwrap(), FetchKind::Binary);

        let tables = r#"
[[extensions]]
name = "one"
get = { command = "echo '![\\\"a.so\\\"]!'" }
enabled = true

[[extensions]]
name = "two"
git = "https://example.com/two.git"
get = { git = true }
"#;
        let entries = parse_extensions(tables).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "one");
        assert!(entries[0].enabled);
        assert_eq!(fetch_kind(&entries[0]).unwrap(), FetchKind::Command);
        assert_eq!(fetch_kind(&entries[1]).unwrap(), FetchKind::Git);

        let top_array = r#"[
  { name = "t", get = { binary = "AQID" }, enabled = false }
]"#;
        let entries = parse_extensions(top_array).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "t");
        assert!(!entries[0].enabled);

        let top_array_multi = r#"[
  {
    name = "m",
    description = "multi-line inline table",
    get = { binary = "AQID" }
  }
]"#;
        let entries = parse_extensions(top_array_multi).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "m");

        let trailing_commas = r#"[
  {
    name = "tc",
    get = { git = true },
    enabled = true,
  },
]"#;
        let entries = parse_extensions(trailing_commas).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "tc");
        assert!(entries[0].enabled);

        let commented_top = r#"# my extensions
[
  { name = "cc", get = { binary = "AQID" } },
]"#;
        let entries = parse_extensions(commented_top).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "cc");
    }

    #[test]
    fn validates_get_kind_and_git_url() {
        let two = ExtensionEntry {
            name: "x".into(),
            get: Some(GetSpec {
                git: Some(true),
                binary: Some("AA==".into()),
                command: None,
                path: None,
            }),
            git: Some("https://example.com/x".into()),
            ..Default::default()
        };
        assert!(fetch_kind(&two).is_err());

        let no_url = ExtensionEntry {
            name: "x".into(),
            get: Some(GetSpec {
                git: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(fetch_kind(&no_url).is_err());

        let disabled_git = ExtensionEntry {
            name: "x".into(),
            get: Some(GetSpec {
                git: Some(false),
                binary: Some("AA==".into()),
                command: None,
                path: None,
            }),
            ..Default::default()
        };
        assert_eq!(fetch_kind(&disabled_git).unwrap(), FetchKind::Binary);
    }

    #[test]
    fn parses_command_path_block() {
        assert_eq!(
            parse_command_paths("building...\n![\"/tmp/a.so\"]!\n").unwrap(),
            vec!["/tmp/a.so"]
        );
        assert_eq!(
            parse_command_paths("![ \"/a.so\", \"/b.txt\"]!").unwrap(),
            vec!["/a.so", "/b.txt"]
        );
        assert!(parse_command_paths("![\"/a.so\"] trailing").is_err());
        assert!(parse_command_paths("[]").is_err());
        assert!(parse_command_paths("![\"\"]!").is_err());
        assert!(parse_command_paths("![not json]!").is_err());
    }

    #[test]
    fn binary_install_checks_sha256_and_caches() {
        let base = std::env::temp_dir().join(format!(
            "rsko-ext-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("t")
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg_dir = base.join("cfg");
        let root = base.join("ext");
        fs::create_dir_all(&cfg_dir).unwrap();

        let bytes = b"hello-extension";
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let sum = hex(&Sha256::digest(bytes));
        let mut entry = ExtensionEntry {
            name: "Demo Ext".into(),
            get: Some(GetSpec {
                binary: Some(b64.clone()),
                ..Default::default()
            }),
            sha256: Some(sum.clone()),
            ..Default::default()
        };
        assert!(cached_install(&entry, &root).is_none());
        let installed = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_eq!(installed.name, "Demo Ext");
        assert_eq!(fs::read(&installed.library).unwrap(), bytes);
        assert!(installed.dir.starts_with(&root));
        assert!(installed
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("Demo_Ext"));
        let cached = cached_install(&entry, &root).unwrap();
        assert_eq!(cached.library, installed.library);

        // Second install reuses the cached marker without rewriting the file.
        let again = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_eq!(again.library, installed.library);
        assert_eq!(again.fingerprint, installed.fingerprint);

        // Wrong sha256 must fail and not create/update a library.
        entry.sha256 = Some("0".repeat(64));
        assert!(cached_install(&entry, &root).is_none());
        let err = install_entry(&entry, &cfg_dir, &root).unwrap_err();
        assert!(format!("{err:#}").contains("sha256 mismatch"), "{err:#}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn command_install_copies_library() {
        let base = std::env::temp_dir().join(format!(
            "rsko-ext-cmd-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("t")
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg_dir = base.join("cfg");
        let root = base.join("ext");
        fs::create_dir_all(&cfg_dir).unwrap();
        let lib_name = library_filename("cmd_ext");
        fs::write(cfg_dir.join(&lib_name), b"fake-dll").unwrap();
        let mut entry = ExtensionEntry {
            name: "cmd-ext".into(),
            get: Some(GetSpec {
                command: Some(CommandSpec::Shell(format!(
                    "echo 'building'; printf '![\\\"{lib_name}\\\"]!'"
                ))),
                ..Default::default()
            }),
            ..Default::default()
        };
        let installed = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_eq!(installed.library.file_name().unwrap(), lib_name.as_str());
        assert_eq!(fs::read(&installed.library).unwrap(), b"fake-dll");

        // Varying the command changes the cache fingerprint.
        entry.get = Some(GetSpec {
            command: Some(CommandSpec::Shell(format!(
                "printf '![\\\"{lib_name}\\\"]!'"
            ))),
            ..Default::default()
        });
        let updated = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_ne!(updated.fingerprint, installed.fingerprint);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn path_extension_resolves_local_library() {
        let base = std::env::temp_dir().join(format!(
            "rsko-ext-path-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("t")
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg_dir = base.join("cfg");
        let root = base.join("ext");
        let lib_dir = cfg_dir.join("libs");
        fs::create_dir_all(&lib_dir).unwrap();
        let file = cfg_dir.join(library_filename("local_ext"));
        fs::write(&file, b"local-library").unwrap();
        let nested = lib_dir.join("libother.so");
        fs::write(&nested, b"nested-library").unwrap();

        let abs_entry = ExtensionEntry {
            name: "local-ext".into(),
            get: Some(GetSpec {
                path: Some(file.to_string_lossy().into_owned()),
                ..Default::default()
            }),
            enabled: true,
            ..Default::default()
        };
        assert_eq!(fetch_kind(&abs_entry).unwrap(), FetchKind::Path);
        let resolved = resolve_path_library(&abs_entry, &cfg_dir).unwrap();
        assert_eq!(resolved, file);
        let installed = install_entry(&abs_entry, &cfg_dir, &root).unwrap();
        assert_eq!(installed.library, file);
        assert!(!root.exists());

        let rel_entry = ExtensionEntry {
            name: "local-ext".into(),
            get: Some(GetSpec {
                path: Some(library_filename("local_ext")),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve_path_library(&rel_entry, &cfg_dir).unwrap(), file);

        let dir_entry = ExtensionEntry {
            name: "other".into(),
            get: Some(GetSpec {
                path: Some("libs".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(resolve_path_library(&dir_entry, &cfg_dir).unwrap(), nested);

        let missing = ExtensionEntry {
            name: "missing".into(),
            get: Some(GetSpec {
                path: Some("does-not-exist.so".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(resolve_path_library(&missing, &cfg_dir).is_err());

        let empty = ExtensionEntry {
            name: "empty".into(),
            get: Some(GetSpec {
                path: Some("  ".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(fetch_kind(&empty).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn git_install_clones_builds_and_caches() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let base = std::env::temp_dir().join(format!(
            "rsko-ext-git-test-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("t")
        ));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let cfg_dir = base.join("cfg");
        let root = base.join("ext");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(
            repo.join("build.sh"),
            "#!/bin/sh\nmkdir -p build\nprintf built-library > build/libgitdemo.so\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&["add", "build.sh"]);
        git(&["commit", "-q", "-m", "init"]);
        let url = format!("file://{}", repo.display());
        let entry = ExtensionEntry {
            name: "gitdemo".into(),
            git: Some(url.clone()),
            get: Some(GetSpec {
                git: Some(true),
                ..Default::default()
            }),
            sha256: Some("ignored-for-git".into()),
            enabled: true,
            ..Default::default()
        };
        let installed = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_eq!(installed.library.file_name().unwrap(), "libgitdemo.so");
        assert_eq!(fs::read(&installed.library).unwrap(), b"built-library");
        assert!(installed.dir.join(MARKER_FILE).is_file());

        // A second call uses the cache (even if the origin disappears).
        fs::remove_dir_all(&repo).unwrap();
        let cached = install_entry(&entry, &cfg_dir, &root).unwrap();
        assert_eq!(cached.library, installed.library);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sanitize_names_and_library_selection() {
        assert_eq!(sanitize_name("my-ext_1.2").as_deref(), Some("my-ext_1.2"));
        assert_eq!(sanitize_name("../evil/x").as_deref(), Some("_evil_x"));
        assert_eq!(sanitize_name("..."), None);
        let names = vec![
            "readme.txt".to_string(),
            library_filename("foo"),
            library_filename("bar"),
        ];
        assert_eq!(
            select_library(&names, "foo").unwrap(),
            &library_filename("foo")
        );
        let names = vec!["a.txt".to_string(), library_filename("only")];
        assert_eq!(
            select_library(&names, "other").unwrap(),
            &library_filename("only")
        );
        assert!(select_library(&["a.txt".to_string()], "x").is_none());
    }
}
