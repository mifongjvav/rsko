//! Client/server mode for fast window startup (Unix only).
//!
//! `rsko --server` preloads the configuration and font database, then listens
//! on a Unix socket. A normal `rsko` invocation connects to the server, sends
//! its working directory and command, and exits once the server has forked a
//! preloaded window process. If no server is listening, rsko runs standalone.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::app::LaunchOptions;
use crate::config::Config;
use crate::font::FontEngine;
use crate::theme::Theme;

const PROTO_MAGIC: &[u8; 5] = b"RSKO1";
const MAX_FIELD: u32 = 4 * 1024 * 1024;
const MAX_ARGV: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    config_path: Option<PathBuf>,
    cwd: Option<PathBuf>,
    command: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Response {
    Ok,
    Fallback(String),
    Error(String),
}

fn write_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn write_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    write_u32(buf, bytes.len() as u32);
    buf.extend_from_slice(bytes);
}

fn write_opt_bytes(buf: &mut Vec<u8>, bytes: Option<&[u8]>) {
    match bytes {
        Some(bytes) => {
            buf.push(1);
            write_bytes(buf, bytes);
        }
        None => buf.push(0),
    }
}

fn read_u32(reader: &mut impl Read) -> Result<u32> {
    let mut raw = [0u8; 4];
    reader
        .read_exact(&mut raw)
        .context("unexpected end of server protocol")?;
    Ok(u32::from_le_bytes(raw))
}

fn read_bytes(reader: &mut impl Read, max: u32) -> Result<Vec<u8>> {
    let len = read_u32(reader)?;
    if len > max {
        bail!("server protocol field too large ({len} bytes)");
    }
    let mut bytes = vec![0u8; len as usize];
    reader
        .read_exact(&mut bytes)
        .context("unexpected end of server protocol")?;
    Ok(bytes)
}

fn read_opt_bytes(reader: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut flag = [0u8; 1];
    reader
        .read_exact(&mut flag)
        .context("unexpected end of server protocol")?;
    match flag[0] {
        0 => Ok(None),
        1 => Ok(Some(read_bytes(reader, MAX_FIELD)?)),
        other => bail!("invalid server protocol option flag {other}"),
    }
}

fn encode_request(req: &Request) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(PROTO_MAGIC);
    write_opt_bytes(
        &mut buf,
        req.config_path.as_ref().map(|p| p.as_os_str().as_bytes()),
    );
    write_opt_bytes(&mut buf, req.cwd.as_ref().map(|p| p.as_os_str().as_bytes()));
    write_u32(&mut buf, req.command.len() as u32);
    for arg in &req.command {
        write_bytes(&mut buf, arg.as_bytes());
    }
    buf
}

fn decode_request(reader: &mut impl Read) -> Result<Request> {
    let mut magic = [0u8; 5];
    reader
        .read_exact(&mut magic)
        .context("failed to read protocol magic")?;
    if &magic != PROTO_MAGIC {
        bail!("incompatible rsko server protocol");
    }
    let config_path = read_opt_bytes(reader)?.map(|b| PathBuf::from(OsString::from_vec(b)));
    let cwd = read_opt_bytes(reader)?.map(|b| PathBuf::from(OsString::from_vec(b)));
    let argc = read_u32(reader)?;
    if argc > MAX_ARGV {
        bail!("too many arguments ({argc})");
    }
    let mut command = Vec::with_capacity(argc as usize);
    for _ in 0..argc {
        let bytes = read_bytes(reader, MAX_FIELD)?;
        command.push(String::from_utf8(bytes).context("argument is not valid UTF-8")?);
    }
    Ok(Request {
        config_path,
        cwd,
        command,
    })
}

fn write_response(writer: &mut impl Write, resp: &Response) -> Result<()> {
    let mut buf = Vec::new();
    match resp {
        Response::Ok => buf.push(0),
        Response::Fallback(msg) => {
            buf.push(2);
            write_bytes(&mut buf, msg.as_bytes());
        }
        Response::Error(msg) => {
            buf.push(1);
            write_bytes(&mut buf, msg.as_bytes());
        }
    }
    writer.write_all(&buf)?;
    writer.flush()?;
    Ok(())
}

fn read_response(reader: &mut impl Read) -> Result<Response> {
    let mut status = [0u8; 1];
    reader
        .read_exact(&mut status)
        .context("failed to read server response")?;
    match status[0] {
        0 => Ok(Response::Ok),
        2 => Ok(Response::Fallback(
            String::from_utf8_lossy(&read_bytes(reader, MAX_FIELD)?).into_owned(),
        )),
        1 => Ok(Response::Error(
            String::from_utf8_lossy(&read_bytes(reader, MAX_FIELD)?).into_owned(),
        )),
        other => bail!("invalid server response status {other}"),
    }
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn config_identity(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| absolute_path(path))
}

pub fn socket_path(override_path: Option<&Path>) -> PathBuf {
    if let Some(path) = override_path {
        return absolute_path(path);
    }
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("rsko.sock");
    }
    let uid = unsafe { getuid() };
    PathBuf::from(format!("/tmp/rsko-{uid}.sock"))
}

enum RequestOutcome {
    Handled(ExitCode),
    Declined(String),
    Failed(anyhow::Error),
}

fn send_request(mut stream: UnixStream, req: &Request) -> RequestOutcome {
    let timeout = Some(Duration::from_secs(5));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    if let Err(err) = stream
        .write_all(&encode_request(req))
        .and_then(|_| stream.flush())
    {
        return RequestOutcome::Failed(err.into());
    }
    match read_response(&mut stream) {
        Ok(Response::Ok) => RequestOutcome::Handled(ExitCode::SUCCESS),
        Ok(Response::Fallback(reason)) => RequestOutcome::Declined(reason),
        Ok(Response::Error(msg)) => {
            eprintln!("rsko: server error: {msg}");
            RequestOutcome::Handled(ExitCode::from(1))
        }
        Err(err) => RequestOutcome::Failed(err),
    }
}

fn finish_outcome(outcome: RequestOutcome, socket: &Path) -> Option<ExitCode> {
    match outcome {
        RequestOutcome::Handled(code) => Some(code),
        RequestOutcome::Declined(reason) => {
            log::debug!("rsko server declined request ({reason}); starting standalone");
            None
        }
        RequestOutcome::Failed(err) => {
            log::warn!(
                "rsko server at {} did not respond correctly: {err:#}",
                socket.display()
            );
            None
        }
    }
}

fn spawn_server(socket: &Path, config_path: Option<&Path>) -> Result<Child> {
    let exe = std::env::current_exe().context("failed to locate rsko executable")?;
    let mut command = Command::new(exe);
    command.arg("--server").arg("--socket").arg(socket);
    if let Some(path) = config_path {
        command.arg("--config").arg(path);
    }
    command.stdin(Stdio::null());
    let log_path = socket.with_extension("log");
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(file) => match file.try_clone() {
            Ok(copy) => {
                command.stdout(Stdio::from(file));
                command.stderr(Stdio::from(copy));
            }
            Err(_) => {
                command.stdout(Stdio::null());
                command.stderr(Stdio::null());
            }
        },
        Err(_) => {
            command.stdout(Stdio::null());
            command.stderr(Stdio::null());
        }
    }
    unsafe {
        command.pre_exec(|| {
            if setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    command
        .spawn()
        .with_context(|| format!("failed to start rsko server at {}", socket.display()))
}

/// Try to hand this invocation over to a running server. If no server is
/// listening, start one synchronously (detached, via `rsko --server`) and wait
/// until it accepts our request. Returns `None` when the caller should run
/// standalone instead.
pub fn try_client(
    socket: &Path,
    explicit_config: Option<&Path>,
    cwd: Option<&Path>,
    command: &[String],
) -> Option<ExitCode> {
    let req = Request {
        config_path: explicit_config.map(config_identity),
        cwd: cwd
            .map(absolute_path)
            .or_else(|| std::env::current_dir().ok()),
        command: command.to_vec(),
    };

    if let Ok(stream) = UnixStream::connect(socket) {
        return finish_outcome(send_request(stream, &req), socket);
    }

    // No server is running: start one in the background and wait for it to
    // become ready, then submit the request. This makes the first launch pay
    // server initialization once; later launches only do the socket handoff.
    log::debug!(
        "no rsko server at {}; starting one synchronously",
        socket.display()
    );
    let mut child = match spawn_server(socket, req.config_path.as_deref()) {
        Ok(child) => child,
        Err(err) => {
            log::warn!("{err:#}; starting standalone");
            return None;
        }
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            return finish_outcome(send_request(stream, &req), socket);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                log::warn!(
                    "rsko server exited during startup ({status}); see {}; starting standalone",
                    socket.with_extension("log").display()
                );
                return None;
            }
            Ok(None) => {}
            Err(err) => {
                log::warn!("failed to poll rsko server startup: {err}");
            }
        }
        if Instant::now() >= deadline {
            log::warn!(
                "timed out waiting for rsko server at {}; starting standalone",
                socket.display()
            );
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct ServerState {
    config_path: PathBuf,
    config: Config,
    config_text: String,
    preloaded_font: Option<FontEngine>,
}

impl ServerState {
    fn refresh_config(&mut self) {
        let Ok(text) = std::fs::read_to_string(&self.config_path) else {
            return;
        };
        if text == self.config_text {
            return;
        }
        let cfg = match Config::parse_text(&text) {
            Ok(cfg) => cfg,
            Err(err) => {
                log::error!("server config reload rejected: {err:#}");
                return;
            }
        };
        if let Err(err) = Theme::from_config(&cfg.colors) {
            log::error!("server config reload rejected (colors): {err:#}");
            return;
        }
        let font_changed = cfg.font != self.config.font;
        self.config = cfg;
        self.config_text = text;
        if font_changed {
            let reloaded = match self.preloaded_font.as_mut() {
                Some(font) => match font.reconfigure(&self.config.font, 1.0) {
                    Ok(()) => true,
                    Err(err) => {
                        log::error!("server font reload failed: {err:#}");
                        false
                    }
                },
                None => false,
            };
            if !reloaded {
                self.preloaded_font = match FontEngine::new(&self.config.font, 1.0) {
                    Ok(font) => Some(font),
                    Err(err) => {
                        log::error!("server font preload failed: {err:#}");
                        None
                    }
                };
            }
        }
        log::info!("server config reloaded from {}", self.config_path.display());
    }
}

fn reap_children() {
    loop {
        let mut status = 0i32;
        let pid = unsafe { waitpid(-1, &mut status, WNOHANG) };
        if pid <= 0 {
            break;
        }
    }
}

fn handle_client(
    stream: &mut UnixStream,
    listener: &UnixListener,
    state: &mut ServerState,
) -> Result<()> {
    let req = match decode_request(stream) {
        Ok(req) => req,
        Err(err) => {
            let _ = write_response(stream, &Response::Error(format!("{err:#}")));
            return Err(err);
        }
    };
    if let Some(path) = &req.config_path {
        if path != &state.config_path {
            let msg = format!(
                "client config {} differs from server config {}",
                path.display(),
                state.config_path.display()
            );
            let _ = write_response(stream, &Response::Fallback(msg));
            return Ok(());
        }
    }
    if let Some(dir) = &req.cwd {
        if !dir.is_dir() {
            let _ = write_response(
                stream,
                &Response::Error(format!(
                    "working directory does not exist: {}",
                    dir.display()
                )),
            );
            return Ok(());
        }
    }
    state.refresh_config();
    let listener_fd = listener.as_raw_fd();
    let stream_fd = stream.as_raw_fd();
    let pid = unsafe { fork() };
    if pid < 0 {
        let err = std::io::Error::last_os_error();
        let _ = write_response(stream, &Response::Error(format!("fork failed: {err}")));
        return Ok(());
    }
    if pid == 0 {
        // Child: drop the inherited server/client descriptors before starting
        // the GUI. Never unwind through the borrowed objects below.
        unsafe {
            close(listener_fd);
            close(stream_fd);
        }
        let config = state.config.clone();
        let config_path = state.config_path.clone();
        let preloaded_font = state.preloaded_font.take();
        let launch = LaunchOptions {
            cwd: req.cwd,
            command: req.command,
        };
        let code = match crate::run_gui(config, config_path, launch, preloaded_font, None) {
            Ok(()) => 0,
            Err(err) => {
                log::error!("rsko server child failed: {err:#}");
                1
            }
        };
        std::process::exit(code);
    }
    write_response(stream, &Response::Ok)?;
    Ok(())
}

pub fn run_server(socket: &Path, config_arg: Option<&Path>) -> Result<()> {
    let config = Config::load(config_arg)?;
    Theme::from_config(&config.colors)?;
    let config_path = config_identity(&crate::config::resolve_path(config_arg));
    let config_text = std::fs::read_to_string(&config_path).unwrap_or_default();
    let preloaded_font = match FontEngine::new(&config.font, 1.0) {
        Ok(font) => Some(font),
        Err(err) => {
            log::warn!("server font preload failed: {err:#}");
            None
        }
    };

    if let Some(parent) = socket.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create socket directory {}", parent.display())
            })?;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(socket) {
        if !meta.file_type().is_socket() {
            bail!("{} exists and is not a socket", socket.display());
        }
        if UnixStream::connect(socket).is_ok() {
            bail!("rsko server already running at {}", socket.display());
        }
        std::fs::remove_file(socket)
            .with_context(|| format!("failed to remove stale socket {}", socket.display()))?;
    }
    let listener = UnixListener::bind(socket)
        .with_context(|| format!("failed to bind {}", socket.display()))?;
    let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600));
    log::info!("rsko server listening on {}", socket.display());

    let mut state = ServerState {
        config_path,
        config,
        config_text,
        preloaded_font,
    };
    loop {
        reap_children();
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                log::warn!("server accept failed: {err}");
                continue;
            }
        };
        let timeout = Some(Duration::from_secs(5));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        if let Err(err) = handle_client(&mut stream, &listener, &mut state) {
            log::warn!("server client request failed: {err:#}");
        }
    }
}

unsafe extern "C" {
    fn fork() -> i32;
    fn close(fd: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn getuid() -> u32;
    fn setsid() -> i32;
}

const WNOHANG: i32 = 1;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn request_roundtrip() {
        let req = Request {
            config_path: Some(PathBuf::from("/tmp/a b/rsko.toml")),
            cwd: Some(PathBuf::from("/home/user/项目")),
            command: vec!["pwsh".into(), "-NoLogo".into(), "echo a b".into()],
        };
        let bytes = encode_request(&req);
        let mut cursor = Cursor::new(bytes.as_slice());
        assert_eq!(decode_request(&mut cursor).unwrap(), req);
    }

    #[test]
    fn request_optional_fields_roundtrip() {
        let req = Request {
            config_path: None,
            cwd: None,
            command: vec![],
        };
        let bytes = encode_request(&req);
        let mut cursor = Cursor::new(bytes.as_slice());
        assert_eq!(decode_request(&mut cursor).unwrap(), req);
    }

    #[test]
    fn response_roundtrip() {
        for resp in [
            Response::Ok,
            Response::Fallback("config mismatch".into()),
            Response::Error("bad cwd".into()),
        ] {
            let mut buf = Vec::new();
            write_response(&mut buf, &resp).unwrap();
            let mut cursor = Cursor::new(buf.as_slice());
            assert_eq!(read_response(&mut cursor).unwrap(), resp);
        }
    }

    #[test]
    fn rejects_bad_magic() {
        let mut cursor = Cursor::new(b"NOPE1".as_slice());
        assert!(decode_request(&mut cursor).is_err());
    }
}
