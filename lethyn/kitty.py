"""Terminal plumbing: raw mode, pixel-precise mouse input, and the Kitty graphics protocol.

Frames are sent as raw RGBA. Two transports:
  * shm    - POSIX shared memory (t=s). Near zero-copy, local terminals only. Preferred.
  * direct - zlib-compressed, base64 inline (t=d, o=z). Works over SSH, but much slower.
Frames are double-buffered across two image ids inside a synchronized-update block, so
replacing an image never flickers.
"""

from __future__ import annotations

import base64
import contextlib
import fcntl
import os
import re
import select
import struct
import sys
import termios
import tty
import zlib
from dataclasses import dataclass
from multiprocessing import shared_memory

import numpy as np

CSI = b"\x1b["


def apc(keys: str, payload: bytes = b"") -> bytes:
    return b"\x1b_G" + keys.encode() + (b";" + payload if payload else b"") + b"\x1b\\"


@dataclass
class TermSize:
    cols: int
    rows: int
    width: int  # pixels
    height: int

    @property
    def cell_w(self) -> float:
        return self.width / max(1, self.cols)

    @property
    def cell_h(self) -> float:
        return self.height / max(1, self.rows)


class Terminal:
    MOUSE_ON = CSI + b"?1003h" + CSI + b"?1006h" + CSI + b"?1016h"  # any-motion, SGR, SGR-pixels
    MOUSE_OFF = CSI + b"?1016l" + CSI + b"?1006l" + CSI + b"?1003l"
    # alt screen, hide cursor, no autowrap, bracketed paste, kitty keyboard "disambiguate" and
    # "report event types" (flags 1 + 2: key repeat and release, so a held Esc can be told apart)
    ENTER = CSI + b"?1049h" + CSI + b"?25l" + CSI + b"?7l" + CSI + b"?2004h" + CSI + b">3u" + CSI + b"2J"
    LEAVE = CSI + b"<u" + CSI + b"?2004l" + CSI + b"?7h" + CSI + b"0 q" + CSI + b"?25h" + CSI + b"?1049l"

    def __init__(self) -> None:
        self.fd_in = sys.stdin.fileno()
        self.fd_out = sys.stdout.fileno()
        self._saved: list | None = None

    def __enter__(self) -> Terminal:
        self._saved = termios.tcgetattr(self.fd_in)
        tty.setraw(self.fd_in)
        self.write(self.ENTER)
        return self

    def __exit__(self, *exc: object) -> None:
        self.write(apc("a=d,d=A,q=2") + self.MOUSE_OFF + self.LEAVE)
        if self._saved is not None:
            termios.tcsetattr(self.fd_in, termios.TCSADRAIN, self._saved)

    def mouse(self, on: bool) -> None:
        self.write(self.MOUSE_ON if on else self.MOUSE_OFF)

    def write(self, data: bytes) -> None:
        view = memoryview(data)
        while view:
            n = os.write(self.fd_out, view)
            view = view[n:]

    def read(self, timeout: float | None, extra_fds: tuple[int, ...] = ()) -> tuple[bytes, list[int]]:
        ready, _, _ = select.select([self.fd_in, *extra_fds], [], [], timeout)
        data = os.read(self.fd_in, 1 << 16) if self.fd_in in ready else b""
        return data, [fd for fd in ready if fd != self.fd_in]

    def size(self) -> TermSize:
        buf = fcntl.ioctl(self.fd_out, termios.TIOCGWINSZ, b"\0" * 8)
        rows, cols, width, height = struct.unpack("HHHH", buf)
        return TermSize(cols, rows, width, height)

    def query(self, request: bytes, timeout: float = 1.0) -> bytes:
        """Send `request` followed by a Primary Device Attributes query and collect replies
        until the DA answer arrives (every terminal answers DA, so this never hangs)."""
        self.write(request + CSI + b"c")
        out = b""
        while not re.search(rb"\x1b\[\?[\d;]*c", out):
            data, _ = self.read(timeout)
            if not data:
                break
            out += data
        return out


@dataclass
class Capabilities:
    graphics: bool
    shm: bool
    pixel_size: tuple[int, int] | None  # from CSI 14 t, if TIOCGWINSZ lacks pixels
    pixel_mouse: bool  # SGR-Pixels (mode 1016) reported as supported via DECRQM
    key_events: bool = False  # the terminal reports key repeat and release (kitty keyboard flag 2)


def probe(term: Terminal) -> Capabilities:
    shm = shared_memory.SharedMemory(create=True, size=3, track=False)
    shm.buf[:3] = b"\0\0\0"
    try:
        reply = term.query(
            apc("i=31,s=1,v=1,a=q,t=d,f=24", base64.b64encode(b"\0\0\0"))
            + apc("i=32,s=1,v=1,a=q,t=s,f=24,S=3", base64.b64encode(f"/{shm.name}".encode()))
            + CSI + b"14t"
            + CSI + b"?1016$p"
            + CSI + b"?u"
        )
    finally:
        shm.close()
        with contextlib.suppress(FileNotFoundError):
            shm.unlink()  # normally the terminal already unlinked it, as the protocol says it should
    status = dict(re.findall(rb"\x1b_Gi=(\d+)[^;]*;([^\x1b]*)\x1b\\", reply))
    px = re.search(rb"\x1b\[4;(\d+);(\d+)t", reply)
    flags = re.search(rb"\x1b\[\?(\d+)u", reply)
    return Capabilities(
        graphics=status.get(b"31") == b"OK",
        shm=status.get(b"32") == b"OK",
        pixel_size=(int(px.group(2)), int(px.group(1))) if px else None,
        pixel_mouse=bool(re.search(rb"\x1b\[\?1016;[123]\$y", reply)),
        key_events=bool(flags) and int(flags.group(1)) & 2 != 0,
    )


class KittyCanvas:
    """Shows RGBA frames as a Kitty image placed at a cell rectangle. Callers wrap the bytes
    of a frame (plus anything else drawn with it) in a synchronized update."""

    IDS = (7801, 7802)
    OVERLAY_ID = 7803  # the cheatsheet, above the text and the graph

    def __init__(self, transport: str) -> None:
        self.transport = transport
        self._slot = 0

    def frame(self, rgba: np.ndarray, col: int, row: int, cols: int, rows: int) -> bytes:
        h, w = rgba.shape[:2]
        new, old = self.IDS[self._slot], self.IDS[1 - self._slot]
        self._slot ^= 1
        keys = f"a=T,f=32,s={w},v={h},i={new},p=1,c={cols},r={rows},C=1,q=2"
        out = CSI + f"{row + 1};{col + 1}H".encode() + self._transmit(keys, rgba)
        return out + apc(f"a=d,d=I,i={old},q=2")

    def overlay(self, rgba: np.ndarray, cols: int, rows: int) -> bytes:
        """Show `rgba` over the whole window, above text and graph (z=1), replacing any earlier one."""
        h, w = rgba.shape[:2]
        keys = f"a=T,f=32,s={w},v={h},i={self.OVERLAY_ID},p=1,c={cols},r={rows},z=1,C=1,q=2"
        return CSI + b"1;1H" + self._transmit(keys, rgba)

    def remove_overlay(self) -> bytes:
        return apc(f"a=d,d=I,i={self.OVERLAY_ID},q=2")

    def _transmit(self, keys: str, rgba: np.ndarray) -> bytes:
        """The image data for a transmit-and-place command with `keys`."""
        out = b""
        if self.transport == "shm":
            shm = shared_memory.SharedMemory(create=True, size=rgba.nbytes, track=False)
            np.ndarray(rgba.shape, np.uint8, shm.buf)[:] = rgba
            name = f"/{shm.name}".encode()
            shm.close()  # the terminal unlinks it after reading
            out += apc(f"{keys},t=s,S={rgba.nbytes}", base64.b64encode(name))
        else:
            data = base64.b64encode(zlib.compress(rgba.data, 1))
            chunks = [data[i : i + 4096] for i in range(0, len(data), 4096)] or [b""]
            for k, chunk in enumerate(chunks):
                more = int(k < len(chunks) - 1)
                head = f"{keys},t=d,o=z,m={more}" if k == 0 else f"m={more},q=2"
                out += apc(head, chunk)
        return out


# --- input ---------------------------------------------------------------------------------
# Keys are strings: a single character for text ("a", "é"), otherwise a name with modifier
# prefixes in the order ctrl+alt+shift+super, e.g. "enter", "ctrl+s", "alt+shift+left".

_MOUSE = re.compile(rb"\x1b\[<(\d+);(-?\d+);(-?\d+)([Mm])")
_CSI = re.compile(rb"\x1b\[([<=>?]?)([\d;:]*)([ -/]*)([@-~])")
_SS3 = re.compile(rb"\x1bO([A-Z])")
_STRING = re.compile(rb"\x1b[_P\]X^].*?(?:\x1b\\|\x07)", re.S)  # APC/DCS/OSC replies
_PARTIAL = re.compile(rb"\x1b(\[[<=>?]?[\d;:]*[ -/]*|O|[_P\]X^].*)?", re.S)
PASTE_START, PASTE_END = b"\x1b[200~", b"\x1b[201~"

_LETTER_KEYS = {"A": "up", "B": "down", "C": "right", "D": "left", "H": "home", "F": "end",
                "P": "f1", "Q": "f2", "R": "f3", "S": "f4", "Z": "shift+tab"}
_TILDE_KEYS = {1: "home", 7: "home", 4: "end", 8: "end", 2: "insert", 3: "delete", 5: "pageup",
               6: "pagedown", 15: "f5", 17: "f6", 18: "f7", 19: "f8", 20: "f9", 21: "f10", 23: "f11", 24: "f12"}
_CODEPOINT_KEYS = {13: "enter", 9: "tab", 127: "backspace", 8: "backspace", 27: "esc", 32: "space",
                   57399: "0", 57414: "enter"}
_CTRL_BYTES = {0x0D: "enter", 0x0A: "enter", 0x09: "tab", 0x7F: "backspace", 0x08: "ctrl+backspace",
               0x00: "ctrl+space", 0x1C: "ctrl+\\", 0x1D: "ctrl+]", 0x1E: "ctrl+^", 0x1F: "ctrl+/"}


@dataclass
class Mouse:
    x: int
    y: int
    button: int  # 0 left, 1 middle, 2 right, 3 none, 8 back, 9 forward
    press: bool  # False for release
    motion: bool
    wheel: int  # +1 up, -1 down, 0 none
    shift: bool = False
    alt: bool = False
    ctrl: bool = False
    leave: bool = False  # the pointer left the window (kitty reports this in SGR-pixel mode)


@dataclass
class Paste:
    text: str


@dataclass
class Repeat:
    """A key held down (terminals with key event reporting only)."""

    key: str


@dataclass
class Release:
    """A key let go (terminals with key event reporting only; not for plain text keys)."""

    key: str


def _mods(n: int) -> str:
    n = max(0, n - 1)
    return "".join(p for bit, p in ((4, "ctrl+"), (2, "alt+"), (1, "shift+"), (8, "super+")) if n & bit)


def _codepoint_key(cp: int, mods: int) -> str:
    if cp == 32 and _mods(mods) in ("", "shift+"):
        return " "
    name = _CODEPOINT_KEYS.get(cp) or (chr(cp) if cp > 32 else "")
    if not name:
        return ""
    prefix = _mods(mods)
    if prefix in ("", "shift+") and len(name) == 1:
        return name.upper() if prefix else name  # plain text
    return prefix + name


def _csi_key(m: re.Match) -> str | Repeat | Release:
    """A CSI key sequence as an event. The kitty keyboard protocol puts the event type after the
    modifiers: `CSI 27;1:3u` is Esc released, `:2` a repeat."""
    name = _csi_key_name(m)
    params = m[2].decode().split(";")
    event = params[1].split(":")[1] if len(params) > 1 and ":" in params[1] else "1"
    if not m[1] and event == "2":
        return Repeat(name)
    if not m[1] and event == "3":
        return Release(name)
    return name


def _csi_key_name(m: re.Match) -> str:
    private, params, final = m[1], m[2].decode(), m[4].decode()
    if private:
        return ""  # replies to our queries (DA, DECRQM, kitty keyboard flags)
    nums = [int(p.split(":")[0]) if p.split(":")[0] else 1 for p in params.split(";")] if params else []
    mods = nums[1] if len(nums) > 1 else 1
    if final == "u" and nums:
        return _codepoint_key(nums[0], mods)
    if final == "~" and nums:
        name = _TILDE_KEYS.get(nums[0], "")
        return _mods(mods) + name if name else ""
    if final in _LETTER_KEYS:
        name = _LETTER_KEYS[final]
        return name if "+" in name else _mods(mods) + name
    return ""


Event = Mouse | Paste | Repeat | Release | str


def _utf8_len(b: int) -> int:
    return 1 if b < 0x80 else 2 if b >> 5 == 0b110 else 3 if b >> 4 == 0b1110 else 4 if b >> 3 == 0b11110 else 1

# Bits of the SGR mouse button code, as kitty's mouse.c encodes them.
_MOTION, _SCROLL, _EXTRA_BUTTON, _LEAVE = 1 << 5, 1 << 6, 1 << 7, 1 << 8


def parse_input(buf: bytes) -> tuple[list[Event], bytes]:
    """Split raw input into keys, mouse events and pastes; returns unconsumed trailing bytes."""
    events: list[Event] = []
    i, n = 0, len(buf)
    while i < n:
        b = buf[i]
        if b == 0x1B:
            if buf.startswith(PASTE_START, i):
                end = buf.find(PASTE_END, i)
                if end < 0:
                    break  # wait for the rest of the paste
                text = buf[i + len(PASTE_START) : end].decode("utf-8", "replace")
                events.append(Paste(text.replace("\r\n", "\n").replace("\r", "\n")))
                i = end + len(PASTE_END)
            elif m := _MOUSE.match(buf, i):
                cb, x, y = int(m[1]), int(m[2]) - 1, int(m[3]) - 1
                wheel = {0: 1, 1: -1}.get(cb & 3, 0) if cb & _SCROLL else 0
                i = m.end()
                if cb & _SCROLL and not wheel:
                    continue  # horizontal scroll
                leave = bool(cb & _LEAVE)  # kitty: the pointer left the window, not a button
                button = 3 if leave else (cb & 3) + (8 if cb & _EXTRA_BUTTON else 0)  # 8/9 = back/forward
                events.append(Mouse(x, y, button, m[4] == b"M", bool(cb & _MOTION), wheel,
                                    bool(cb & 4), bool(cb & 8), bool(cb & 16), leave))
            elif m := _CSI.match(buf, i):
                events.append(_csi_key(m))
                i = m.end()
            elif m := _SS3.match(buf, i):
                events.append(_LETTER_KEYS.get(m[1].decode(), ""))
                i = m.end()
            elif m := _STRING.match(buf, i):
                i = m.end()
            elif n - i > 1 and _PARTIAL.fullmatch(buf, i):
                break  # incomplete escape sequence; wait for more bytes
            elif i + 1 < n and buf[i + 1] != 0x1B:
                # ESC + key = alt+key (legacy encoding)
                size = _utf8_len(buf[i + 1])
                if i + 1 + size > n:
                    break  # alt + an incomplete UTF-8 character
                rest, _ = parse_input(buf[i + 1 : i + 1 + size])
                key = rest[0] if rest and isinstance(rest[0], str) else ""
                events.append("alt+" + key.lower() if key and "+" not in key else ("alt+" + key if key else "esc"))
                i += 1 + size
            else:
                events.append("esc")
                i += 1
        elif b < 0x20 or b == 0x7F:
            events.append(_CTRL_BYTES.get(b) or "ctrl+" + chr(b + 96))
            i += 1
        else:
            size = _utf8_len(b)
            if i + size > n:
                break  # incomplete UTF-8 character
            events.append(buf[i : i + size].decode("utf-8", "replace"))
            i += size
    return [e for e in events if e != "" and not (isinstance(e, Repeat | Release) and not e.key)], buf[i:]


def osc52_copy(text: str) -> bytes:
    """Put text on the system clipboard (kitty allows writes by default)."""
    return b"\x1b]52;c;" + base64.b64encode(text.encode()) + b"\x1b\\"
