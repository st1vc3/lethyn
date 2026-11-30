"""File browser: the vault's folders and notes as a collapsible tree, under the graph."""

from __future__ import annotations

import time
from dataclasses import dataclass

from .editor import text_width
from .kitty import Mouse
from .screen import Style, Surface
from .vault import Vault

BG = (30, 30, 30)
FG = (200, 200, 200)
MUTED = (130, 130, 130)
FAINT = (70, 70, 70)
ACCENT = (138, 92, 245)
LINK = (168, 130, 255)
ACTIVE_BG = (50, 44, 80)
CURSOR_BG = (44, 44, 48)
FLASH = 1.2  # s, highlight on notes that just appeared


@dataclass
class Row:
    depth: int
    key: str  # note id, or folder path
    label: str
    folder: bool
    count: int = 0

    @property
    def id(self) -> tuple[bool, str]:
        return self.folder, self.key  # a folder and a note may share a name


class FileTree:
    def __init__(self, vault: Vault) -> None:
        self.vault = vault
        self.expanded: set[str] = set()
        self.rows: list[Row] = []
        self.top = 0
        self.sel = 0  # keyboard cursor
        self.focused = False
        self.active: str | None = None
        self.linked: set[str] = set()  # notes linked to/from the active one
        self.hover: str | None = None  # note under the mouse
        self.born: dict[str, float] = {}
        self._known: set[str] | None = None
        self.h = self.w = 0

    # --- model ---------------------------------------------------------------------------
    def refresh(self) -> None:
        """Rebuild rows from the vault; notes that appeared since last time flash briefly."""
        ids = set(self.vault.notes)
        if self._known is not None:
            now = time.monotonic()
            for nid in ids - self._known:
                self.born[nid] = now
                self._reveal(nid)
        self._known = ids
        children: dict[str, tuple[set[str], list[str]]] = {}
        for nid in ids:
            parts = nid.split("/")
            for d in range(len(parts) - 1):
                parent, folder = "/".join(parts[:d]), "/".join(parts[: d + 1])
                children.setdefault(parent, (set(), []))[0].add(folder)
            children.setdefault("/".join(parts[:-1]), (set(), []))[1].append(nid)

        def count(folder: str) -> int:
            subs, notes = children.get(folder, (set(), []))
            return len(notes) + sum(count(f) for f in subs)

        rows: list[Row] = []

        def walk(folder: str, depth: int) -> None:
            subs, notes = children.get(folder, (set(), []))
            for f in sorted(subs, key=str.lower):
                rows.append(Row(depth, f, f.rsplit("/", 1)[-1], True, count(f)))
                if f in self.expanded:
                    walk(f, depth + 1)
            for nid in sorted(notes, key=str.lower):
                rows.append(Row(depth, nid, nid.rsplit("/", 1)[-1], False))

        walk("", 0)
        sel_id = self.rows[self.sel].id if 0 <= self.sel < len(self.rows) else None
        self.rows = rows
        ids = [r.id for r in rows]
        self.sel = ids.index(sel_id) if sel_id in ids else min(self.sel, max(0, len(rows) - 1))

    def _reveal(self, nid: str) -> None:
        parts = nid.split("/")
        for d in range(1, len(parts)):
            self.expanded.add("/".join(parts[:d]))

    def set_active(self, nid: str | None, linked: set[str]) -> None:
        self.linked = linked
        if nid != self.active:
            self.active = nid
            if nid:
                self._reveal(nid)
                self.refresh()
                ids = [r.id for r in self.rows]
                if (False, nid) in ids:
                    self.sel = ids.index((False, nid))
                    self._scroll_to(self.sel)

    def _scroll_to(self, i: int) -> None:
        body = max(1, self.h - 1)
        if i < self.top:
            self.top = i
        elif i >= self.top + body:
            self.top = i - body + 1
        self._clamp()

    def _clamp(self) -> None:
        self.top = max(0, min(self.top, len(self.rows) - max(1, self.h - 1)))

    def animating(self) -> bool:
        now = time.monotonic()
        self.born = {k: t for k, t in self.born.items() if now - t < FLASH}
        return bool(self.born)

    # --- drawing -------------------------------------------------------------------------
    def draw(self, s: Surface, dragging: bool) -> None:
        self.w, self.h = s.w, s.h
        self._clamp()
        rule = Style(ACCENT if dragging else (70, 70, 70), BG)
        s.fill(0, 0, s.w, rule, "─")
        title = Style(ACCENT if self.focused else MUTED, BG, bold=self.focused)
        x = s.put(2, 0, " Files ", title)
        s.put(x, 0, f"{len(self.vault.notes)} notes ", Style(FAINT, BG))
        now = time.monotonic()
        for y in range(1, s.h):
            i = self.top + y - 1
            if i >= len(self.rows):
                break
            r = self.rows[i]
            bg = BG
            active = not r.folder and r.key == self.active
            if active:
                bg = ACTIVE_BG
            elif self.focused and i == self.sel:
                bg = CURSOR_BG
            elif not r.folder and r.key in self.born:
                k = 1 - (now - self.born[r.key]) / FLASH
                bg = tuple(round(b + (a - b) * k * 0.8) for a, b in zip(ACCENT, BG, strict=True))  # type: ignore[assignment]
            st = Style(FG, bg)
            s.fill(0, y, s.w, st)
            x = 1 + 2 * r.depth
            if r.folder:
                x = s.put(x, y, "▾ " if r.key in self.expanded else "▸ ", Style(MUTED, bg))
                x = s.put(x, y, r.label, Style(FG, bg, bold=True), s.w - 1)
                cnt = str(r.count)
                if x + 2 + len(cnt) < s.w:
                    s.put(s.w - 1 - len(cnt), y, cnt, Style(FAINT, bg))
            else:
                fg = FG
                if active:
                    fg = (240, 240, 240)
                elif r.key in self.linked:
                    fg = LINK
                elif r.key == self.hover:
                    fg = (235, 235, 235)
                s.put(x + 2, y, r.label, Style(fg, bg, underline=r.key == self.hover), s.w - 1)
        if len(self.rows) > s.h - 1 > 0:  # scrollbar
            body = s.h - 1
            size = max(1, body * body // len(self.rows))
            pos = (body - size) * self.top // max(1, len(self.rows) - body)
            for y in range(size):
                s.put(s.w - 1, 1 + pos + y, "▐", Style(FAINT, BG))

    def width_needed(self) -> int:
        return max((2 + 2 * r.depth + text_width(r.label) for r in self.rows), default=10)

    # --- input ---------------------------------------------------------------------------
    def activate(self, i: int) -> str | None:
        """Open a note, or toggle a folder. Returns the note id to open."""
        if not 0 <= i < len(self.rows):
            return None
        r = self.rows[i]
        self.sel = i
        if not r.folder:
            return r.key
        self.expanded ^= {r.key}
        self.refresh()
        return None

    def on_key(self, key: str) -> str | None:
        if not self.rows:
            return None
        r = self.rows[self.sel]
        if key in ("down", "j", "ctrl+n"):
            self.sel = min(len(self.rows) - 1, self.sel + 1)
        elif key in ("up", "k", "ctrl+p"):
            self.sel = max(0, self.sel - 1)
        elif key in ("pagedown", "pageup"):
            step = max(1, self.h - 2)
            self.sel = max(0, min(len(self.rows) - 1, self.sel + (step if key == "pagedown" else -step)))
        elif key in ("home", "g"):
            self.sel = 0
        elif key in ("end", "G"):
            self.sel = len(self.rows) - 1
        elif key in ("enter", " ", "l") or (key == "right" and r.folder and r.key not in self.expanded):
            return self.activate(self.sel)
        elif key in ("left", "h"):
            if r.folder and r.key in self.expanded:
                self.expanded.discard(r.key)
                self.refresh()
            elif "/" in r.key:  # jump to the parent folder
                parent = r.key.rsplit("/", 1)[0]
                self.sel = next(i for i, row in enumerate(self.rows) if row.id == (True, parent))
        self._scroll_to(self.sel)
        return None

    def on_mouse(self, m: Mouse, row: int) -> str | None:
        """Mouse in the tree (row 0 is the title rule). Returns a note id to open."""
        i = self.top + row - 1
        if m.wheel:
            self.top -= 3 * m.wheel
            self._clamp()
            return None
        if m.motion:
            r = self.rows[i] if row >= 1 and 0 <= i < len(self.rows) else None
            self.hover = r.key if r and not r.folder else None
            return None
        if m.press and m.button == 0 and row >= 1:
            return self.activate(i)
        return None
