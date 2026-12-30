#!/usr/bin/env python3
"""Serve the rsko browser build and bridge /ws to a local PTY shell.

Usage:
    python3 web/serve.py [port]

Build the wasm bundle first with ./web/build.sh, then run this script and open
http://localhost:8080/?pty=/ws for a real shell, or http://localhost:8080/
for the built-in demo shell. Only the Python standard library is required.

SPDX-License-Identifier: MPL-2.0
"""

import argparse
import base64
import ctypes
import fcntl
import hashlib
import json
import os
import pty
import select
import shutil
import signal
import struct
import sys
import termios
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlparse

WEB_DIR = Path(__file__).resolve().parent
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
RSKO_VERSION = "0.2.1"

def local_config_path():
    xdg = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
    user_cfg = Path(xdg) / "rsko" / "rsko.toml"
    if user_cfg.is_file():
        return user_cfg
    repo_cfg = WEB_DIR.parent / "rsko.toml"
    if repo_cfg.is_file():
        return repo_cfg
    return None


MIME = {
    ".html": "text/html; charset=utf-8",
    ".js": "text/javascript; charset=utf-8",
    ".mjs": "text/javascript; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".wasm": "application/wasm",
    ".json": "application/json",
    ".png": "image/png",
    ".svg": "image/svg+xml",
    ".ico": "image/x-icon",
}


def set_process_name(name):
    """Set the process name seen in /proc/<pid>/comm (used by terminal
    detectors such as fastfetch that walk the parent process chain)."""
    raw = name.encode("utf-8")[:15]
    try:
        libc = ctypes.CDLL(None)
        libc.prctl(15, ctypes.c_char_p(raw), 0, 0, 0)  # PR_SET_NAME
    except Exception:
        pass
    try:
        with open("/proc/self/comm", "w", encoding="utf-8") as f:
            f.write(name[:15])
    except OSError:
        pass


def ws_send(sock, opcode, payload):
    header = bytearray([0x80 | opcode])
    n = len(payload)
    if n < 126:
        header.append(n)
    elif n < 65536:
        header.append(126)
        header += struct.pack("!H", n)
    else:
        header.append(127)
        header += struct.pack("!Q", n)
    sock.sendall(bytes(header) + payload)


def ws_parse(buf):
    """Pop one complete client frame from buf, or return None if incomplete."""
    if len(buf) < 2:
        return None
    b0, b1 = buf[0], buf[1]
    fin = bool(b0 & 0x80)
    opcode = b0 & 0x0F
    masked = bool(b1 & 0x80)
    length = b1 & 0x7F
    pos = 2
    if length == 126:
        if len(buf) < 4:
            return None
        length = struct.unpack("!H", bytes(buf[2:4]))[0]
        pos = 4
    elif length == 127:
        if len(buf) < 10:
            return None
        length = struct.unpack("!Q", bytes(buf[2:10]))[0]
        pos = 10
    mask = b""
    if masked:
        if len(buf) < pos + 4:
            return None
        mask = bytes(buf[pos:pos + 4])
        pos += 4
    if len(buf) < pos + length:
        return None
    payload = bytearray(buf[pos:pos + length])
    del buf[:pos + length]
    if masked:
        for i in range(length):
            payload[i] ^= mask[i & 3]
    return fin, opcode, bytes(payload)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    shell = os.environ.get("SHELL") or shutil.which("bash") or "/bin/sh"

    def log_message(self, fmt, *args):
        super().log_message(fmt, *args)

    def do_GET(self):
        path = urlparse(self.path).path
        upgrade = (self.headers.get("Upgrade") or "").lower()
        if path == "/ws" and upgrade == "websocket":
            self.handle_ws()
        elif path == "/rsko.toml":
            self.serve_config()
        else:
            self.serve_static(path)

    def send_bytes(self, data, ctype):
        try:
            self.send_response(200)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def serve_config(self):
        cfg = local_config_path()
        if cfg is None:
            self.send_error(404)
            return
        try:
            data = cfg.read_bytes()
        except OSError:
            self.send_error(404)
            return
        self.send_bytes(data, "text/plain; charset=utf-8")

    def serve_static(self, path):
        if path == "/":
            path = "/index.html"
        rel = unquote(path).lstrip("/")
        target = (WEB_DIR / rel).resolve()
        try:
            target.relative_to(WEB_DIR)
        except ValueError:
            self.send_error(403)
            return
        if target.is_dir():
            target = target / "index.html"
        if not target.is_file():
            self.send_error(404)
            return
        data = target.read_bytes()
        ctype = MIME.get(target.suffix.lower(), "application/octet-stream")
        self.send_bytes(data, ctype)

    def handle_ws(self):
        key = self.headers.get("Sec-WebSocket-Key")
        if not key:
            self.send_error(400)
            return
        accept = base64.b64encode(
            hashlib.sha1((key + WS_GUID).encode()).digest()
        ).decode()
        self.connection.sendall(
            b"HTTP/1.1 101 Switching Protocols\r\n"
            b"Upgrade: websocket\r\n"
            b"Connection: Upgrade\r\n"
            + f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode()
        )
        self.close_connection = True
        self.wfile.flush()
        bridge_pty(self.connection, self.shell)


def bridge_pty(sock, shell):
    pid, master_fd = pty.fork()
    if pid == 0:
        os.environ["TERM"] = "xterm-256color"
        os.environ["COLORTERM"] = "truecolor"
        os.environ["TERM_PROGRAM"] = "rsko-wasm"
        os.environ["TERM_PROGRAM_VERSION"] = RSKO_VERSION
        version_parts = RSKO_VERSION.split(".")
        os.environ["TERM_PROGRAM_VERSION_MAJOR"] = version_parts[0]
        os.environ["TERM_PROGRAM_VERSION_MINOR"] = (
            version_parts[1] if len(version_parts) > 1 else "0"
        )
        try:
            os.chdir(os.path.expanduser("~"))
        except OSError:
            pass
        try:
            os.execvp(shell, [shell])
        except OSError:
            os._exit(127)

    buf = bytearray()
    frag_opcode = None
    frag_data = bytearray()
    try:
        while True:
            while True:
                frame = ws_parse(buf)
                if frame is None:
                    break
                fin, opcode, payload = frame
                if opcode == 0x8:  # close
                    try:
                        ws_send(sock, 0x8, payload[:2] if len(payload) >= 2 else b"")
                    except OSError:
                        pass
                    return
                if opcode == 0x9:  # ping
                    ws_send(sock, 0xA, payload)
                    continue
                if opcode == 0xA:  # pong
                    continue
                if opcode in (0x1, 0x2):
                    if not fin:
                        frag_opcode = opcode
                        frag_data = bytearray(payload)
                        continue
                    message_opcode, message = opcode, payload
                elif opcode == 0x0:
                    if frag_opcode is None:
                        continue
                    frag_data += payload
                    if not fin:
                        continue
                    message_opcode, message = frag_opcode, bytes(frag_data)
                    frag_opcode = None
                    frag_data.clear()
                else:
                    continue
                if message_opcode == 0x2:
                    if message:
                        os.write(master_fd, message)
                elif message_opcode == 0x1:
                    try:
                        msg = json.loads(message.decode("utf-8"))
                    except (ValueError, UnicodeDecodeError):
                        continue
                    if msg.get("type") == "resize":
                        try:
                            cols = max(1, min(int(msg.get("cols", 80)), 2000))
                            rows = max(1, min(int(msg.get("rows", 24)), 1000))
                        except (TypeError, ValueError):
                            continue
                        fcntl.ioctl(
                            master_fd,
                            termios.TIOCSWINSZ,
                            struct.pack("HHHH", rows, cols, 0, 0),
                        )

            r, _, _ = select.select([master_fd, sock], [], [], 0.5)
            if master_fd in r:
                try:
                    data = os.read(master_fd, 65536)
                except OSError:
                    data = b""
                if not data:
                    try:
                        ws_send(sock, 0x8, b"")
                    except OSError:
                        pass
                    return
                ws_send(sock, 0x2, data)
            if sock in r:
                try:
                    chunk = sock.recv(65536)
                except OSError:
                    chunk = b""
                if not chunk:
                    return
                buf += chunk
    except (BrokenPipeError, ConnectionResetError, OSError):
        return
    finally:
        try:
            os.close(master_fd)
        except OSError:
            pass
        try:
            waited, _ = os.waitpid(pid, os.WNOHANG)
            if waited == 0:
                os.kill(pid, signal.SIGHUP)
                os.waitpid(pid, 0)
        except OSError:
            pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", nargs="?", type=int, default=8080)
    parser.add_argument("--bind", default="127.0.0.1")
    args = parser.parse_args()
    set_process_name("rsko-wasm")
    server = ThreadingHTTPServer((args.bind, args.port), Handler)
    server.daemon_threads = True
    print(f"Serving {WEB_DIR} on http://localhost:{args.port}/")
    print(f"  demo shell: http://localhost:{args.port}/")
    print(f"  real shell: http://localhost:{args.port}/?pty=/ws")
    sys.stdout.flush()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
