"""Text editing core: a line buffer with cursor, selection, undo/redo and soft-wrap layout.

Positions are (line, column) with the column counted in characters. Layout helpers measure
terminal cells (wide CJK/emoji take two, tabs take TAB). Nothing here touches the terminal.
"""

from __future__ import annotations

import re
import time
import unicodedata
from bisect import bisect_right
from dataclasses import dataclass
from functools import lru_cache

TAB = 4
Pos = tuple[int, int]

_LIST = re.compile(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[[ xX]\]\s+)?")


@lru_cache(maxsize=4096)
def char_width(ch: str) -> int:
    if ch == "\t":
        return TAB
    o = ord(ch)
    if o < 32 or 0x7F <= o < 0xA0:
        return 1  # rendered as a replacement glyph
    if unicodedata.combining(ch) or o in (0x200B, 0x200C, 0x200D, 0xFE0F):
        return 0
    return 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1


def text_width(s: str) -> int:
    return sum(char_width(c) for c in s) if not s.isascii() or "\t" in s else len(s)


@lru_cache(maxsize=8192)
def wrap(line: str, width: int) -> tuple[int, ...]:
    """Start offsets of the visual rows of `line` soft-wrapped at `width` cells.
    Breaks after spaces when possible; spaces that overflow hang off the row's end."""
    width = max(width, 2)
    if len(line) <= width and line.isascii() and "\t" not in line:
        return (0,)
    starts = [0]
    row_start, col, brk = 0, 0, -1
    for i, ch in enumerate(line):
        w = char_width(ch)
        if col + w > width and i > row_start and ch != " ":
            cut = brk if brk > row_start else i
            starts.append(cut)
            row_start, brk = cut, -1
            col = text_width(line[cut:i])
        col += w
        if ch == " ":
            brk = i + 1
    return tuple(starts)


def col_at_x(line: str, start: int, end: int, x: int) -> int:
    """The column within line[start:end] closest to visual offset x."""
    acc = 0
    for i in range(start, end):
        w = char_width(line[i])
        if acc + w / 2 > x:
            return i
        acc += w
    return end


@dataclass
class Snapshot:
    lines: list[str]
    cur: Pos
    anchor: Pos | None


def is_word(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


class Document:
    def __init__(self, text: str = "") -> None:
        self.lines = text.split("\n")
        self.cur: Pos = (0, 0)
        self.anchor: Pos | None = None  # selection start; None when nothing is selected
        self.goal_x: int | None = None  # visual column kept across vertical moves
        self.version = 0
        self._undo: list[Snapshot] = []
        self._redo: list[Snapshot] = []
        self._group: tuple[str, float, Pos] | None = None  # (kind, time, cursor) of the open undo group

    @property
    def text(self) -> str:
        return "\n".join(self.lines)

    def set_text(self, text: str) -> None:
        """Replace everything (e.g. reloaded from disk) as one undoable step."""
        self._checkpoint("other")
        self.lines = text.split("\n")
        self.cur = self._clamp(self.cur)
        self.anchor = None
        self._changed()

    # --- positions -------------------------------------------------------------------------
    def _clamp(self, p: Pos) -> Pos:
        r = min(max(p[0], 0), len(self.lines) - 1)
        return r, min(max(p[1], 0), len(self.lines[r]))

    def selection(self) -> tuple[Pos, Pos] | None:
        if self.anchor is None or self.anchor == self.cur:
            return None
        return (self.anchor, self.cur) if self.anchor < self.cur else (self.cur, self.anchor)

    def get_text(self, a: Pos, b: Pos) -> str:
        if a[0] == b[0]:
            return self.lines[a[0]][a[1] : b[1]]
        parts = [self.lines[a[0]][a[1] :], *self.lines[a[0] + 1 : b[0]], self.lines[b[0]][: b[1]]]
        return "\n".join(parts)

    def selected_text(self) -> str:
        sel = self.selection()
        return self.get_text(*sel) if sel else ""

    def move_to(self, p: Pos, select: bool = False, keep_goal: bool = False) -> None:
        if select:
            if self.anchor is None:
                self.anchor = self.cur
        else:
            self.anchor = None
        self.cur = self._clamp(p)
        if not keep_goal:
            self.goal_x = None
        self._group = None

    # --- editing primitives ----------------------------------------------------------------
    def _changed(self) -> None:
        self.version += 1
        self.goal_x = None

    def _checkpoint(self, kind: str) -> None:
        """Start a new undo step unless this edit continues the current one (typing a word)."""
        now = time.monotonic()
        g = self._group
        if g is None or g[0] != kind or kind == "other" or now - g[1] > 1.0 or g[2] != self.cur:
            self._undo.append(Snapshot(list(self.lines), self.cur, self.anchor))
            del self._undo[:-500]
        self._redo.clear()
        self._group = None

    def _end_group(self, kind: str) -> None:
        self._group = (kind, time.monotonic(), self.cur) if kind != "other" else None

    def replace(self, a: Pos, b: Pos, text: str, kind: str = "other") -> None:
        """Replace the range [a, b) with `text` and put the cursor after it."""
        self._checkpoint(kind)
        a, b = self._clamp(a), self._clamp(b)
        head, tail = self.lines[a[0]][: a[1]], self.lines[b[0]][b[1] :]
        new = text.split("\n")
        end = (a[0] + len(new) - 1, (len(head) if len(new) == 1 else 0) + len(new[-1]))
        new[0] = head + new[0]
        new[-1] += tail
        self.lines[a[0] : b[0] + 1] = new
        self.cur, self.anchor = end, None
        self._changed()
        self._end_group(kind)

    def insert(self, text: str) -> None:
        text = text.replace("\r\n", "\n").replace("\r", "\n")
        sel = self.selection()
        kind = "other" if sel or len(text) != 1 else ("space" if text == " " else "type")
        a, b = sel or (self.cur, self.cur)
        self.replace(a, b, text, kind)

    def type_char(self, ch: str) -> None:
        """Insert a typed character, auto-closing `[[` into `[[]]` like Obsidian."""
        r, c = self.cur
        line = self.lines[r]
        if ch == "[" and not self.selection() and c > 0 and line[c - 1] == "[" and not line[c:].startswith("]"):
            self.replace(self.cur, self.cur, "[]]", "other")
            self.cur = (r, c + 1)
            return
        if ch == "]" and not self.selection() and line[c : c + 1] == "]" and "[[" in line[:c]:
            self.move_to((r, c + 1))  # type over the auto-inserted bracket
            return
        self.insert(ch)

    def newline(self) -> None:
        """Enter: continue Markdown lists, or end the list on an empty item."""
        r, c = self.cur
        line = self.lines[r]
        m = _LIST.match(line)
        if m and not self.selection() and c >= m.end():
            if not line[m.end() :].strip():
                self.replace((r, 0), (r, len(line)), "")
                return
            indent, marker, gap, task = m.groups()
            if marker[0].isdigit():
                marker = f"{int(marker[:-1]) + 1}{marker[-1]}"
            self.insert("\n" + indent + marker + gap + ("[ ] " if task else ""))
            return
        indent = re.match(r"\s*", line[:c])[0]  # type: ignore[index]
        self.insert("\n" + indent)

    def backspace(self, word: bool = False) -> None:
        if sel := self.selection():
            self.replace(*sel, "")
            return
        r, c = self.cur
        line = self.lines[r]
        if line[c - 2 : c + 2] == "[[]]" and c >= 2:
            self.replace((r, c - 2), (r, c + 2), "")
            return
        start = self._word_left(self.cur) if word else self._prev(self.cur)
        if start != self.cur:
            self.replace(start, self.cur, "", "back" if not word else "other")

    def delete(self, word: bool = False) -> None:
        if sel := self.selection():
            self.replace(*sel, "")
            return
        end = self._word_right(self.cur) if word else self._next(self.cur)
        if end != self.cur:
            self.replace(self.cur, end, "", "del" if not word else "other")

    def indent(self, outdent: bool = False) -> None:
        a, b = self.selection() or (self.cur, self.cur)
        self._checkpoint("other")
        for r in range(a[0], b[0] + 1):
            line = self.lines[r]
            if outdent:
                n = 1 if line.startswith("\t") else min(TAB, len(line) - len(line.lstrip(" ")))
                self.lines[r] = line[n:]
                shift = -n
            else:
                self.lines[r] = "\t" + line
                shift = 1
            if self.cur[0] == r:
                self.cur = (r, max(0, self.cur[1] + shift))
            if self.anchor and self.anchor[0] == r:
                self.anchor = (r, max(0, self.anchor[1] + shift))
        self._changed()

    def undo(self) -> bool:
        return self._swap(self._undo, self._redo)

    def redo(self) -> bool:
        return self._swap(self._redo, self._undo)

    def _swap(self, src: list[Snapshot], dst: list[Snapshot]) -> bool:
        if not src:
            return False
        dst.append(Snapshot(list(self.lines), self.cur, self.anchor))
        s = src.pop()
        self.lines, self.cur, self.anchor = s.lines, s.cur, s.anchor
        self._group = None
        self._changed()
        return True

    # --- motions ---------------------------------------------------------------------------
    def _prev(self, p: Pos) -> Pos:
        r, c = p
        if c:
            return r, c - 1
        return (r - 1, len(self.lines[r - 1])) if r else p

    def _next(self, p: Pos) -> Pos:
        r, c = p
        if c < len(self.lines[r]):
            return r, c + 1
        return (r + 1, 0) if r + 1 < len(self.lines) else p

    def _word_left(self, p: Pos) -> Pos:
        r, c = p
        if c == 0:
            return (r - 1, len(self.lines[r - 1])) if r else p
        line = self.lines[r]
        while c > 0 and not is_word(line[c - 1]) and line[c - 1] != "\n":
            c -= 1
        while c > 0 and is_word(line[c - 1]):
            c -= 1
        return r, c

    def _word_right(self, p: Pos) -> Pos:
        r, c = p
        line = self.lines[r]
        if c == len(line):
            return (r + 1, 0) if r + 1 < len(self.lines) else p
        while c < len(line) and not is_word(line[c]):
            c += 1
        while c < len(line) and is_word(line[c]):
            c += 1
        return r, c

    def left(self, select: bool = False, word: bool = False) -> None:
        if not select and (sel := self.selection()):
            return self.move_to(sel[0])
        self.move_to(self._word_left(self.cur) if word else self._prev(self.cur), select)

    def right(self, select: bool = False, word: bool = False) -> None:
        if not select and (sel := self.selection()):
            return self.move_to(sel[1])
        self.move_to(self._word_right(self.cur) if word else self._next(self.cur), select)

    def vertical(self, rows: int, width: int, select: bool = False) -> None:
        """Move by `rows` visual (wrapped) rows, keeping the visual column."""
        r, c = self.cur
        starts = wrap(self.lines[r], width)
        k = bisect_right(starts, c) - 1
        if self.goal_x is None:
            self.goal_x = text_width(self.lines[r][starts[k] : c])
        goal = self.goal_x
        step = 1 if rows > 0 else -1
        for _ in range(abs(rows)):
            if 0 <= k + step < len(starts):
                k += step
            elif step < 0 and r > 0:
                r -= 1
                starts = wrap(self.lines[r], width)
                k = len(starts) - 1
            elif step > 0 and r + 1 < len(self.lines):
                r, k = r + 1, 0
                starts = wrap(self.lines[r], width)
            else:
                # Past the first/last row: go to the very start/end, like most editors.
                self.move_to((r, 0) if step < 0 else (r, len(self.lines[r])), select)
                return
        line = self.lines[r]
        end = starts[k + 1] - 1 if k + 1 < len(starts) else len(line)
        self.move_to((r, col_at_x(line, starts[k], max(end, starts[k]), goal)), select, keep_goal=True)

    def home(self, select: bool = False, width: int = 1 << 30) -> None:
        """Start of the visual row; pressed again, toggles to the first non-blank character."""
        r, c = self.cur
        line = self.lines[r]
        starts = wrap(line, width)
        k = bisect_right(starts, c) - 1
        indent = len(line) - len(line.lstrip())
        if k == 0:
            target = indent if c != indent else 0
        else:
            target = starts[k]
        self.move_to((r, target), select)

    def end(self, select: bool = False, width: int = 1 << 30) -> None:
        r, c = self.cur
        line = self.lines[r]
        starts = wrap(line, width)
        k = bisect_right(starts, c) - 1
        target = starts[k + 1] - 1 if k + 1 < len(starts) else len(line)
        if target == c and k + 1 < len(starts):
            target = len(line)
        self.move_to((r, target), select)

    def doc_start(self, select: bool = False) -> None:
        self.move_to((0, 0), select)

    def doc_end(self, select: bool = False) -> None:
        self.move_to((len(self.lines) - 1, len(self.lines[-1])), select)

    def select_all(self) -> None:
        self.anchor = (0, 0)
        self.cur = (len(self.lines) - 1, len(self.lines[-1]))

    def select_word(self, p: Pos) -> None:
        r, c = self._clamp(p)
        line = self.lines[r]
        a = b = c
        while a > 0 and is_word(line[a - 1]):
            a -= 1
        while b < len(line) and is_word(line[b]):
            b += 1
        if a == b and b < len(line):
            b += 1
        self.anchor, self.cur = (r, a), (r, b)
        self._group = None
