"""Cell surface for the text side of the UI: styled cells, drawn into rows, sent as row diffs."""

from __future__ import annotations

from dataclasses import dataclass, replace
from functools import cache

from .editor import char_width

Rgb = tuple[int, int, int]


@dataclass(frozen=True)
class Style:
    fg: Rgb | None = None
    bg: Rgb | None = None
    bold: bool = False
    italic: bool = False
    underline: bool = False
    strike: bool = False

    def but(self, **kw: object) -> Style:
        return replace(self, **kw)  # type: ignore[arg-type]


@cache
def sgr(s: Style) -> str:
    parts = ["0"]
    if s.bold:
        parts.append("1")
    if s.italic:
        parts.append("3")
    if s.underline:
        parts.append("4")
    if s.strike:
        parts.append("9")
    if s.fg:
        parts.append("38;2;{};{};{}".format(*s.fg))
    if s.bg:
        parts.append("48;2;{};{};{}".format(*s.bg))
    return "\x1b[" + ";".join(parts) + "m"


Cell = tuple[str, Style]
WIDE_TAIL = ""  # second half of a double-width character


class Surface:
    """A rectangle of cells at screen offset (x0, y0)."""

    def __init__(self, x0: int, y0: int, width: int, height: int, fill: Style) -> None:
        self.x0, self.y0, self.w, self.h = x0, y0, width, height
        self.rows: list[list[Cell]] = [[(" ", fill)] * width for _ in range(height)]

    def put(self, x: int, y: int, text: str, style: Style, clip: int | None = None) -> int:
        """Draw text at (x, y) without going past column `clip` (default: right edge).
        Returns the column after the last cell drawn."""
        if not 0 <= y < self.h:
            return x
        right = self.w if clip is None else min(clip, self.w)
        row = self.rows[y]
        for ch in text:
            w = char_width(ch)
            if w == 0:
                continue
            if ch == "\t":
                ch = " "
                for _ in range(w):
                    if 0 <= x < right:
                        row[x] = (ch, style)
                    x += 1
                continue
            if x + w > right:
                break
            if not ch.isprintable():
                ch = " " if ch.isspace() else "\ufffd"  # e.g. no-break space, control chars
            if x >= 0:
                self._break_wide(row, x, w)
                row[x] = (ch, style)
                if w == 2:
                    row[x + 1] = (WIDE_TAIL, style)
            x += w
        return x

    def put_fit(self, x: int, y: int, text: str, style: Style, right: int) -> int:
        """Like `put`, but text that doesn't fit before column `right` ends in "…" instead of
        being cut mid-word."""
        from .editor import text_width

        if x + text_width(text) <= right:
            return self.put(x, y, text, style, right)
        end = self.put(x, y, text, style, right - 1)
        return self.put(end, y, "…", style, right)

    @staticmethod
    def _break_wide(row: list[Cell], x: int, w: int) -> None:
        """Overwriting half of a double-width character blanks its other half."""
        if row[x][0] == WIDE_TAIL and x > 0:
            row[x - 1] = (" ", row[x - 1][1])
        end = x + w
        if end < len(row) and row[end][0] == WIDE_TAIL:
            row[end] = (" ", row[end][1])

    def fill(self, x: int, y: int, width: int, style: Style, ch: str = " ") -> None:
        if 0 <= y < self.h:
            lo, hi = max(0, x), min(self.w, x + width)
            if lo < hi:
                self._break_wide(self.rows[y], lo, 1)
                self._break_wide(self.rows[y], hi - 1, 1)
            for i in range(lo, hi):
                self.rows[y][i] = (ch, style)

    def restyle(self, x: int, y: int, width: int, **kw: object) -> None:
        """Change style attributes of existing cells (e.g. selection background)."""
        if 0 <= y < self.h:
            row = self.rows[y]
            for i in range(max(0, x), min(self.w, x + width)):
                ch, st = row[i]
                row[i] = (ch, st.but(**kw))

    def encode_row(self, y: int) -> str:
        out, cur = [], None
        for ch, st in self.rows[y]:
            if ch == WIDE_TAIL:
                continue
            if st != cur:
                out.append(sgr(st))
                cur = st
            out.append(ch)
        return "".join(out)


class ScreenDiff:
    """Remembers what each row looked like and emits only rows that changed."""

    def __init__(self) -> None:
        self._last: dict[tuple[int, int, int], str] = {}

    def invalidate(self) -> None:
        self._last.clear()

    def flush(self, s: Surface) -> bytes:
        out = []
        for y in range(s.h):
            key = (s.x0, s.y0 + y, s.w)
            row = s.encode_row(y)
            if self._last.get(key) != row:
                self._last[key] = row
                out.append(f"\x1b[{s.y0 + y + 1};{s.x0 + 1}H{row}")
        if out:
            out.append("\x1b[0m")
        return "".join(out).encode()
