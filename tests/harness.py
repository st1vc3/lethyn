"""A fake Kitty terminal for end-to-end tests.

Runs the real `lethyn` (main loop, terminal setup, input parsing, rendering) in a pseudo-terminal,
answers its capability queries the way kitty does, receives its graphics (shared memory or the
inline fallback), and keeps an emulated screen (pyte) of the text it draws. Tests drive it with
real key and mouse byte sequences, resize it, and read the screen back. No window, no focus.
"""

from __future__ import annotations

import base64
import contextlib
import fcntl
import os
import re
import struct
import subprocess
import sys
import termios
import threading
import time
import zlib
from multiprocessing import shared_memory
from pathlib import Path

import numpy as np
import pyte

ROOT = Path(__file__).resolve().parent.parent
_APC = re.compile(rb"\x1b_G([^;\x1b]*)(?:;([^\x1b]*))?\x1b\\")
_MODS = {"shift": 1, "alt": 2, "ctrl": 4, "super": 8}
_LETTERS = {"up": "A", "down": "B", "right": "C", "left": "D", "home": "H", "end": "F"}
_TILDE = {"delete": 3, "pageup": 5, "pagedown": 6, "f5": 15, "f6": 17}
_CODEPOINT = {"enter": 13, "tab": 9, "backspace": 127, "esc": 27, "space": 32}


def encode_key(name: str) -> bytes:
    """The bytes kitty sends for a key (legacy encoding where kitty uses it, CSI u otherwise)."""
    if len(name) == 1:
        return name.encode()
    *mods, key = name.split("+") if name != "+" else ["+"]
    if key == "" and name.endswith("+"):  # e.g. "ctrl++"
        key = "+"
    m = 1 + sum(_MODS[x] for x in mods)
    if key in _LETTERS:
        return f"\x1b[1;{m}{_LETTERS[key]}".encode() if m > 1 else f"\x1b[{_LETTERS[key]}".encode()
    if key in _TILDE:
        return f"\x1b[{_TILDE[key]};{m}~".encode() if m > 1 else f"\x1b[{_TILDE[key]}~".encode()
    if key == "f1":
        return b"\x1bOP"
    if key == "f2":
        return b"\x1bOQ"
    if m == 1 and key in ("enter", "tab", "backspace"):
        return {"enter": b"\r", "tab": b"\t", "backspace": b"\x7f"}[key]
    if name == "shift+tab":
        return b"\x1b[Z"
    cp = _CODEPOINT.get(key, ord(key) if len(key) == 1 else None)
    if cp is None:
        raise ValueError(f"unknown key {name!r}")
    return f"\x1b[{cp};{m}u".encode() if m > 1 else f"\x1b[{cp}u".encode()


def encode_release(press: bytes) -> bytes | None:
    """The release of a key whose press `encode_key` gives, as kitty sends it with key event
    reporting on (flag 2). Keys sent as plain text or legacy bytes have no release."""
    m = re.fullmatch(rb"\x1b\[([\d;]*)([u~ABCDHF])", press)
    if not m:
        return None
    body = m[1] or b"1"
    return b"\x1b[" + (body + b":3" if b";" in body else body + b";1:3") + m[2]


class FakeKitty:
    def __init__(self, args: list[str], *, cols: int = 120, rows: int = 40, cell: tuple[int, int] = (10, 20),
                 shm: bool = True, pixel_mouse: bool = True, key_events: bool = True,
                 env: dict[str, str] | None = None) -> None:
        self.cols, self.rows = cols, rows
        self.cw, self.ch = cell
        self.shm_ok, self.pixel_mouse = shm, pixel_mouse
        self.key_events = key_events  # report key repeat and release (kitty keyboard flag 2), as kitty does
        self.overlay_image: np.ndarray | None = None  # the cheatsheet (image 7803), while it is shown
        self.screen = pyte.Screen(cols, rows)
        self.stream = pyte.ByteStream(self.screen)
        self.lock = threading.Lock()
        self.raw = bytearray()  # everything the app wrote
        self.images: list[tuple[dict[str, str], np.ndarray]] = []  # (placement keys, RGBA)
        self.frames = 0
        self.transports: set[str] = set()
        self.last_output = time.monotonic()
        self._pending = b""
        self._chunks: list[bytes] = []
        self._chunk_keys: dict[str, str] = {}
        self.exit_status: int | None = None

        # The app gets the pty as its controlling terminal (so resizes deliver SIGWINCH). That is
        # done by a tiny launcher after exec: fork()ing this multi-threaded process directly
        # (pty.fork) can deadlock the child.
        fd, slave = os.openpty()
        self.fd = fd
        self._set_size(fd)
        launcher = (
            "import os, sys, fcntl, termios; os.setsid(); fcntl.ioctl(0, termios.TIOCSCTTY, 0); "
            "os.execv(sys.executable, [sys.executable, '-m', 'lethyn', *sys.argv[1:]])"
        )
        self.proc = subprocess.Popen(
            [sys.executable, "-c", launcher, *args], stdin=slave, stdout=slave, stderr=slave, cwd=ROOT,
            env={**os.environ, "PYTHONPATH": str(ROOT), "TERM": "xterm-kitty", **(env or {})}, close_fds=True,
        )
        os.close(slave)
        self.pid = self.proc.pid
        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    # --- terminal side -----------------------------------------------------------------
    def _set_size(self, fd: int) -> None:
        fcntl.ioctl(fd, termios.TIOCSWINSZ,
                    struct.pack("HHHH", self.rows, self.cols, self.cols * self.cw, self.rows * self.ch))

    def _read_loop(self) -> None:
        while True:
            try:
                data = os.read(self.fd, 1 << 16)
            except OSError:
                break
            if not data:
                break
            with self.lock:
                self.raw += data
                self.last_output = time.monotonic()
                self._process(self._pending + data)

    def _reply(self, data: bytes) -> None:
        os.write(self.fd, data)

    def _process(self, buf: bytes) -> None:
        # Hold back an unfinished graphics command until the rest arrives.
        start = buf.rfind(b"\x1b_")
        if start >= 0 and buf.find(b"\x1b\\", start) < 0:
            buf, self._pending = buf[:start], buf[start:]
        else:
            self._pending = b""
        pos = 0
        for m in _APC.finditer(buf):
            self._text(buf[pos : m.start()])
            self._graphics(m[1].decode(), m[2] or b"")
            pos = m.end()
        self._text(buf[pos:])

    def _text(self, data: bytes) -> None:
        if not data:
            return
        if b"\x1b[14t" in data:
            self._reply(f"\x1b[4;{self.rows * self.ch};{self.cols * self.cw}t".encode())
        if b"\x1b[?1016$p" in data:
            self._reply(f"\x1b[?1016;{1 if self.pixel_mouse else 0}$y".encode())
        if b"\x1b[?u" in data and self.key_events:
            self._reply(b"\x1b[?3u")  # kitty keyboard flags: disambiguate + report event types
        if b"\x1b[c" in data:
            self._reply(b"\x1b[?62;22c")  # primary device attributes ends every query
        self.stream.feed(data)

    def _graphics(self, keys_s: str, payload: bytes) -> None:
        keys = dict(kv.split("=", 1) for kv in keys_s.split(",") if "=" in kv)
        if keys.get("a") == "d":
            if keys.get("i") == "7803":
                self.overlay_image = None
            return
        if keys.get("a") == "q":
            ok = keys.get("t") != "s" or self.shm_ok
            if keys.get("t") == "s":
                self._unlink(base64.b64decode(payload).decode())
            self._reply(f"\x1b_Gi={keys['i']};{'OK' if ok else 'ENOTSUP'}\x1b\\".encode())
            return
        if keys.get("a") == "T" and keys.get("t") == "s":
            name = base64.b64decode(payload).decode()
            w, h = int(keys["s"]), int(keys["v"])
            mem = shared_memory.SharedMemory(name.lstrip("/"), track=False)
            rgba = np.ndarray((h, w, 4), np.uint8, mem.buf[: w * h * 4]).copy()
            mem.close()
            self._unlink(name)
            self._image(keys, rgba, "shm")
        elif keys.get("a") == "T" or (self._chunks and "m" in keys):
            if keys.get("a") == "T":
                self._chunks, self._chunk_keys = [], keys
            self._chunks.append(payload)
            if keys.get("m") == "0":
                k = self._chunk_keys
                raw = zlib.decompress(base64.b64decode(b"".join(self._chunks)))
                rgba = np.frombuffer(raw, np.uint8).reshape(int(k["v"]), int(k["s"]), 4)
                self._chunks = []
                self._image(k, rgba, "direct")

    def _image(self, keys: dict[str, str], rgba: np.ndarray, transport: str) -> None:
        if keys.get("i") == "7803":
            self.overlay_keys, self.overlay_image = keys, rgba
            return
        self.images = [(keys, rgba)]  # keep only the latest frame
        self.frames += 1
        self.transports.add(transport)

    @staticmethod
    def _unlink(name: str) -> None:
        try:
            mem = shared_memory.SharedMemory(name.lstrip("/"), track=False)
            mem.close()
            mem.unlink()
        except FileNotFoundError:
            pass

    # --- driving -------------------------------------------------------------------------
    def send(self, data: bytes) -> None:
        os.write(self.fd, data)

    def key(self, *names: str, delay: float = 0.02) -> None:
        """Tap keys: press, and (with key event reporting) release."""
        for n in names:
            press = encode_key(n)
            self.send(press)
            if self.key_events and (release := encode_release(press)):
                self.send(release)
            time.sleep(delay)

    def key_down(self, name: str) -> None:
        """Press a key without letting go (see key_up)."""
        self.send(encode_key(name))

    def key_up(self, name: str) -> None:
        self.send(encode_release(encode_key(name)))

    def overlay(self) -> np.ndarray | None:
        with self.lock:
            return self.overlay_image

    def underlined(self, col: int, row: int) -> bool:
        with self.lock:
            return self.screen.buffer[row][col].underscore

    def type(self, text: str) -> None:
        for ch in text:
            self.send(ch.encode())
            time.sleep(0.005)

    def paste(self, text: str) -> None:
        self.send(b"\x1b[200~" + text.encode() + b"\x1b[201~")

    def _xy(self, col: float, row: float) -> tuple[int, int]:
        if self.pixel_mouse:
            return round(col * self.cw + self.cw / 2) + 1, round(row * self.ch + self.ch / 2) + 1
        return int(col) + 1, int(row) + 1

    def mouse(self, col: float, row: float, action: str = "click", button: int = 0, ctrl: bool = False,
              shift: bool = False, px: tuple[int, int] | None = None) -> None:
        """action: click | press | release | move | drag | wheelup | wheeldown"""
        x, y = (px[0] + 1, px[1] + 1) if px else self._xy(col, row)
        mods = (4 if shift else 0) + (16 if ctrl else 0)
        seq = {
            "press": [(button | mods, "M")], "release": [(button | mods, "m")],
            "click": [(button | mods, "M"), (button | mods, "m")],
            "move": [(35 | mods, "M")], "drag": [(button | 32 | mods, "M")],
            "wheelup": [(64 | mods, "M")], "wheeldown": [(65 | mods, "M")],
        }[action]
        for b, final in seq:
            self.send(f"\x1b[<{b};{x};{y}{final}".encode())
            time.sleep(0.02)

    def resize(self, cols: int, rows: int) -> None:
        with self.lock:
            self.cols, self.rows = cols, rows
            self.screen.resize(rows, cols)
        self._set_size(self.fd)  # the kernel sends SIGWINCH to the app

    # --- reading -------------------------------------------------------------------------
    def lines(self) -> list[str]:
        with self.lock:
            return list(self.screen.display)

    def text(self) -> str:
        return "\n".join(self.lines())

    def status(self) -> str:
        return self.lines()[-1]

    def cursor(self) -> tuple[int, int]:
        with self.lock:
            return self.screen.cursor.x, self.screen.cursor.y

    def cell(self, col: int, row: int) -> pyte.screens.Char:
        with self.lock:
            return self.screen.buffer[row][col]

    def image(self) -> tuple[dict[str, str], np.ndarray]:
        with self.lock:
            return self.images[-1]

    def wait_for(self, check, timeout: float = 5.0, what: str = "") -> None:  # noqa: ANN001
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if check():
                return
            if self.exit_status is None and self.proc.poll() is not None:
                raise AssertionError(f"app exited while waiting for {what or check}\n{self.text()}")
            time.sleep(0.02)
        raise AssertionError(f"timed out waiting for {what or check}\n--- screen ---\n{self.text()}")

    def wait_text(self, needle: str, timeout: float = 5.0) -> None:
        self.wait_for(lambda: needle in self.text(), timeout, repr(needle))

    def settle(self, quiet: float = 0.4, timeout: float = 15.0) -> None:
        """Wait until the app stops drawing (animations finished)."""
        self.wait_for(lambda: time.monotonic() - self.last_output > quiet, timeout, "the app to go idle")

    def quit(self, timeout: float = 5.0) -> int:
        self.key("ctrl+q")
        try:
            self.exit_status = self.proc.wait(timeout)
        except subprocess.TimeoutExpired:
            raise AssertionError("app did not quit") from None
        return self.exit_status

    def close(self) -> None:
        """Quit the way a user would (ctrl+q saves and restores the terminal); kill if stuck."""
        if self.proc.poll() is None:
            with contextlib.suppress(OSError):
                self.key("esc", "esc", "ctrl+q")  # close any popup first
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        with contextlib.suppress(OSError):
            os.close(self.fd)
