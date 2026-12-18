"""The editor pane: header, soft-wrapped Markdown text, status bar, and overlays
(quick switcher, [[link]] autocomplete, help). Draws into a cell Surface."""

from __future__ import annotations

import re
import time
from bisect import bisect_right
from dataclasses import dataclass, field
from functools import cache

from . import plural
from .editor import Document, Pos, col_at_x, text_width, wrap
from .kitty import Mouse, Paste
from .markdown import CODE, line_states, link_at
from .markdown import highlight as md_highlight
from .screen import Style, Surface
from .theme import Theme, theme
from .vault import Vault
from .vim import INSERT, NORMAL, VISUAL, VISUAL_LINE, Action, Vim


@cache
def styles(t: Theme) -> dict[str, Style]:
    """Markdown span styles (see markdown.highlight) for a theme."""
    S = Style(t.foreground, t.base)
    code_bg = t.bg(t.code_background)
    return {
        "text": S,
        "h1": S.but(fg=t.heading_1, bold=True),
        "h2": S.but(fg=t.heading_2, bold=True),
        "h3": S.but(fg=t.heading_3, bold=True),
        "h4": S.but(fg=t.heading_4, bold=True),
        "h5": S.but(fg=t.heading_5, bold=True),
        "h6": S.but(fg=t.heading_6, bold=True),
        "hmark": S.but(fg=t.faint),
        "bullet": S.but(fg=t.accent),
        "task": S.but(fg=t.muted),
        "taskdone": S.but(fg=t.accent),
        "done": S.but(fg=t.muted, strike=True),
        "quote": S.but(fg=t.quote, italic=True),
        "quotemark": S.but(fg=t.accent),
        "link": S.but(fg=t.link, underline=True),
        "unresolved": S.but(fg=t.link_unresolved, underline=True),
        "linkmark": S.but(fg=t.faint),
        "url": S.but(fg=t.muted, underline=True),
        "bare": S.but(fg=t.link, underline=True),
        "bold": S.but(bold=True, fg=t.bold),
        "italic": S.but(italic=True),
        "mdmark": S.but(fg=t.faint),
        "strike": S.but(fg=t.muted, strike=True),
        "mark": S.but(fg=t.highlight, bg=t.highlight_background),
        "tag": S.but(fg=t.tag, bg=t.bg(t.tag_background)),
        "code": S.but(fg=t.code, bg=code_bg),
        "codeblock": S.but(fg=t.code_block, bg=code_bg),
        "fence": S.but(fg=t.muted, bg=code_bg),
        "frontmatter": S.but(fg=t.muted),
        "hr": S.but(fg=t.faint),
    }


SCROLLOFF = 2
# The keys of a focus mode, longest first: the status bar shows the longest that fits.
MODE_HINTS = {
    "graph": ("f fit · l labels · c colours · r reheat · p picture · g gif · esc back",
              "f fit · l labels · c colours · r reheat · esc back", "f fit · l labels · esc back", "esc back"),
    "files": ("↑↓ move · enter open · ←→ fold · esc back", "enter open · esc back", "esc back"),
}

@dataclass
class Prompt:
    """A one-line question in a box: a name to type, or a yes/no.

    kind: "new_note" / "new_folder" (key: the folder it goes in), "rename" or "trash" (key: the
    note or folder; folder: whether it is one). Trash asks y/n."""

    kind: str
    key: str
    title: str
    folder: bool = False
    input: str = ""
    error: str = ""

    @property
    def confirm(self) -> bool:
        return self.kind == "trash"


@dataclass
class Switcher:
    query: str = ""
    sel: int = 0
    items: list[str] = field(default_factory=list)  # note ids, "" = create
    create_first: bool = False  # opened as "new note": creating is the default action
    rect: tuple[int, int, int, int] = (0, 0, 0, 0)  # x, y, w, first item row


@dataclass
class Completion:
    start: Pos  # where the query starts (just after "[[")
    query: str
    items: list[str]
    sel: int = 0
    rows: tuple[int, int, int] = (0, 0, 0)  # x, y, w of the popup


class EditorPane:
    def __init__(self, vault: Vault, max_width: int = 92, vim: bool = False) -> None:
        self.vault = vault
        self.max_width = max_width  # of the text column
        self.note: str | None = None
        self.doc = Document()
        self.saved_text = ""
        self.top: tuple[int, int] = (0, 0)  # first visible (line, wrapped row)
        self.follow = True  # scroll to keep the cursor visible on the next draw
        self.focused = True
        self.mode = "editor"  # which pane has the keyboard (for the status bar)
        self.recording: float | None = None  # seconds into a GIF recording
        self.switcher: Switcher | None = None
        self.completion: Completion | None = None
        self._dismissed: Pos | None = None  # completion closed with esc at this start
        self.vim = Vim() if vim else None  # vim-style modal editing, when enabled in the settings
        self.prompt: Prompt | None = None
        self.message, self.message_t = "", 0.0
        self.backlinks = 0
        self.can_back = self.can_forward = False
        self.hover_link: str | None = None
        self.x0 = self.w = self.h = 0
        self._rows: list[tuple[int, int, int]] = []  # screen text row -> (line, start, end)
        self._cursor_xy: tuple[int, int] | None = None
        self._states: tuple[Document | None, int, list[int]] = (None, -1, [])  # per-line block state cache
        self._drag = False
        self._last_click = (0.0, (-1, -1))
        self._clipboard = ""

    # --- document ----------------------------------------------------------------------
    def load(self, note: str, text: str) -> None:
        self.note, self.doc, self.saved_text = note, Document(text), text
        self.top, self.follow = (0, 0), True
        self.completion, self._dismissed = None, None
        if text.startswith("# "):  # land below the title, like a fresh Obsidian tab
            self.doc.move_to((min(2, len(self.doc.lines) - 1), 0))
            self.doc.end()
        if self.vim:
            self.vim.mode, self.vim.cmdline = NORMAL, None
            self.vim.settle(self.doc)

    @property
    def vim_command_mode(self) -> bool:
        """Vim's normal, visual or command-line mode (not inserting text)."""
        return self.vim is not None and (self.vim.mode != INSERT or self.vim.cmdline is not None)

    def cursor_shape(self) -> int:
        """The terminal cursor shape: a block in vim's normal mode, a blinking bar when typing."""
        return 2 if self.vim and self.vim.mode != INSERT and self.vim.cmdline is None else 5

    def _scroll_cursor(self, kind: str) -> None:
        """zz zt zb: put the cursor line in the middle, at the top or at the bottom."""
        back = {"t": 0, "b": self.text_rows - 1}.get(kind, self.text_rows // 2)
        self.top = self._advance(*self._cursor_vrow(), -back)
        self._clamp_top()
        self.follow = False

    def replace_text(self, text: str) -> None:
        """The note's text changed on disk: take the new text as the saved state, as one undoable
        step. The link popup belonged to the old text."""
        self.doc.set_text(text)
        self.saved_text = text
        self.completion, self._dismissed = None, None
        if self.vim:
            self.vim.settle(self.doc)

    @property
    def dirty(self) -> bool:
        return self.doc.text != self.saved_text

    def flash(self, msg: str) -> None:
        self.message, self.message_t = msg, time.monotonic()

    def link_under_cursor(self) -> str | None:
        r, c = self.doc.cur
        return link_at(self.doc.lines[r], c)

    def text_for_links(self) -> str:
        """The document as the graph should see it: the [[link]] being typed is left out, so
        half-typed names don't spawn nodes."""
        if self.completion is None:
            return self.doc.text
        r, c = self.completion.start
        # The popup belongs to the line it was opened on; anything else is not a link being typed.
        if not (r < len(self.doc.lines) and 2 <= c <= len(self.doc.lines[r]) and self.doc.lines[r][:c].endswith("[[")):
            return self.doc.text
        lines = list(self.doc.lines)
        line = lines[r]
        end = line.find("]]", c)
        lines[r] = line[: c - 2] + (line[end + 2 :] if end >= 0 else line[self.doc.cur[1] :])
        return "\n".join(lines)

    # --- geometry ------------------------------------------------------------------------
    def resize(self, x0: int, width: int, height: int) -> None:
        if (x0, width, height) != (self.x0, self.w, self.h):
            self.x0, self.w, self.h = x0, width, height
            self.follow = True

    @property
    def text_w(self) -> int:
        return max(8, min(self.max_width, self.w - 6))

    @property
    def text_x(self) -> int:
        return (self.w - self.text_w) // 2

    @property
    def text_rows(self) -> int:
        return max(1, self.h - 3)  # header, spacer, status

    def _advance(self, li: int, sub: int, n: int) -> tuple[int, int]:
        lines, tw = self.doc.lines, self.text_w
        # A position from before the text changed (e.g. reloaded shorter) starts at its line's top.
        if li >= len(lines):
            li, sub = len(lines) - 1, 0
        elif sub >= len(wrap(lines[li], tw)):
            sub = 0
        while n > 0:
            if sub + 1 < len(wrap(lines[li], tw)):
                sub += 1
            elif li + 1 < len(lines):
                li, sub = li + 1, 0
            else:
                break
            n -= 1
        while n < 0:
            if sub > 0:
                sub -= 1
            elif li > 0:
                li -= 1
                sub = len(wrap(lines[li], tw)) - 1
            else:
                break
            n += 1
        return li, sub

    def _cursor_vrow(self) -> tuple[int, int]:
        r, c = self.doc.cur
        return r, bisect_right(wrap(self.doc.lines[r], self.text_w), c) - 1

    def _scroll_to_cursor(self) -> None:
        h = self.text_rows
        margin = min(SCROLLOFF, (h - 1) // 2)
        cur = self._cursor_vrow()
        self.top = min(self.top, self._advance(*cur, -margin))
        self.top = max(self.top, self._advance(*cur, -(h - 1 - margin)))
        self._clamp_top()

    def _clamp_top(self) -> None:
        r = len(self.doc.lines) - 1
        last = (r, len(wrap(self.doc.lines[r], self.text_w)) - 1)
        self.top = min(self.top, max((0, 0), self._advance(*last, -(self.text_rows // 3))))
        if self.top[0] >= len(self.doc.lines) or self.top[1] >= len(wrap(self.doc.lines[self.top[0]], self.text_w)):
            self.top = (min(self.top[0], r), 0)

    def scroll(self, rows: int) -> None:
        self.top = self._advance(*self.top, rows)
        self._clamp_top()
        self.follow = False

    def pos_at(self, col: int, row: int) -> Pos:
        """Document position under a pane cell."""
        i = row - 2
        if not self._rows:
            return self.doc.cur
        if i < 0:
            li, start, end = self._rows[0]
            return (li, start) if self.top != (0, 0) else (0, 0)
        if i >= len(self._rows):
            return (len(self.doc.lines) - 1, len(self.doc.lines[-1]))
        li, start, end = self._rows[i]
        line = self.doc.lines[li]
        last = end == len(line)
        return li, col_at_x(line, start, end if last else max(start, end - 1), col - self.text_x)

    # --- completion ----------------------------------------------------------------------
    def update_completion(self) -> None:
        """Open the [[link]] popup while the cursor sits right after an unclosed `[[`."""
        r, c = self.doc.cur
        line = self.doc.lines[r]
        i = line.rfind("[[", 0, c)
        start = (r, i + 2)
        query = line[i + 2 : c] if i >= 0 else ""
        if (i < 0 or self.doc.selection() or "]]" in query or "|" in query or "#" in query
                or start == self._dismissed or not self.focused or self.vim_command_mode):
            self.completion = None
            return
        if self.completion and self.completion.start == start and self.completion.query == query:
            return
        items = self.vault.search(query, 8)
        q = query.strip().lower()
        if q and not any(self.vault.notes[i].name.lower() == q for i in items):
            items.append("")  # "+ new note": linking to a note that doesn't exist yet is normal
        # Enter takes the top match only if it really contains what was typed.
        good = not q or (items and items[0] and q in self.vault.notes[items[0]].name.lower())
        self.completion = Completion(start, query, items, sel=0 if good else len(items) - 1)

    def forget_missing(self) -> None:
        """The vault changed: drop popup and switcher entries for notes that are gone."""
        if comp := self.completion:
            comp.items = [i for i in comp.items if not i or i in self.vault.notes] or [""]
            comp.sel = min(comp.sel, len(comp.items) - 1)
        if sw := self.switcher:
            # keep the highlight on the same note, so a background rescan doesn't move it
            picked = sw.items[sw.sel] if sw.sel < len(sw.items) else None
            self._refresh_switcher()
            if picked in sw.items:
                sw.sel = sw.items.index(picked)

    def accept_completion(self) -> None:
        comp = self.completion
        if comp is None:
            return
        r, c = self.doc.cur
        line = self.doc.lines[r]
        nid = comp.items[comp.sel] if comp.items else None
        if not nid:
            name = comp.query.strip()
        elif nid not in self.vault.notes:
            self.completion = None  # the note was deleted meanwhile
            return
        else:
            name = self.vault.notes[nid].name
            if self.vault.resolve(name) != nid:
                name = nid  # ambiguous file name: link by path
        end = c + 2 if line[c:].startswith("]]") else c
        self.doc.replace(comp.start, (r, end), name + "]]")
        self.completion = None

    # --- drawing -------------------------------------------------------------------------
    def draw(self, s: Surface) -> tuple[int, int] | None:
        """Draw into `s` (the pane's own surface). Returns the cursor cell, if visible."""
        if self.follow:
            self._scroll_to_cursor()
            self.follow = False
        self._cursor_xy = None
        self._draw_header(s)
        self._draw_text(s)
        cmdline_cursor = self._draw_status(s)
        if self.completion:
            self._draw_completion(s)
        if self.switcher:
            return self._draw_switcher(s)
        if self.prompt:
            return self._draw_prompt(s)
        if not self.focused:
            return None
        return cmdline_cursor or self._cursor_xy

    def _draw_header(self, s: Surface) -> None:
        t = theme()
        x = 2
        back = Style(t.muted if self.can_back else t.faint, t.base)
        fwd = Style(t.muted if self.can_forward else t.faint, t.base)
        x = s.put(x, 0, "‹", back) + 1
        x = s.put(x, 0, "›", fwd) + 2
        if self.note is None:
            return
        folder, _, name = self.note.rpartition("/")
        right = self.w - 2
        if folder:
            x = s.put(x, 0, folder.replace("/", " / ") + " / ", Style(t.muted, t.base), right)
        x = s.put(x, 0, name, Style(t.foreground, t.base, bold=True), right)
        if self.dirty:
            s.put(x + 1, 0, "●", Style(t.accent, t.base), right)

    def _draw_text(self, s: Surface) -> None:
        doc, tw, tx = self.doc, self.text_w, self.text_x
        lines = doc.lines
        # Keyed by the document too: every newly opened note starts again at version 0.
        if self._states[0] is not doc or self._states[1] != doc.version:
            self._states = (doc, doc.version, line_states(lines))
        states = self._states[2]
        st = styles(theme())
        resolved: dict[str, bool] = {}

        def is_resolved(t: str) -> bool:
            if t not in resolved:
                resolved[t] = self.vault.resolve(t) is not None
            return resolved[t]

        sel = self.vim.selection(doc) if self.vim else doc.selection()
        cur_r, cur_c = doc.cur
        self._rows = []
        row, (li, sub) = 2, self.top
        bottom = self.h - 1
        while row < bottom and li < len(lines):
            line = lines[li]
            starts = wrap(line, tw)
            spans = md_highlight(line, states[li], is_resolved)
            for k in range(sub, len(starts)):
                if row >= bottom:
                    break
                a = starts[k]
                b = starts[k + 1] if k + 1 < len(starts) else len(line)
                if states[li] == CODE:
                    s.fill(tx - 1, row, tw + 2, st["codeblock"])
                x = tx
                for s0, s1, name in spans:
                    lo, hi = max(s0, a), min(s1, b)
                    if lo < hi:
                        x = s.put(x, row, line[lo:hi], st[name], tx + tw + 1)
                if sel:
                    self._draw_selection(s, row, li, line, a, b, k == len(starts) - 1, sel)
                if li == cur_r and a <= cur_c and (cur_c < b or k == len(starts) - 1):
                    self._cursor_xy = (tx + text_width(line[a:cur_c]), row)
                self._rows.append((li, a, b))
                row += 1
            li, sub = li + 1, 0

    def _draw_selection(self, s: Surface, row: int, li: int, line: str, a: int, b: int,
                        last_row: bool, sel: tuple[Pos, Pos]) -> None:
        (r0, c0), (r1, c1) = sel
        if not r0 <= li <= r1:
            return
        lo = max(a, c0) if li == r0 else a
        hi = min(b, c1) if li == r1 else b
        x0 = self.text_x + text_width(line[a:lo])
        w = text_width(line[lo:hi]) if hi > lo else 0
        if last_row and li < r1:
            w += 1  # the line break is selected too
        t = theme()
        s.restyle(x0, row, w, bg=t.bg(t.selection))

    def _draw_status(self, s: Surface) -> tuple[int, int] | None:
        """The status bar. Returns the cursor cell while a vim command line is being typed."""
        t = theme()
        y = self.h - 1
        status = Style(t.muted, t.bg(t.status_bar))
        s.fill(0, y, self.w, status)
        x = 1
        if self.recording is not None:
            x = s.put(x, y, f" ● REC {self.recording:4.1f}s ", Style(t.badge, t.recording, bold=True)) + 1
        recent = time.monotonic() - self.message_t < 4 and self.message
        if self.mode in MODE_HINTS:
            # The pane with the keyboard always shows; a message goes beside it.
            x = s.put(x, y, f" {self.mode.upper()} ", Style(t.badge, t.accent, bold=True))
            if recent:
                s.put_fit(x + 1, y, self.message, status.but(fg=t.foreground), self.w - 1)
            else:
                hint = next((h for h in MODE_HINTS[self.mode] if text_width(h) <= self.w - x - 2), None)
                if hint:
                    s.put(x + 1, y, hint, status)
            return None
        if self.vim:
            v = self.vim
            visual = v.mode in (VISUAL, VISUAL_LINE)
            bg = t.link if v.mode == INSERT else t.highlight_background if visual else t.accent
            fg = t.highlight if visual else t.badge
            x = s.put(x, y, f" {v.mode} ", Style(fg, bg, bold=True)) + 1
            if v.cmdline is not None:
                return s.put(x, y, v.cmdline, status.but(fg=t.foreground), self.w - 1), y
            if v.pending:
                x = s.put(x, y, v.pending, status.but(fg=t.foreground)) + 1
        r, c = self.doc.cur
        words = len(re.findall(r"\S+", self.doc.text))
        links = len(self.vault.notes[self.note].links) if self.note in self.vault.notes else 0
        parts = [plural(self.backlinks, "backlink"), plural(links, "link"), plural(words, "word"),
                 f"Ln {r + 1}, Col {c + 1}"]
        follow = "gf open link" if self.vim else "ctrl+enter open link"
        if recent:
            hints = [self.message]
        elif self.focused and self.link_under_cursor():
            hints = [f"{follow} · hold esc: keys", follow, "F1 keys"]
        elif self.vim:  # with vim, the app's shortcuts are on cmd and ctrl is vim's
            hints = ["cmd+p open · cmd+g graph · cmd+e files · hold esc: keys", "cmd+p open · hold esc: keys",
                     "F1 keys"]
        else:
            hints = ["ctrl+p open · ctrl+g graph · ctrl+e files · hold esc: keys", "ctrl+p open · hold esc: keys",
                     "F1 keys"]
        # The shortest hint always fits (counters make room for it); then the longest that fits.
        while parts and text_width(" · ".join(parts)) + 3 + text_width(hints[-1]) > self.w - x:
            parts.pop(0)
        right = " · ".join(parts) + " " if parts else ""
        rx = self.w - text_width(right)
        s.put(rx, y, right, status)
        hint = next((h for h in hints if text_width(h) <= rx - x - 2), hints[-1])
        s.put(x, y, hint, status.but(fg=t.foreground) if recent else status, rx - 1 if right else self.w)
        return None

    def _draw_box(self, s: Surface, x: int, y: int, w: int, h: int) -> None:
        t = theme()
        for i in range(h):
            s.fill(x, y + i, w, Style(t.foreground, t.panel))

    def _draw_switcher(self, s: Surface) -> tuple[int, int]:
        sw = self.switcher
        assert sw is not None
        w = min(self.w - 4, 72)
        x = (self.w - w) // 2
        y = 2
        n = self._switcher_rows()
        t = theme()
        self._draw_box(s, x, y, w, n + 3)
        prompt = Style(t.accent, t.panel, bold=True)
        cx = s.put(x + 2, y + 1, "› ", prompt)
        if sw.query:
            end = s.put(cx, y + 1, sw.query, Style(t.foreground, t.panel), x + w - 2)
        else:
            hint = "New note name…" if sw.create_first else "Find or create a note…"
            s.put(cx, y + 1, hint, Style(t.faint, t.panel), x + w - 2)
            end = cx
        sw.rect = (x, y, w, y + 2)
        first = max(0, sw.sel - n + 1)
        for row, idx in enumerate(range(first, first + n)):
            yy = y + 2 + row
            nid = sw.items[idx]
            hi = idx == sw.sel
            st = Style(t.foreground, t.panel_highlight if hi else t.panel)
            s.fill(x + 1, yy, w - 2, st)
            if nid == "":
                s.put(x + 3, yy, f"+ Create “{sw.query.strip()}”", st.but(fg=t.link), x + w - 2)
                if not sw.create_first:
                    s.put(x + w - 15, yy, "shift+enter", st.but(fg=t.muted), x + w - 2)
                continue
            folder, _, name = nid.rpartition("/")
            nx = s.put(x + 3, yy, name, st, x + w - 3)
            fx = x + w - 3 - text_width(folder)
            if folder and fx >= nx + 2:
                s.put(fx, yy, folder, st.but(fg=t.muted))
        if not sw.items:
            s.put(x + 3, y + 2, "No notes", Style(t.faint, t.panel))
        return min(end, x + w - 2), y + 1

    def _draw_completion(self, s: Surface) -> None:
        comp = self.completion
        if comp is None or self._cursor_xy is None:
            return
        cx, cy = self._cursor_xy
        items = comp.items or [""]
        new_label = f"+ new note “{comp.query.strip()}”"
        widest = max((text_width(self.vault.notes[i].name if i else new_label) + 4 for i in comp.items), default=0)
        w = min(self.w - 2, 48, max(28, widest))
        n = len(items)
        y = cy + 1 if cy + 1 + n < self.h - 1 else cy - n
        x = min(max(1, cx - text_width(comp.query) - 2), self.w - w - 1)
        comp.rows = (x, y, w)
        t = theme()
        for i, nid in enumerate(items):
            hi = i == comp.sel and bool(comp.items)
            st = Style(t.foreground, t.panel_highlight if hi else t.panel)
            s.fill(x, y + i, w, st)
            if not nid:
                label = new_label if comp.query.strip() else "type to search notes"
                s.put(x + 1, y + i, label, st.but(fg=t.link if hi else t.muted), x + w - 1)
            else:
                s.put(x + 1, y + i, self.vault.notes[nid].name, st, x + w - 1)

    def _draw_prompt(self, s: Surface) -> tuple[int, int]:
        p = self.prompt
        assert p is not None
        t = theme()
        w = min(self.w - 4, 64)
        x, y = (self.w - w) // 2, 2
        right = x + w - 2
        self._draw_box(s, x, y, w, 5)
        s.put_fit(x + 2, y + 1, p.title, Style(t.accent, t.panel, bold=True), right)
        if p.confirm:
            cursor = s.put(x + 2, y + 2, "y move it · n keep it", Style(t.foreground, t.panel), right)
        else:
            cx = s.put(x + 2, y + 2, "› ", Style(t.accent, t.panel, bold=True))
            cursor = s.put(cx, y + 2, p.input, Style(t.foreground, t.panel), right)
        if p.error:
            msg, color = p.error, t.recording
        else:
            msg = "links to it will show as unresolved" if p.confirm else "enter: ok · esc: cancel"
            color = t.muted
        s.put_fit(x + 2, y + 3, msg, Style(color, t.panel), right)
        return min(cursor, right), y + 2

    # --- input ---------------------------------------------------------------------------
    def open_prompt(self, kind: str, key: str, title: str, text: str = "", folder: bool = False) -> None:
        self.prompt = Prompt(kind, key, title, folder, text)

    def prompt_key(self, key: str | Paste) -> Prompt | None:
        """Keys while a prompt is open. Returns the prompt when it is answered; it stays open
        until the app closes it (it may show an error instead)."""
        p = self.prompt
        if p is None:
            return None
        if isinstance(key, Paste):
            if not p.confirm:
                p.input += key.text.replace("\n", " ")
                p.error = ""
            return None
        if p.confirm:
            if key in ("y", "Y", "enter"):
                return p
            if key in ("n", "N", "esc"):
                self.prompt = None
            return None
        if key == "esc":
            self.prompt = None
            return None
        if key == "enter":
            p.input = p.input.strip()
            return p
        if key == "backspace":
            p.input = p.input[:-1]
        elif key in ("alt+backspace", "ctrl+w", "ctrl+backspace"):
            p.input = re.sub(r"\S*\s*$", "", p.input)
        elif key in ("ctrl+u", "super+backspace"):
            p.input = ""
        elif len(key) == 1:
            p.input += key
        else:
            return None
        p.error = ""
        return None

    def open_switcher(self, create: bool = False) -> None:
        self.switcher = Switcher(create_first=create)
        self._refresh_switcher()

    def _refresh_switcher(self) -> None:
        sw = self.switcher
        assert sw is not None
        sw.items = self.vault.search(sw.query, 200)
        q = sw.query.strip()
        if q and not any(self.vault.notes[i].name.lower() == q.lower() or i.lower() == q.lower() for i in sw.items):
            if sw.create_first:
                sw.items.insert(0, "")
            else:
                sw.items.append("")
        sw.sel = 0

    def switcher_key(self, key: str | Paste) -> tuple[str, str] | None:
        """Keys while the switcher is open. Returns ("open", id) or ("create", name)."""
        sw = self.switcher
        assert sw is not None
        if isinstance(key, Paste):
            sw.query += key.text.replace("\n", " ")
        elif key == "esc":
            self.switcher = None
            return None
        elif key == "enter":
            self.switcher = None
            if not sw.items:
                return None
            nid = sw.items[sw.sel]
            return ("open", nid) if nid else ("create", sw.query.strip())
        elif key == "shift+enter":  # create even when a note with a similar name exists
            self.switcher = None
            return ("create", sw.query.strip()) if sw.query.strip() else None
        elif key in ("up", "ctrl+p", "shift+tab", "ctrl+k"):
            sw.sel = (sw.sel - 1) % max(1, len(sw.items))
            return None
        elif key in ("down", "ctrl+n", "tab", "ctrl+j"):
            sw.sel = (sw.sel + 1) % max(1, len(sw.items))
            return None
        elif key == "backspace":
            sw.query = sw.query[:-1]
        elif key in ("alt+backspace", "ctrl+w", "ctrl+backspace"):
            sw.query = re.sub(r"\S*\s*$", "", sw.query)
        elif key in ("ctrl+u", "super+backspace"):
            sw.query = ""
        elif len(key) == 1:
            sw.query += key
        else:
            return None
        self._refresh_switcher()
        return None

    def _switcher_rows(self) -> int:
        assert self.switcher is not None
        return min(len(self.switcher.items), 12, max(1, self.h - 8))

    def switcher_click(self, col: int, row: int) -> tuple[str, str] | None:
        sw = self.switcher
        assert sw is not None
        x, y, w, first = sw.rect
        n = self._switcher_rows()
        top = max(0, sw.sel - n + 1)
        if x <= col < x + w and first <= row < first + n:
            sw.sel = top + row - first
            return self.switcher_key("enter")
        if not (x <= col < x + w and y <= row < first + n + 1):
            self.switcher = None
        return None

    def on_key(self, key: str | Paste) -> list[str | Action]:
        """Editing keys. Returns what the app should do: "copy" or "copy-line" (to the clipboard),
        or vim actions."""
        doc, tw = self.doc, self.text_w
        comp = self.completion
        self.follow = True
        self._last_click = (0.0, (-1, -1))  # a key between two clicks: not a double-click
        if isinstance(key, Paste):
            doc.insert(key.text)
            self.update_completion()
            return []
        if self.vim_command_mode:
            return self._vim_key(key)
        if comp and comp.items and key in ("up", "down", "ctrl+p", "ctrl+n"):
            step = -1 if key in ("up", "ctrl+p") else 1
            comp.sel = (comp.sel + step) % len(comp.items)
            return []
        if comp and key in ("enter", "tab") and (comp.items or comp.query.strip()):
            self.accept_completion()
            return []
        if comp and key == "esc":
            self._dismissed = comp.start
            self.completion = None
            if not self.vim:
                return []
        if key == "esc" and self.vim:
            self.vim.leave_insert(doc)  # insert -> normal
            self.completion = None
            return []

        sel = key.startswith("shift+") or key.startswith("ctrl+shift+") or key.startswith("alt+shift+")
        base = key.replace("shift+", "") if key != "shift+tab" else key
        result: list[str | Action] = []
        if len(key) == 1:
            doc.type_char(key)
        elif key == "enter":
            doc.newline()
        elif key == "tab":
            line = doc.lines[doc.cur[0]]
            s = doc.selection()
            if (s and s[0][0] != s[1][0]) or re.match(r"\s*([-*+]|\d+[.)])\s", line):
                doc.indent()
            else:
                doc.insert("\t")
        elif key == "shift+tab":
            doc.indent(outdent=True)
        elif key == "backspace":
            doc.backspace()
        elif key in ("ctrl+backspace", "alt+backspace", "ctrl+w", "ctrl+h"):
            doc.backspace(word=True)
        elif key == "super+backspace":
            r, c = doc.cur
            doc.replace((r, 0), (r, c), "")
        elif key == "delete":
            doc.delete()
        elif key in ("ctrl+delete", "alt+delete", "alt+d"):
            doc.delete(word=True)
        elif base in ("left", "ctrl+left", "alt+left", "alt+b"):
            doc.left(sel, word=base != "left")
        elif base in ("right", "ctrl+right", "alt+right", "alt+f"):
            doc.right(sel, word=base != "right")
        elif base == "up":
            doc.vertical(-1, tw, sel)
        elif base == "down":
            doc.vertical(1, tw, sel)
        elif base in ("home", "super+left"):
            doc.home(sel, tw)
        elif base in ("end", "super+right"):
            doc.end(sel, tw)
        elif base in ("ctrl+home", "super+up"):
            doc.doc_start(sel)
        elif base in ("ctrl+end", "super+down"):
            doc.doc_end(sel)
        elif base == "pageup":
            doc.vertical(-(self.text_rows - 2), tw, sel)
            self.top = self._advance(*self.top, -(self.text_rows - 2))
        elif base == "pagedown":
            doc.vertical(self.text_rows - 2, tw, sel)
            self.top = self._advance(*self.top, self.text_rows - 2)
        elif key == "ctrl+a":
            doc.select_all()
        elif key == "ctrl+z":
            if not doc.undo():
                self.flash("Nothing to undo")
        elif key in ("ctrl+shift+z", "ctrl+y"):
            if not doc.redo():
                self.flash("Nothing to redo")
        elif key in ("ctrl+c", "ctrl+x"):
            text = doc.selected_text()
            if not text:
                r = doc.cur[0]
                text = doc.lines[r] + "\n"  # no selection: whole line, like most editors
                if key == "ctrl+x":
                    doc.replace((r, 0), (r + 1, 0) if r + 1 < len(doc.lines) else (r, len(doc.lines[r])), "")
            elif key == "ctrl+x":
                a, b = doc.selection()  # type: ignore[misc]
                doc.replace(a, b, "")
            self._clipboard = text
            result.append("copy" if doc.selection() or key == "ctrl+x" else "copy-line")
        elif key == "ctrl+v":
            if self._clipboard:
                doc.insert(self._clipboard)
        elif key == "esc":
            doc.anchor = None
        else:
            self.follow = False
        self.update_completion()
        return result

    def _vim_key(self, key: str) -> list[str | Action]:
        """A key in vim's normal, visual or command-line mode."""
        v = self.vim
        assert v is not None
        if key in ("ctrl+e", "ctrl+y") and v.cmdline is None:
            self.scroll(1 if key == "ctrl+e" else -1)  # the view moves, the cursor stays
            return []
        actions = v.key(self.doc, key, self.text_rows)
        self.completion = None
        out: list[str | Action] = []
        for a in actions:
            if a.kind == "yanked":
                self._clipboard = v.register[0]
                out.append(a)
            elif a.kind == "message":
                self.flash(a.arg)
            elif a.kind == "scroll":
                self._scroll_cursor(a.arg)
            else:
                out.append(a)
        if v.mode == INSERT:
            self.update_completion()
        return out

    @property
    def clipboard(self) -> str:
        return self._clipboard

    def on_mouse(self, m: Mouse, col: int, row: int) -> str | None:
        """Mouse inside the pane (col/row relative to it). Returns "back"/"forward"/"follow"."""
        if m.wheel:
            self.scroll(-3 * m.wheel)
            return None
        if self.switcher:
            if m.press and not m.motion and m.button == 0:
                r = self.switcher_click(col, row)
                if r:
                    return f"{r[0]}:{r[1]}"
            return None
        if self.prompt:
            return None
        if m.motion and not self._drag:
            p = self.pos_at(col, row) if 2 <= row < self.h - 1 else None
            self.hover_link = link_at(self.doc.lines[p[0]], p[1]) if p and self._on_text(col, row) else None
            return None
        if m.press and not m.motion and m.button == 0:
            if row == 0 and col in (2, 3):
                return "back" if col == 2 else "forward"
            if self.completion and self._click_completion(col, row):
                return None
            p = self.pos_at(col, row)
            now = time.monotonic()
            if m.ctrl or m.alt:
                self.doc.move_to(p)
                return "follow"
            if now - self._last_click[0] < 0.35 and self._last_click[1] == p:
                self.doc.select_word(p)
                self._last_click = (0.0, (-1, -1))
            else:
                self.doc.move_to(p, select=m.shift)
                self._last_click = (now, p)
                self._drag = True
            if self.vim:
                self.vim.settle(self.doc)
            self.update_completion()
            return None
        if m.motion and self._drag:
            if row < 2:
                self.scroll(-1)
            elif row >= self.h - 1:
                self.scroll(1)
            self.doc.move_to(self.pos_at(col, row), select=True)
            return None
        if not m.press:
            self._drag = False
            if self.vim:
                self.vim.settle(self.doc)
            self.update_completion()
        return None

    def _on_text(self, col: int, row: int) -> bool:
        i = row - 2
        if not 0 <= i < len(self._rows):
            return False
        li, a, b = self._rows[i]
        return self.text_x <= col < self.text_x + text_width(self.doc.lines[li][a:b])

    def _click_completion(self, col: int, row: int) -> bool:
        comp = self.completion
        assert comp is not None
        x, y, w = comp.rows
        if comp.items and x <= col < x + w and y <= row < y + len(comp.items):
            comp.sel = row - y
            self.accept_completion()
            return True
        return False
