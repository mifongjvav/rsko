//! Live tab transfer between rsko windows (Unix only).
//!
//! A dragged-out tab is published as an offer file next to a one-shot Unix
//! listener. Another rsko window can claim it on pointer-enter; if nobody
//! claims it quickly, the source spawns a standalone rsko window and sends the
//! tab there. The PTY master fd travels via SCM_RIGHTS and the terminal
//! snapshot travels in the same connection.

use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{bail, Context, Result};

pub const DROP_WAIT: Duration = Duration::from_millis(280);
pub const OFFER_TTL: Duration = Duration::from_millis(1200);
const TAKEOFF_WAIT: Duration = Duration::from_secs(4);
const MAGIC: &[u8; 5] = b"RTAB2";

pub fn drop_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/rsko-{}", unsafe { libc::getuid() })));
    let dir = base.join("rsko-tabs");
    fs::create_dir_all(&dir).ok()?;
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    Some(dir)
}

fn cmsg_send(stream: &UnixStream, bytes: &[u8], fd: RawFd) -> Result<()> {
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut _,
        iov_len: bytes.len(),
    };
    let mut cmsg_buf = [0u8; 64];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut _;
    msg.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as _;
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        if cmsg.is_null() {
            bail!("CMSG_FIRSTHDR failed");
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg) as *mut RawFd, fd);
        let sent = libc::sendmsg(stream.as_raw_fd(), &msg, 0);
        if sent < 0 {
            return Err(std::io::Error::last_os_error()).context("sendmsg failed");
        }
        if sent as usize != bytes.len() {
            bail!("short sendmsg");
        }
    }
    Ok(())
}

fn cmsg_recv(stream: &UnixStream, buf: &mut [u8], fd_out: &mut Option<RawFd>) -> Result<usize> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut _,
        iov_len: buf.len(),
    };
    let mut cmsg_buf = [0u8; 64];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr() as *mut _;
    msg.msg_controllen = cmsg_buf.len();
    let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::Interrupted {
            return Ok(0);
        }
        return Err(e).context("recvmsg failed");
    }
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let fd = std::ptr::read_unaligned(libc::CMSG_DATA(cmsg) as *const RawFd);
                *fd_out = Some(fd);
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok(n as usize)
}

pub fn send_tab(
    stream: &mut UnixStream,
    snapshot: &[u8],
    fd: RawFd,
    pid: Option<u32>,
) -> Result<()> {
    let mut header = [0u8; 17];
    header[..5].copy_from_slice(MAGIC);
    header[5..13].copy_from_slice(&(snapshot.len() as u64).to_le_bytes());
    header[13..17].copy_from_slice(&pid.unwrap_or(u32::MAX).to_le_bytes());
    cmsg_send(stream, &header, fd)?;
    stream.write_all(snapshot)?;
    stream.flush()?;
    Ok(())
}

pub fn recv_tab(stream: &mut UnixStream) -> Result<(Vec<u8>, RawFd, Option<u32>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut header = Vec::with_capacity(17);
    let mut fd = None;
    while header.len() < 17 {
        let mut chunk = [0u8; 17];
        let want = 17 - header.len();
        let n = cmsg_recv(stream, &mut chunk[..want], &mut fd)?;
        if n == 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            bail!("transfer socket closed during header");
        }
        header.extend_from_slice(&chunk[..n]);
    }
    let fd = fd.context("transfer did not include a PTY fd")?;
    if &header[..5] != MAGIC {
        unsafe { libc::close(fd) };
        bail!("bad tab transfer magic");
    }
    let len = u64::from_le_bytes(header[5..13].try_into().unwrap()) as usize;
    if len > 256 * 1024 * 1024 {
        unsafe { libc::close(fd) };
        bail!("tab transfer payload too large");
    }
    let pid_raw = u32::from_le_bytes(header[13..17].try_into().unwrap());
    let pid = if pid_raw == u32::MAX {
        None
    } else {
        Some(pid_raw)
    };
    let mut data = vec![0u8; len];
    if let Err(e) = stream.read_exact(&mut data) {
        unsafe { libc::close(fd) };
        return Err(e).context("failed to read tab transfer payload");
    }
    Ok((data, fd, pid))
}

pub struct PendingDrop {
    pub tab_id: u64,
    pub listener: UnixListener,
    pub sock_path: PathBuf,
    pub offer_path: PathBuf,
    pub snapshot: Vec<u8>,
    pub master_fd: OwnedFd,
    pub pid: Option<u32>,
    pub started: Instant,
    pub tearing_off: bool,
    pub tearoff_deadline: Option<Instant>,
    pub child: Option<Child>,
}

impl PendingDrop {
    pub fn create(
        tab_id: u64,
        snapshot: Vec<u8>,
        master_fd: RawFd,
        pid: Option<u32>,
        seq: u64,
    ) -> Result<Self> {
        let dir = drop_dir().context("no runtime directory for tab transfer")?;
        let base = format!("drop-{}-{seq}", std::process::id());
        let sock_path = dir.join(format!("{base}.sock"));
        let offer_path = dir.join(format!("{base}.offer"));
        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)
            .with_context(|| format!("failed to bind {}", sock_path.display()))?;
        listener.set_nonblocking(true)?;
        let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));
        use std::os::unix::ffi::OsStrExt;
        fs::write(&offer_path, sock_path.as_os_str().as_bytes())
            .with_context(|| format!("failed to write offer {}", offer_path.display()))?;
        let _ = fs::set_permissions(&offer_path, fs::Permissions::from_mode(0o600));
        Ok(Self {
            tab_id,
            listener,
            sock_path,
            offer_path,
            snapshot,
            master_fd: unsafe { OwnedFd::from_raw_fd(master_fd) },
            pid,
            started: Instant::now(),
            tearing_off: false,
            tearoff_deadline: None,
            child: None,
        })
    }

    pub fn offer_ready(&self, now: Instant) -> bool {
        now.duration_since(self.started) >= DROP_WAIT
    }

    pub fn try_accept(&self) -> Option<UnixStream> {
        match self.listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                Some(stream)
            }
            Err(_) => None,
        }
    }

    pub fn send(&mut self, stream: &mut UnixStream) -> Result<()> {
        send_tab(stream, &self.snapshot, self.master_fd.as_raw_fd(), self.pid)
    }

    pub fn spawn_tearoff(&mut self, exe: &Path, config_path: &Path) -> Result<()> {
        let child = Command::new(exe)
            .arg("--import-tab")
            .arg(&self.sock_path)
            .arg("--config")
            .arg(config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to spawn tear-off rsko window")?;
        self.child = Some(child);
        self.tearing_off = true;
        self.tearoff_deadline = Some(Instant::now() + TAKEOFF_WAIT);
        Ok(())
    }

    pub fn tearoff_expired(&self, now: Instant) -> bool {
        self.tearoff_deadline.is_some_and(|d| now >= d)
    }

    pub fn cleanup_files(&self) {
        let _ = fs::remove_file(&self.offer_path);
        let _ = fs::remove_file(&self.sock_path);
    }
}

impl Drop for PendingDrop {
    fn drop(&mut self) {
        self.cleanup_files();
        if let Some(child) = self.child.as_mut() {
            let _ = child.try_wait();
        }
    }
}

pub fn receive_from(sock: &Path) -> Result<(Vec<u8>, RawFd, Option<u32>)> {
    let mut stream = UnixStream::connect(sock)
        .with_context(|| format!("failed to connect to {}", sock.display()))?;
    recv_tab(&mut stream)
}

pub fn close_fd(fd: RawFd) {
    if fd >= 0 {
        unsafe {
            libc::close(fd);
        }
    }
}

/// Claim a freshly published drop offer from another rsko window.
pub fn claim_pending_offer() -> Option<(Vec<u8>, RawFd, Option<u32>)> {
    let dir = drop_dir()?;
    let now = SystemTime::now();
    let mut entries: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&dir).ok()? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("offer") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        if age > Duration::from_millis(5_000) {
            let _ = fs::remove_file(&path);
            continue;
        }
        if age <= OFFER_TTL {
            entries.push((modified, path));
        }
    }
    entries.sort_by_key(|(t, _)| *t);
    entries.reverse();
    for (_, offer) in entries {
        let Ok(bytes) = fs::read(&offer) else {
            continue;
        };
        // Claim the offer atomically by removing it before connecting.
        if fs::remove_file(&offer).is_err() {
            continue;
        }
        let sock = PathBuf::from(std::ffi::OsString::from_vec(bytes));
        let Ok(mut stream) = UnixStream::connect(&sock) else {
            continue;
        };
        if let Ok((data, fd, pid)) = recv_tab(&mut stream) {
            return Some((data, fd, pid));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fd_and_payload_roundtrip() {
        let (mut a, mut b) = UnixStream::pair().expect("socketpair");
        let snapshot = b"terminal snapshot payload".to_vec();
        let mut pipe = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
        let read_fd = pipe[0];
        let write_fd = pipe[1];
        let snap2 = snapshot.clone();
        let writer = std::thread::spawn(move || {
            send_tab(&mut a, &snap2, read_fd, Some(4321)).expect("send tab");
            unsafe {
                libc::close(read_fd);
            }
        });
        let (data, fd, pid) = recv_tab(&mut b).expect("recv tab");
        assert_eq!(data, snapshot);
        assert_eq!(pid, Some(4321));
        let msg = b"live-pty-data";
        let wrote = unsafe { libc::write(write_fd, msg.as_ptr() as *const _, msg.len()) };
        assert_eq!(wrote as usize, msg.len());
        let mut buf = [0u8; 32];
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
        assert_eq!(&buf[..n as usize], msg);
        unsafe {
            libc::close(fd);
            libc::close(write_fd);
        }
        writer.join().unwrap();
    }
}
