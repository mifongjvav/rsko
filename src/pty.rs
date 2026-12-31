//! PTY creation, shell launching and the reader thread.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use winit::event_loop::EventLoopProxy;

use crate::config::ShellConfig;

#[cfg(unix)]
use std::cell::Cell;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::io::AsFd;

/// Events delivered to the winit event loop from background threads.
#[derive(Debug, Clone)]
pub enum UserEvent {
    PtyOutput(u64, Vec<u8>),
    PtyEof(u64),
    ExtensionsInstalled(crate::extensions::ExtensionInstallReport),
    ExtensionWake,
    #[cfg(not(target_arch = "wasm32"))]
    BackgroundFrame {
        tab_id: u64,
        generation: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// Off-thread terminal GLSL compilation finished for `tab_id`.
    #[cfg(not(target_arch = "wasm32"))]
    ShaderCompiled {
        tab_id: u64,
        uid: u64,
        result: Result<crate::term::shaders::CompiledShader, String>,
    },
    /// Off-thread background GLSL compilation finished.
    #[cfg(not(target_arch = "wasm32"))]
    BackgroundShaderCompiled {
        key: String,
        generation: u64,
        result: Result<crate::term::shaders::CompiledShader, String>,
    },
}

#[cfg(unix)]
struct PtyReaderCtl {
    wake_fd: RawFd,
    join: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl PtyReaderCtl {
    fn stop(&mut self) {
        if let Some(join) = self.join.take() {
            let byte = [1u8];
            unsafe {
                libc::write(self.wake_fd, byte.as_ptr() as *const _, 1);
            }
            let _ = join.join();
        }
        if self.wake_fd >= 0 {
            unsafe {
                libc::close(self.wake_fd);
            }
            self.wake_fd = -1;
        }
    }
}

#[cfg(unix)]
impl Drop for PtyReaderCtl {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
fn spawn_pty_reader(
    master_fd: RawFd,
    tab_id: u64,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<PtyReaderCtl> {
    let read_fd = unsafe { libc::dup(master_fd) };
    if read_fd < 0 {
        return Err(std::io::Error::last_os_error()).context("dup PTY master failed");
    }
    let mut pipe = [0i32; 2];
    if unsafe { libc::pipe(pipe.as_mut_ptr()) } != 0 {
        let err = std::io::Error::last_os_error();
        unsafe {
            libc::close(read_fd);
        }
        return Err(err).context("failed to create PTY reader wake pipe");
    }
    let (wake_r, wake_w) = (pipe[0], pipe[1]);
    let join = std::thread::Builder::new()
        .name("rsko-pty-reader".into())
        .spawn(move || {
            let mut buf = [0u8; 32768];
            let mut stopped = false;
            loop {
                let mut fds = [
                    libc::pollfd {
                        fd: read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wake_r,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
                if n < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                if fds[1].revents != 0 {
                    stopped = true;
                    break;
                }
                if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    let r = unsafe { libc::read(read_fd, buf.as_mut_ptr() as *mut _, buf.len()) };
                    if r > 0 {
                        if proxy
                            .send_event(UserEvent::PtyOutput(tab_id, buf[..r as usize].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    } else if r == 0 {
                        break;
                    } else {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        if err.raw_os_error() == Some(libc::EIO) {
                            break;
                        }
                        break;
                    }
                }
            }
            unsafe {
                libc::close(read_fd);
                libc::close(wake_r);
            }
            if !stopped {
                let _ = proxy.send_event(UserEvent::PtyEof(tab_id));
            }
        })
        .context("failed to spawn PTY reader thread")?;
    Ok(PtyReaderCtl {
        wake_fd: wake_w,
        join: Some(join),
    })
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    #[cfg_attr(windows, allow(dead_code))]
    pub pid: Option<u32>,
    #[cfg(unix)]
    reader: Option<PtyReaderCtl>,
    #[cfg(unix)]
    transferred: bool,
}

impl PtySession {
    pub fn spawn(
        cols: usize,
        rows: usize,
        pixel_width: usize,
        pixel_height: usize,
        shell: &ShellConfig,
        cli_command: Option<&[String]>,
        cwd: Option<&Path>,
        tab_id: u64,
        proxy: EventLoopProxy<UserEvent>,
        extra_env: &[(String, String)],
    ) -> Result<Self> {
        let (program, args) = resolve_command(shell, cli_command);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1) as u16,
                cols: cols.max(1) as u16,
                pixel_width: pixel_width.min(u16::MAX as usize) as u16,
                pixel_height: pixel_height.min(u16::MAX as usize) as u16,
            })
            .context("failed to open a pseudo-terminal")?;

        let mut cmd = CommandBuilder::new(&program);
        for arg in &args {
            cmd.arg(arg);
        }
        if let Some(dir) = cwd {
            cmd.cwd(dir);
        }
        configure_shell_env(&mut cmd, extra_env);

        #[cfg(windows)]
        let cmd = match conpty_helper::wrap_command(&program, &args, cwd, extra_env)? {
            Some(helper) => helper,
            None => cmd,
        };

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("failed to launch {program:?}"))?;
        // The parent does not need the slave side after spawning.
        drop(pair.slave);
        let pid = child.process_id();

        // On Unix avoid portable-pty's UnixMasterWriter: its Drop sends an
        // EOT (newline + VEOF) to the shell, which kills the running shell
        // when a transferred tab hands the PTY off to another rsko window.
        // A plain duplicated fd closes quietly instead.
        #[cfg(unix)]
        let writer: Box<dyn Write + Send> = {
            let raw = pair.master.as_raw_fd().context("PTY master has no fd")?;
            let dup = unsafe { libc::dup(raw) };
            if dup < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("failed to dup PTY master for writer")
                    .map_err(Into::into);
            }
            unsafe {
                libc::fcntl(dup, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            let owned = unsafe { OwnedFd::from_raw_fd(dup) };
            Box::new(std::fs::File::from(owned))
        };
        #[cfg(not(unix))]
        let writer = pair
            .master
            .take_writer()
            .context("failed to take PTY writer")?;

        #[cfg(unix)]
        let reader = Some(spawn_pty_reader(
            pair.master.as_raw_fd().context("PTY master has no fd")?,
            tab_id,
            proxy,
        )?);

        #[cfg(not(unix))]
        {
            let mut reader = pair
                .master
                .try_clone_reader()
                .context("failed to clone PTY reader")?;
            std::thread::Builder::new()
                .name("rsko-pty-reader".into())
                .spawn(move || {
                    let mut buf = [0u8; 32768];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                if proxy
                                    .send_event(UserEvent::PtyOutput(tab_id, buf[..n].to_vec()))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = proxy.send_event(UserEvent::PtyEof(tab_id));
                })
                .context("failed to spawn PTY reader thread")?;
        }

        Ok(Self {
            master: pair.master,
            writer,
            child,
            pid,
            #[cfg(unix)]
            reader,
            #[cfg(unix)]
            transferred: false,
        })
    }

    /// Prepare a Unix PTY for transferring to another rsko window: stop the
    /// reader thread so the target can take over reading, and return the
    /// master fd to duplicate over SCM_RIGHTS.
    /// Process name of the foreground job (Linux `/proc/<pgrp>/comm`).
    /// Used to skip text fade-in for rapidly redrawing applications (e.g. cava).
    pub fn foreground_process_name(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let pgid = self.master.process_group_leader()?;
            let comm = std::fs::read_to_string(format!("/proc/{pgid}/comm")).ok()?;
            let name = comm.trim();
            if name.is_empty() {
                None
            } else {
                Some(name.to_string())
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    #[cfg(unix)]
    pub fn prepare_transfer(&mut self) -> Result<RawFd> {
        if let Some(mut reader) = self.reader.take() {
            reader.stop();
        }
        self.master.as_raw_fd().context("PTY master fd unavailable")
    }

    /// Mark the session as handed off: dropping it closes our copy of the
    /// master fd without killing the shell (the target window keeps it alive).
    #[cfg(unix)]
    pub fn mark_transferred(&mut self) {
        self.transferred = true;
        if let Some(pid) = self.pid {
            std::thread::spawn(move || {
                let mut status = 0i32;
                loop {
                    let r = unsafe { libc::waitpid(pid as i32, &mut status, 0) };
                    if r < 0
                        && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                    {
                        break;
                    }
                    if r == pid as i32 || r < 0 {
                        break;
                    }
                }
            });
        }
    }

    /// Adopt a PTY master fd received from another rsko window.
    #[cfg(unix)]
    pub fn adopt(
        fd: RawFd,
        pid: Option<u32>,
        cols: usize,
        rows: usize,
        pixel_width: usize,
        pixel_height: usize,
        tab_id: u64,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Result<Self> {
        let master_fd = RawMaster::new(fd);
        let raw = master_fd.as_raw_fd().context("invalid adopted PTY fd")?;
        let master: Box<dyn MasterPty + Send> = Box::new(master_fd);
        let writer = master
            .take_writer()
            .context("failed to take adopted PTY writer")?;
        let reader = Some(spawn_pty_reader(raw, tab_id, proxy)?);
        let child: Box<dyn Child + Send + Sync> = match pid {
            Some(pid) => Box::new(DetachedChild { pid }),
            None => Box::new(DetachedChild { pid: 0 }),
        };
        let mut session = Self {
            master,
            writer,
            child,
            pid,
            reader,
            transferred: false,
        };
        session.resize(cols, rows, pixel_width, pixel_height);
        Ok(session)
    }

    #[cfg(not(unix))]
    #[allow(clippy::too_many_arguments)]
    pub fn adopt(
        _fd: i32,
        _pid: Option<u32>,
        _cols: usize,
        _rows: usize,
        _pixel_width: usize,
        _pixel_height: usize,
        _tab_id: u64,
        _proxy: EventLoopProxy<UserEvent>,
    ) -> Result<Self> {
        anyhow::bail!("importing a transferred tab is only supported on Unix")
    }

    pub fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(data)?;
        self.writer.flush()
    }

    pub fn resize(&mut self, cols: usize, rows: usize, pixel_width: usize, pixel_height: usize) {
        let _ = self.master.resize(PtySize {
            rows: rows.max(1).min(u16::MAX as usize) as u16,
            cols: cols.max(1).min(u16::MAX as usize) as u16,
            pixel_width: pixel_width.min(u16::MAX as usize) as u16,
            pixel_height: pixel_height.min(u16::MAX as usize) as u16,
        });
    }

    /// Politely hang up and reap the child for a short time. Called on exit.
    pub fn shutdown(&mut self) {
        #[cfg(unix)]
        if self.transferred {
            return;
        }
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // SIGHUP to the child process group (the shell is a session leader
            // through the PTY); fall back to kill via portable-pty.
            unsafe {
                libc_kill(pid as i32, 1);
            }
        }
        let deadline = Instant::now() + Duration::from_millis(120);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(8)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.transferred {
            return;
        }
        // Avoid leaving a runaway shell: closing the master normally sends
        // SIGHUP, but make sure the direct child is gone as well.
        let _ = self.child.kill();
    }
}

#[cfg(unix)]
use portable_pty::{ChildKiller, ExitStatus};

#[cfg(unix)]
struct RawMaster {
    fd: OwnedFd,
    took_writer: Cell<bool>,
}

#[cfg(unix)]
impl RawMaster {
    fn new(fd: RawFd) -> Self {
        Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            took_writer: Cell::new(false),
        }
    }
}

#[cfg(unix)]
#[cfg(unix)]
impl MasterPty for RawMaster {
    fn resize(&self, size: PtySize) -> Result<(), anyhow::Error> {
        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        };
        let r = unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCSWINSZ as _, &ws as *const _) };
        if r != 0 {
            return Err(std::io::Error::last_os_error()).context("TIOCSWINSZ failed");
        }
        Ok(())
    }

    fn get_size(&self) -> Result<PtySize, anyhow::Error> {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                libc::TIOCGWINSZ as _,
                &mut ws as *mut _,
            )
        };
        if r != 0 {
            return Err(std::io::Error::last_os_error()).context("TIOCGWINSZ failed");
        }
        Ok(PtySize {
            rows: ws.ws_row,
            cols: ws.ws_col,
            pixel_width: ws.ws_xpixel,
            pixel_height: ws.ws_ypixel,
        })
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>, anyhow::Error> {
        let dup = unsafe { libc::dup(self.fd.as_raw_fd()) };
        if dup < 0 {
            return Err(std::io::Error::last_os_error()).context("dup PTY failed");
        }
        let owned = unsafe { OwnedFd::from_raw_fd(dup) };
        Ok(Box::new(std::fs::File::from(owned)))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, anyhow::Error> {
        if self.took_writer.get() {
            anyhow::bail!("cannot take writer more than once");
        }
        self.took_writer.set(true);
        let dup = unsafe { libc::dup(self.fd.as_raw_fd()) };
        if dup < 0 {
            return Err(std::io::Error::last_os_error()).context("dup PTY failed");
        }
        let owned = unsafe { OwnedFd::from_raw_fd(dup) };
        Ok(Box::new(std::fs::File::from(owned)))
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        let pg = unsafe { libc::tcgetpgrp(self.fd.as_fd().as_raw_fd()) };
        if pg > 0 {
            Some(pg)
        } else {
            None
        }
    }

    fn as_raw_fd(&self) -> Option<RawFd> {
        Some(self.fd.as_raw_fd())
    }

    fn tty_name(&self) -> Option<std::path::PathBuf> {
        None
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct DetachedChild {
    pid: u32,
}

#[cfg(unix)]
#[cfg(unix)]
#[derive(Debug)]
struct DetachedKiller {
    pid: u32,
}

#[cfg(unix)]
#[cfg(unix)]
impl ChildKiller for DetachedKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        if self.pid == 0 {
            return Ok(());
        }
        let r = unsafe { libc::kill(self.pid as i32, libc::SIGKILL) };
        if r == 0 {
            Ok(())
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                Ok(())
            } else {
                Err(err)
            }
        }
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(DetachedKiller { pid: self.pid })
    }
}

#[cfg(unix)]
impl ChildKiller for DetachedChild {
    fn kill(&mut self) -> std::io::Result<()> {
        DetachedKiller { pid: self.pid }.kill()
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(DetachedKiller { pid: self.pid })
    }
}

#[cfg(unix)]
impl Child for DetachedChild {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        if self.pid == 0 {
            return Ok(Some(ExitStatus::with_exit_code(0)));
        }
        let r = unsafe { libc::kill(self.pid as i32, 0) };
        if r == 0 {
            return Ok(None);
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EPERM) {
            Ok(None)
        } else if err.raw_os_error() == Some(libc::ESRCH) {
            Ok(Some(ExitStatus::with_exit_code(0)))
        } else {
            Err(err)
        }
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn process_id(&self) -> Option<u32> {
        if self.pid == 0 {
            None
        } else {
            Some(self.pid)
        }
    }
}

fn configure_shell_env(cmd: &mut CommandBuilder, extra_env: &[(String, String)]) {
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "rsko");
    cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    // Some tools probe these for richer terminal integration.
    cmd.env("TERM_PROGRAM_VERSION_MAJOR", "0");
    cmd.env("TERM_PROGRAM_VERSION_MINOR", "1");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
}

/// On Wine 10.0 (before the upstream fix), a ConPTY child with
/// `STARTF_USESTDHANDLES` + invalid handles never gets console stdin/stdout,
/// so shells exit immediately. Route the shell through a tiny helper mode of
/// rsko.exe that opens CONIN$/CONOUT$ from inside the pseudoconsole and
/// spawns the real command with those handles. Not needed on real Windows.
#[cfg(windows)]
mod conpty_helper {
    use std::mem::{size_of, zeroed};
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use anyhow::{Context, Result};
    use base64::Engine as _;
    use portable_pty::CommandBuilder;
    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, GENERIC_READ, GENERIC_WRITE, HANDLE,
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, GetExitCodeProcess, WaitForSingleObject, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOW,
    };

    const HELPER_ENV: &str = "RSKO_CONPTY_HELPER_CMD";

    fn running_under_wine() -> bool {
        let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        unsafe {
            let module = GetModuleHandleW(ntdll.as_ptr());
            if module.is_null() {
                return false;
            }
            GetProcAddress(module, c"wine_get_version".as_ptr().cast()).is_some()
        }
    }

    /// Standard Windows argv quoting (inverse of CommandLineToArgvW).
    fn push_quoted(arg: &str, out: &mut String) {
        let needs_quotes = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t' || c == '"');
        if !needs_quotes {
            out.push_str(arg);
            return;
        }
        out.push('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            match ch {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..=backslashes * 2 {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    out.push(ch);
                    backslashes = 0;
                }
            }
        }
        for _ in 0..backslashes * 2 {
            out.push('\\');
        }
        out.push('"');
    }

    fn encode_command_line(program: &str, args: &[String]) -> String {
        let mut line = String::new();
        push_quoted(program, &mut line);
        for arg in args {
            line.push(' ');
            push_quoted(arg, &mut line);
        }
        let mut bytes = Vec::with_capacity(line.len() * 2);
        for unit in line.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// Returns a helper `CommandBuilder` wrapping the real shell under Wine.
    pub fn wrap_command(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        extra_env: &[(String, String)],
    ) -> Result<Option<CommandBuilder>> {
        if !running_under_wine() {
            return Ok(None);
        }
        let exe = std::env::current_exe().context("failed to locate rsko.exe")?;
        log::debug!(
            "Wine detected; routing shell through ConPTY helper {}",
            exe.display()
        );
        let mut helper = CommandBuilder::new(exe);
        if let Some(dir) = cwd {
            helper.cwd(dir);
        }
        super::configure_shell_env(&mut helper, extra_env);
        helper.env(HELPER_ENV, encode_command_line(program, args));
        Ok(Some(helper))
    }

    fn open_console_device(name: &str) -> HANDLE {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        }
    }

    fn run_helper(encoded: &str) -> Result<i32> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .context("invalid helper command encoding")?;
        if bytes.len() % 2 != 0 {
            anyhow::bail!("invalid helper command length");
        }
        let mut cmdline: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        cmdline.push(0);
        if cmdline.len() <= 1 {
            anyhow::bail!("empty helper command line");
        }

        let conin = open_console_device("CONIN$");
        let conout = open_console_device("CONOUT$");
        if conin == INVALID_HANDLE_VALUE
            || conin.is_null()
            || conout == INVALID_HANDLE_VALUE
            || conout.is_null()
        {
            anyhow::bail!("failed to open CONIN$/CONOUT$");
        }
        unsafe {
            SetHandleInformation(conin, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
            SetHandleInformation(conout, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        }

        // Do not leak the helper variable into the real shell's environment.
        std::env::remove_var(HELPER_ENV);

        let mut si: STARTUPINFOW = unsafe { zeroed() };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = conin;
        si.hStdOutput = conout;
        si.hStdError = conout;

        let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
        let ok = unsafe {
            CreateProcessW(
                null(),
                cmdline.as_mut_ptr(),
                null(),
                null(),
                1,
                0,
                null(),
                null(),
                &si,
                &mut pi,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                CloseHandle(conin);
                CloseHandle(conout);
            }
            anyhow::bail!("CreateProcessW failed: {err}");
        }

        // Tie the shell's lifetime to this helper so killing the helper (e.g.
        // when rsko exits) also terminates the shell.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if !job.is_null() {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    &limits as *const _ as *const _,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set != 0 {
                unsafe {
                    AssignProcessToJobObject(job, pi.hProcess);
                }
            }
        }

        unsafe {
            CloseHandle(pi.hThread);
            let wait = WaitForSingleObject(pi.hProcess, u32::MAX);
            let mut code = 0u32;
            if wait == WAIT_OBJECT_0 {
                GetExitCodeProcess(pi.hProcess, &mut code);
            }
            CloseHandle(pi.hProcess);
            CloseHandle(conin);
            CloseHandle(conout);
            if !job.is_null() {
                CloseHandle(job);
            }
            Ok(code as i32)
        }
    }

    /// Returns `Some(exit_code)` when the current process was started as the
    /// Wine ConPTY helper, otherwise `None`.
    pub fn run_if_requested() -> Option<i32> {
        let encoded = std::env::var(HELPER_ENV).ok()?;
        Some(match run_helper(&encoded) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("rsko: conpty helper: {err:#}");
                1
            }
        })
    }
}

#[cfg(windows)]
pub fn run_conpty_helper() -> Option<i32> {
    conpty_helper::run_if_requested()
}

// Minimal SIGHUP without pulling in the libc crate API surface everywhere.
#[cfg(unix)]
unsafe fn libc_kill(pid: i32, sig: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        kill(pid, sig);
    }
}

#[cfg(windows)]
fn find_in_path(exe: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(exe);
        if cand.is_file() {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

#[cfg(windows)]
fn default_windows_shell() -> (String, Vec<String>) {
    // Prefer PowerShell 7 (pwsh) when installed, then Windows PowerShell,
    // finally fall back to cmd.exe via COMSPEC.
    for name in ["pwsh.exe", "powershell.exe"] {
        if let Some(path) = find_in_path(name) {
            return (path, vec!["-NoLogo".to_string()]);
        }
    }
    if let Some(comspec) = std::env::var_os("COMSPEC").filter(|v| !v.is_empty()) {
        return (comspec.to_string_lossy().into_owned(), Vec::new());
    }
    ("cmd.exe".to_string(), Vec::new())
}

fn resolve_command(shell: &ShellConfig, cli_command: Option<&[String]>) -> (String, Vec<String>) {
    if let Some(cmd) = cli_command {
        if let Some((prog, rest)) = cmd.split_first() {
            return (prog.clone(), rest.to_vec());
        }
    }
    if let Some(prog) = shell.program.as_ref().filter(|p| !p.trim().is_empty()) {
        return (prog.clone(), shell.args.clone());
    }
    #[cfg(windows)]
    {
        let (prog, mut args) = default_windows_shell();
        args.extend(shell.args.iter().cloned());
        return (prog, args);
    }
    #[cfg(not(windows))]
    {
        let prog = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".to_string());
        (prog, shell.args.clone())
    }
}
