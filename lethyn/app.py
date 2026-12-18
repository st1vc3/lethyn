"""The app: graph (Kitty graphics) over a file browser on the left, Markdown editor on the right.

Typing a [[link]] in the editor updates the vault's link graph live, and the graph view
animates the change. Clicking a node opens the note; the open note and the link under the
cursor are highlighted in the graph.
"""

from __future__ import annotations

import argparse
import os
import signal
import sys
import time
from dataclasses import replace
from pathlib import Path

import numpy as np

from . import cheatsheet, config, plural
from .config import Config, ConfigError
from .export import Recorder, export_dir, save_png, stamp_path
from .files import FileTree
from .graph import GraphView
from .kitty import KittyCanvas, Mouse, Paste, Release, Repeat, Terminal, TermSize, osc52_copy, parse_input, probe
from .pane import EditorPane
from .screen import ScreenDiff, Style, Surface
from .theme import set_theme, theme
from .vault import UNRESOLVED, Vault, write_demo_vault
from .vim import Action

LINK_SYNC_DELAY = 0.25  # s after the last keystroke before links are re-read
RESCAN_EVERY = 2.0
SAVE_RETRY = 2.0  # s: after a failed save, try again this much later (the edits stay in the editor)
MIN_GRAPH_COLS, MIN_EDITOR_COLS = 16, 30
MIN_GRAPH_ROWS, MIN_FILES_ROWS = 4, 4
HOLD = 0.4  # s: holding Esc this long shows the cheatsheet
REPEAT_GAP = 0.15  # s: without key release events, a held Esc shows up as repeats this close together

# The app's own shortcuts. With vim on they use cmd, like a Mac app, and every ctrl key belongs to
# vim (ctrl+o jumps back, ctrl+e scrolls, ctrl+w switches panes...). kitty keeps cmd+n, cmd+w,
# cmd+t, cmd+q and cmd+enter for itself, so new note is cmd+shift+n.
_BOTH = {"f1": "keys", "f2": "rename", "f5": "picture", "f6": "record", "f12": "follow", "alt+enter": "follow"}
_PLAIN = {"ctrl+p": "open", "ctrl+o": "open", "ctrl+n": "new", "ctrl+/": "keys", "ctrl+?": "keys",
          "ctrl+g": "graph", "ctrl+e": "files", "ctrl+shift+e": "files", "ctrl+s": "save",
          "ctrl+alt+left": "back", "ctrl+-": "back", "ctrl+alt+right": "forward", "ctrl+shift+-": "forward",
          "ctrl+_": "forward", "ctrl+enter": "follow", "ctrl+]": "follow"}
_VIM = {"super+p": "open", "super+o": "open", "shift+super+n": "new", "super+/": "keys",  # shift+cmd+/ is kitty's
        "super+g": "graph", "super+e": "files", "super+s": "save", "super+[": "back", "super+]": "forward"}


def command(key: object, vim: bool) -> str | None:
    """The app shortcut for `key`, if it is one."""
    if not isinstance(key, str):
        return None
    return _BOTH.get(key) or (_VIM if vim else _PLAIN).get(key)


class App:
    def __init__(self, vault: Vault, start: str | None, export_to: Path | None = None,
                 cfg: Config | None = None) -> None:
        self.vault = vault
        self.config = cfg = cfg or Config()
        self.export_dir = export_dir(export_to or cfg.export_dir)
        self.recorder: Recorder | None = None
        self.encoding = 0  # GIFs being written in the background
        self._exported: list[Path | Exception] = []  # results handed over by encoder threads
        self.graph = GraphView(1, 1, 1.0)
        self.graph.show_labels, self.graph.color_groups = cfg.labels, cfg.color_folders
        self.pane = EditorPane(vault, cfg.max_width, cfg.vim)
        self.files = FileTree(vault)
        self.focus = "editor"  # editor | graph | files
        self.history: list[str] = []
        self.hist_i = -1
        self.split = 0.5  # left column's share of the width
        self.vsplit = 0.55  # graph's share of the left column's height
        self.cols = self.rows = 0
        self.graph_cols = self.graph_rows = 0
        self.dragging: str | None = None  # "cols" or "rows" while a divider is dragged
        self.pointer = ""
        self.clipboard_out = b""
        self.now = time.monotonic()
        self.sync_due = self.save_due = None
        self.scan_due = self.now + RESCAN_EVERY
        self._seen_version = -1
        self.sheet = "closed"  # the cheatsheet: closed, held (while Esc is down) or open (F1, until a key)
        self.key_events = False  # the terminal reports key release (Esc can be held); else repeats are watched
        self.esc_down: float | None = None  # when Esc went down, while it is held and not yet acted on
        self.last_esc, self.esc_run = -1.0, 0  # without release events: the last Esc, and how many came quickly
        self.pane_prefix = False  # vim's ctrl+w was pressed outside the editor; the next key picks a pane

        if not vault.notes:
            vault.save("Welcome", "# Welcome\n\nStart writing. Type [[ to link to another note.\n")
        self.resync()
        if start is None or start not in vault.notes:
            hit = vault.resolve(start) if start else None
            start = hit or max(vault.notes, key=lambda i: vault.notes[i].stamp.mtime)
        self.open(start)
        self.pane.flash("hold Esc for all keys · cmd+p opens notes · i to type" if cfg.vim
                        else "hold Esc for all keys · ctrl+p opens notes · [[ links them")

    # --- layout --------------------------------------------------------------------------
    def layout(self, cols: int, rows: int) -> None:
        self.cols, self.rows = cols, rows
        g = round(cols * self.split)
        g = max(MIN_GRAPH_COLS, min(g, cols - 1 - MIN_EDITOR_COLS))
        self.graph_cols = max(1, min(g, cols - 2))
        r = round(rows * self.vsplit)
        self.graph_rows = max(1, min(max(MIN_GRAPH_ROWS, r), rows - MIN_FILES_ROWS))
        self.pane.resize(self.graph_cols + 1, cols - self.graph_cols - 1, rows)

    # --- notes ---------------------------------------------------------------------------
    def resync(self, origin: str | None = None) -> None:
        """The vault's notes or links changed: update the graph (animated) and the file tree."""
        self.graph.sync(*self.vault.graph(), origin=origin)
        self.files.refresh()
        self.pane.forget_missing()

    def open(self, nid: str, record: bool = True) -> None:
        if nid == self.pane.note:
            return
        self.save()
        note = self.vault.notes.get(nid)
        if note is None:
            return
        self.pane.load(nid, note.text)
        self._seen_version = self.pane.doc.version
        self.graph.set_active(nid)
        if record:
            del self.history[self.hist_i + 1 :]
            self.history.append(nid)
            self.hist_i = len(self.history) - 1
        self._refresh_meta()

    def go(self, step: int) -> None:
        i = self.hist_i + step
        while 0 <= i < len(self.history) and self.history[i] not in self.vault.notes:
            i += step
        if 0 <= i < len(self.history):
            self.hist_i = i
            self.open(self.history[i], record=False)

    def follow(self, target: str | None) -> None:
        if not target:
            self.pane.flash("No link under the cursor")
            return
        nid = self.vault.resolve(target)
        if nid is None:
            self.sync_links()  # make sure the graph knows the link before the note appears
            nid = self.vault.create(target)
            self.resync(self.pane.note)
            self.pane.flash(f"Created “{nid}”")
        self.open(nid)

    def create(self, name: str) -> None:
        nid = self.vault.create(name)
        self.resync(self.pane.note)
        self.open(nid)
        self.pane.flash(f"Created “{nid}”")

    def save(self) -> None:
        p = self.pane
        if p.note is None or not p.dirty:
            return
        text = p.doc.text
        try:
            self.vault.save(p.note, text)
        except OSError as e:
            p.flash(f"Could not save: {e.strerror} · your edits are kept, retrying")
            self.save_due = self.now + SAVE_RETRY
            return
        p.saved_text = text
        self.save_due = None
        self.sync_links()

    def save_or_rescue(self) -> str | None:
        """The last chance before exiting: save, and if that fails, put the text where the user
        can find it. Returns what to tell them, if anything."""
        self.save()
        p = self.pane
        if p.note is None or not p.dirty:
            return None
        text = p.doc.text
        try:
            self.vault.save(p.note, text)
            return None
        except OSError as e:
            why = e.strerror
        folder = config.xdg_dir("XDG_STATE_HOME", ".local/state") / "unsaved"
        path = folder / f"{p.note.replace('/', ' - ')} {time.strftime('%Y-%m-%d %H%M%S')}.md"
        text = text if text.endswith("\n") else text + "\n"
        try:
            folder.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        except OSError as e:
            return f"could not save “{p.note}” ({why}), nor keep a copy ({e.strerror}). Your text:\n\n{text}"
        return f"could not save “{p.note}” ({why}). Your text is in {path}"

    def sync_links(self) -> None:
        """Push the editor's text into the vault model and animate any link changes."""
        self.sync_due = None
        p = self.pane
        if p.note is None:
            return
        if self.vault.set_text(p.note, p.text_for_links()):
            self.resync(p.note)
            self._refresh_meta()

    def rescan(self) -> None:
        self.scan_due = self.now + RESCAN_EVERY
        changed = self.vault.scan()
        if not changed:
            return
        p = self.pane
        if p.note in changed:
            disk = self.vault.notes.get(p.note)
            if disk is not None and not p.dirty and disk.text != p.doc.text:
                p.replace_text(disk.text)
                self._seen_version = p.doc.version
                p.flash("Reloaded: changed on disk")
            elif disk is not None and p.dirty:
                self.vault.set_text(p.note, p.text_for_links())
                p.flash("Changed on disk; keeping your edits")
        self.resync(p.note)
        self._refresh_meta()

    def _refresh_meta(self) -> None:
        p = self.pane
        p.backlinks = len(self.vault.backlinks(p.note)) if p.note else 0
        p.can_back = self.hist_i > 0
        p.can_forward = self.hist_i < len(self.history) - 1
        linked: set[str] = set()
        if p.note in self.vault.notes:
            linked = {n for t in self.vault.notes[p.note].links if (n := self.vault.resolve(t))}
            linked |= set(self.vault.backlinks(p.note))
        self.files.set_active(p.note, linked)

    def peek_key(self) -> str | None:
        p = self.pane
        if self.files.hover:
            return self.files.hover
        target = p.hover_link or (p.link_under_cursor() if p.focused and not p.doc.selection() else None)
        if not target:
            return None
        return self.vault.resolve(target) or UNRESOLVED + target.lower()

    # --- export --------------------------------------------------------------------------
    def export_picture(self) -> Path | None:
        focused, self.graph.focused = self.graph.focused, False  # no focus styling in the picture
        try:
            path = save_png(self.graph.render(), stamp_path(self.export_dir, ".png"))
        except OSError as e:
            self.pane.flash(f"Could not save picture: {e.strerror}")
            return None
        finally:
            self.graph.focused = focused
        self.pane.flash(f"Saved {_short(path)}")
        return path

    def toggle_recording(self) -> None:
        rec = self.recorder
        if rec is None:
            c = self.config
            self.recorder = Recorder(time.monotonic(), c.gif_fps, c.gif_max_width, c.gif_max_seconds)
            self.graph.wake = True
            self.pane.flash("Recording the graph… F6 to stop")
            return
        self.recorder = None
        if not rec.frames:
            self.pane.flash("Nothing recorded")
            return
        self.encoding += 1
        self.pane.flash(f"Encoding GIF ({len(rec.frames)} frames)…")
        rec.save_async(stamp_path(self.export_dir, ".gif"), time.monotonic(), self._exported.append)

    def record_frame(self, rgba: np.ndarray) -> None:
        if self.recorder is not None:
            self.recorder.add(rgba, time.monotonic())
            if self.recorder.full:
                self.toggle_recording()

    def _collect_exports(self) -> None:
        while self._exported:
            result = self._exported.pop(0)
            self.encoding -= 1
            if isinstance(result, Exception):
                self.pane.flash(f"Could not save GIF: {result}")
            else:
                self.pane.flash(f"Saved {_short(result)}")

    # --- input ---------------------------------------------------------------------------
    def on_event(self, ev: str | Paste | Repeat | Release) -> bool:
        """A key, repeat, release or paste from the terminal. Returns False to quit.

        Esc is held back until it is released: a tap does what Esc does, holding it shows the
        cheatsheet until it is let go. Another key while Esc is down counts the Esc as a tap."""
        now = time.monotonic()
        if isinstance(ev, Release):
            if ev.key == "esc" and self.esc_down is not None:
                self.esc_down = None
                if self.sheet == "held":
                    self.sheet = "closed"
                else:
                    return self.on_key("esc")
            return True
        if isinstance(ev, Repeat):
            return True if ev.key == "esc" else self.on_event(ev.key)
        if ev == "esc":
            if self.sheet == "open":
                self.sheet = "closed"
                return True
            if self.key_events:
                self.esc_down = now
                return True
            # No release events: a held Esc arrives as a quick run of Escs.
            self.esc_run = self.esc_run + 1 if now - self.last_esc < REPEAT_GAP else 1
            self.last_esc = now
            if self.esc_run >= 3:
                self.sheet = "held"
                return True
            return True if self.sheet == "held" else self.on_key(ev)
        if self.esc_down is not None:
            self.esc_down = None
            if self.sheet != "held":
                self.on_key("esc")  # Esc tapped, then this key before Esc came up
        if self.sheet != "closed":
            self.sheet = "closed"  # any key closes the sheet
            return True
        return self.on_key(ev)

    def on_key(self, key: str | Paste) -> bool:
        """Returns False to quit."""
        p = self.pane
        if key == "ctrl+q":
            return False
        if p.prompt is not None:
            answer = p.prompt_key(key)
            if answer:
                self.answer(answer)
            return True
        if p.switcher is not None:
            result = p.switcher_key(key)
            if result:
                self.open(result[1]) if result[0] == "open" else self.create(result[1])
            return True
        if self.pane_prefix:
            self.pane_prefix = False
            if isinstance(key, str) and len(key) == 1:
                self.switch_pane(key)
            return True
        cmd = command(key, p.vim is not None)
        if cmd in ("open", "new"):
            self.set_focus("editor")
            p.open_switcher(create=cmd == "new")
        elif cmd == "keys":
            self.sheet = "open"
        elif cmd == "rename":
            if p.note:
                name = p.note.rsplit("/", 1)[-1]
                p.open_prompt("rename", p.note, f"Rename “{name}”", name)
        elif cmd == "graph":
            self.set_focus("editor" if self.focus == "graph" else "graph")
        elif cmd == "files":
            self.set_focus("editor" if self.focus == "files" else "files")
        elif cmd == "picture":
            self.export_picture()
        elif cmd == "record":
            self.toggle_recording()
        elif cmd == "save":
            self.save()
            p.flash("Saved")
        elif cmd in ("back", "forward"):
            self.go(-1 if cmd == "back" else 1)
        elif self.focus == "graph":
            self.graph_key(key)
        elif self.focus == "files":
            self.files_key(key)
        elif cmd == "follow":
            self.follow(p.link_under_cursor())
        else:
            for out in p.on_key(key):
                if isinstance(out, Action):
                    if not self.vim_action(out):
                        return False
                else:
                    self.clipboard_out += osc52_copy(p.clipboard)
                    # ctrl+c quits in most terminal apps; say what happened instead
                    p.flash("Copied" if out == "copy" else "Copied the line · ctrl+q quits")
        return True

    def vim_action(self, a: Action) -> bool:
        """Carry out what a vim key asked for. Returns False to quit."""
        if a.kind == "save":
            self.save()
            self.pane.flash("Saved")
        elif a.kind in ("quit", "savequit"):
            return False  # quitting always saves
        elif a.kind == "open":
            nid = self.vault.resolve(a.arg)
            self.open(nid) if nid else self.create(a.arg)
        elif a.kind == "rename" and self.pane.note:
            self.pane.open_prompt("rename", self.pane.note, "Rename", a.arg)
            self.answer(self.pane.prompt)
            if self.pane.prompt is not None:  # :rename has no box to show an error in
                self.pane.flash(self.pane.prompt.error)
                self.pane.prompt = None
        elif a.kind == "follow":
            self.follow(self.pane.link_under_cursor())
        elif a.kind in ("back", "forward"):
            self.go(-1 if a.kind == "back" else 1)
        elif a.kind == "pane":
            self.switch_pane(a.arg)
        elif a.kind == "yanked":
            self.clipboard_out += osc52_copy(self.pane.clipboard)
        return True

    def switch_pane(self, d: str) -> None:
        """ctrl+w h j k l: the pane in that direction (files are left and below the graph)."""
        to = {("editor", "h"): "files", ("graph", "j"): "files", ("files", "k"): "graph",
              ("editor", "w"): "files", ("files", "w"): "graph", ("graph", "w"): "editor"}
        self.set_focus("editor" if d == "l" else to.get((self.focus, d), self.focus))

    # --- notes and folders ---------------------------------------------------------------
    def ask(self, op: str) -> None:
        """Ask for a name (or a yes/no) for a file operation on the file browser's selection."""
        folder = self.files.target_folder()
        place = f"“{folder}”" if folder else "the vault"
        row = self.files.selected()
        if op == "a":
            self.pane.open_prompt("new_note", folder, f"New note in {place}")
        elif op == "A":
            self.pane.open_prompt("new_folder", folder, f"New folder in {place}")
        elif op == "r" and row:
            self.pane.open_prompt("rename", row.key, f"Rename “{row.label}”", row.label, row.folder)
        elif op == "d" and row:
            what = "folder" if row.folder else "note"
            self.pane.open_prompt("trash", row.key, f"Move the {what} “{row.label}” to .trash?", folder=row.folder)

    def answer(self, p) -> None:  # noqa: ANN001 - a pane.Prompt
        """The answer to a prompt. On success the prompt closes; on failure it shows why."""
        self.save()  # file operations work on what is on disk
        try:
            if p.kind == "new_note":
                nid = self.vault.create_at(p.key, p.input)
                self.resync(self.pane.note)
                self.set_focus("editor")
                self.open(nid)
                msg = f"Created “{nid}”"
            elif p.kind == "new_folder":
                path = p.input if "/" in p.input or not p.key else f"{p.key}/{p.input}"
                fid = self.vault.create_folder(path)
                self.files.select(True, fid)
                msg = f"Created the folder “{fid}”"
            elif p.kind == "rename" and not p.folder:
                new, updated = self.vault.rename_note(p.key, p.input)
                self.moved({p.key: new})
                self.files.select(False, new)
                msg = _renamed(new, updated)
            elif p.kind == "rename":
                new, moved, updated = self.vault.rename_folder(p.key, p.input)
                self.files.rename_folder(p.key, new)
                self.moved(moved)
                self.files.select(True, new)
                msg = _renamed(new, updated)
            else:
                gone = self.vault.trash(p.key, p.folder)
                if self.pane.note in gone:
                    self.pane.note = None
                    self.history = [h for h in self.history if h not in gone]
                    self.hist_i = len(self.history) - 1
                    nxt = self.history[-1] if self.history else next(iter(self.vault.notes), None)
                    if nxt is None:
                        self.vault.save("Welcome", "# Welcome\n")
                        self.open("Welcome")
                    else:
                        self.open(nxt, record=False)
                self.resync(self.pane.note)
                self._refresh_meta()
                msg = f"Moved “{p.key.rsplit('/', 1)[-1]}” to .trash"
        except (OSError, ValueError) as e:
            p.error = str(e.strerror if isinstance(e, OSError) and e.strerror else e)
            return
        self.pane.prompt = None
        self.pane.flash(msg)

    def moved(self, moved: dict[str, str]) -> None:
        """Notes moved (old id -> new id): follow them in the graph, the history and the editor."""
        for old, new in moved.items():
            self.graph.rename_key(old, new)
            self.history = [new if h == old else h for h in self.history]
            if self.pane.note == old:
                self.pane.note = new
                self.graph.set_active(new)
        # The open note's own links may have been rewritten on disk.
        note = self.vault.notes.get(self.pane.note or "")
        if note is not None and note.text != self.pane.doc.text:
            self.pane.doc.set_text(note.text)
            self.pane.saved_text = note.text
            self._seen_version = self.pane.doc.version
        self.resync(self.pane.note)
        self._refresh_meta()

    def graph_key(self, key: str | Paste) -> None:
        if key == "ctrl+w" and self.pane.vim:
            self.pane_prefix = True
        elif key in ("esc", "tab", "i"):
            self.set_focus("editor")
        elif key == "enter" and self.graph.hover is not None:
            self.open(self.graph.keys[self.graph.hover])
        elif key == "p":
            self.export_picture()
        elif key == "g":
            self.toggle_recording()
        elif isinstance(key, str):
            self.graph.on_key(key)

    def files_key(self, key: str | Paste) -> None:
        if key in ("esc", "tab"):
            self.set_focus("editor")
        elif key == "ctrl+w" and self.pane.vim:
            self.pane_prefix = True
        elif key in ("a", "A", "r", "d", "f2", "delete"):
            self.ask({"f2": "r", "delete": "d"}.get(key, key))  # type: ignore[arg-type]
        elif isinstance(key, str):
            nid = self.files.on_key(key)
            if nid:
                self.open(nid)
                if key == "enter":
                    self.set_focus("editor")

    def set_focus(self, focus: str) -> None:
        self.focus = focus
        self.pane.focused = focus == "editor"
        self.pane.mode = focus
        self.graph.focused = focus == "graph"
        self.files.focused = focus == "files"
        self.pane.update_completion()

    def region(self, col: int, row: int) -> str:
        if col == self.graph_cols:
            return "cols"
        if col > self.graph_cols:
            return "editor"
        if row < self.graph_rows:
            return "graph"
        return "rows" if row == self.graph_rows else "files"

    def on_mouse(self, m: Mouse, col: int, row: int, gx: int, gy: int) -> None:
        """col/row: cell under the pointer; gx/gy: pointer in graph render pixels."""
        if m.leave:
            # The pointer left the window: nothing is under it any more (a drag keeps going).
            if self.dragging is None and self.graph.drag is None and not self.pane._drag:
                self.graph.hover = self.files.hover = self.pane.hover_link = None
            return
        if self.sheet != "closed":
            if m.press and not m.motion:
                self.sheet = "closed"  # a click closes the sheet, and does nothing else
            return
        click = m.press and not m.motion and m.button == 0 and not m.wheel
        if m.press and not m.motion and m.button in (8, 9):  # mouse back / forward buttons
            self.go(-1 if m.button == 8 else 1)
            return
        if self.dragging:
            if m.motion and self.dragging == "cols":
                self.split = (col + 0.5) / max(1, self.cols)
            elif m.motion:
                self.vsplit = (row + 0.5) / max(1, self.rows)
            elif not m.press:
                self.dragging = None
            self.layout(self.cols, self.rows)
            return
        region = "graph" if self.graph.drag is not None else self.region(col, row)
        if self.pane._drag:
            region = "editor"
        if region != "graph" and self.graph.hover is not None:
            self.graph.hover = None
        if region != "files":
            self.files.hover = None
        if region != "editor":
            self.pane.hover_link = None

        if region in ("cols", "rows"):
            if click:
                self.dragging = region
        elif region == "graph":
            gm = Mouse(gx, gy, m.button, m.press, m.motion, m.wheel, m.shift, m.alt, m.ctrl)
            _, clicked = self.graph.on_mouse(gm)
            if clicked:
                if clicked.startswith(UNRESOLVED):
                    self.follow(self.graph.names[self.graph.index[clicked]])
                else:
                    self.open(clicked)
                self.set_focus("editor")
        elif region == "files":
            nid = self.files.on_mouse(m, row - self.graph_rows)
            if nid:
                self.open(nid)
                self.set_focus("editor")
        else:
            if click and self.focus != "editor":
                self.set_focus("editor")
            action = self.pane.on_mouse(m, col - self.pane.x0, row)
            if action == "back":
                self.go(-1)
            elif action == "forward":
                self.go(1)
            elif action == "follow":
                self.follow(self.pane.link_under_cursor())
            elif action and ":" in action:
                kind, arg = action.split(":", 1)
                self.open(arg) if kind == "open" else self.create(arg)

    def pointer_shape(self, col: int, row: int) -> str:
        region = self.dragging or self.region(col, row)
        if region == "cols":
            return "ew-resize"
        if region == "rows":
            return "ns-resize"
        if region == "graph":
            return "pointer" if self.graph.hover is not None and self.graph.drag is None else "default"
        if region == "files":
            i = self.files.top + row - self.graph_rows - 1
            return "pointer" if 0 <= i < len(self.files.rows) else "default"
        p = self.pane
        if p.hover_link or (row == 0 and col - p.x0 in (2, 3)):
            return "pointer"
        return "text" if 2 <= row < self.rows - 1 and not p.switcher else "default"

    # --- per-frame -----------------------------------------------------------------------
    def tick(self) -> None:
        """Timers: live link sync, autosave, disk rescans."""
        self.now = now = time.monotonic()
        p = self.pane
        if self.esc_down is not None and now - self.esc_down >= HOLD and self.sheet == "closed":
            self.sheet = "held"
        if not self.key_events and self.sheet == "held" and now - self.last_esc > REPEAT_GAP * 2:
            self.sheet = "closed"  # the Esc repeats stopped: it was let go
        self._collect_exports()
        p.recording = self.recorder.elapsed if self.recorder else None
        if p.doc.version != self._seen_version:
            self._seen_version = p.doc.version
            self.sync_due = now + LINK_SYNC_DELAY
            self.save_due = now + self.config.autosave
        if self.sync_due is not None and now >= self.sync_due:
            self.sync_links()
        if self.save_due is not None and now >= self.save_due:
            self.save()
        if now >= self.scan_due:
            self.rescan()
        self.graph.set_peek(self.peek_key())

    def next_timer(self) -> float:
        due = [t for t in (self.sync_due, self.save_due, self.scan_due) if t is not None]
        if self.pane.message:
            due.append(self.pane.message_t + 4.05)
        if self.encoding or self.recorder:
            due.append(self.now + 0.25)  # REC timer, encoder results
        if self.esc_down is not None:
            due.append(self.esc_down + HOLD)
        if not self.key_events and self.sheet == "held":
            due.append(self.last_esc + REPEAT_GAP * 2 + 0.01)
        due = [t for t in due if t > self.now] or [self.now + RESCAN_EVERY]
        return min(due) - time.monotonic()

    def sheet_image(self, w: int, h: int, dpr: float) -> np.ndarray:
        """The cheatsheet as an image the size of the window (`w` x `h` pixels)."""
        return cheatsheet.render(theme(), w, h, dpr, self.pane.vim is not None, self.sheet == "held")

    def draw_text(self) -> tuple[list[Surface], tuple[int, int] | None]:
        t = theme()
        blank = Style(t.foreground, t.base)
        divider = Surface(self.graph_cols, 0, 1, self.rows, blank)
        line = Style(t.accent if self.dragging == "cols" else t.divider, t.base)
        for y in range(self.rows):
            divider.put(0, y, "┤" if y == self.graph_rows else "│", line)
        files = Surface(0, self.graph_rows, self.graph_cols, self.rows - self.graph_rows, blank)
        self.files.draw(files, self.dragging == "rows")
        pane = Surface(self.pane.x0, 0, self.pane.w, self.rows, blank)
        cur = self.pane.draw(pane)
        if cur is not None:
            cur = (cur[0] + self.pane.x0, cur[1])
        return [divider, files, pane], cur


# --- entry points ----------------------------------------------------------------------------


def _renamed(new: str, updated: int) -> str:
    return f"Renamed to “{new}” · links updated in {plural(updated, 'note')}" if updated else f"Renamed to “{new}”"


def _short(path: Path) -> str:
    """File name first, then a shortened folder: the name is what people look for."""
    folder = config.tilde(path.parent)
    if len(folder) > 28:
        folder = "…/" + "/".join(folder.split("/")[-2:])
    return f"{path.name} in {folder}"


def _measure(term: Terminal, fallback: tuple[int, int] | None) -> TermSize:
    size = term.size()
    if (size.width == 0 or size.height == 0) and fallback:
        size = TermSize(size.cols, size.rows, *fallback)
    if size.width == 0:
        raise SystemExit("Terminal does not report its pixel size; cannot size the graph.")
    return size


def interactive(vault: Vault, args: argparse.Namespace, cfg: Config) -> None:
    if not (sys.stdin.isatty() and sys.stdout.isatty()):
        raise SystemExit("Needs an interactive terminal (try --snapshot out.png for headless).")

    app = App(vault, args.open, args.export_dir, cfg)
    unsaved: list[str] = []  # what to say once the terminal is back to normal
    try:
        _interactive(app, args, unsaved)
    finally:
        for msg in unsaved:
            print(f"lethyn: {msg}", file=sys.stderr)
    if unsaved:
        raise SystemExit(1)


def _interactive(app: App, args: argparse.Namespace, unsaved: list[str]) -> None:
    with Terminal() as term:
        caps = probe(term)
        if not caps.graphics:
            raise SystemExit(
                "This terminal does not speak the Kitty graphics protocol.\n"
                "Run it in kitty, Ghostty or WezTerm (not inside tmux/screen)."
            )
        transport = args.transport if args.transport != "auto" else ("shm" if caps.shm else "direct")
        render_scale = args.scale or (1.0 if transport == "shm" else 0.5)
        canvas = KittyCanvas(transport)
        diff = ScreenDiff()
        size = _measure(term, caps.pixel_size)

        def relayout() -> None:
            nonlocal size
            size = _measure(term, caps.pixel_size)
            app.layout(size.cols, size.rows)
            # Scale the graph's text and strokes with the terminal font (a ~17px cell is 1x).
            dpr = args.dpr or max(1.0, min(4.0, size.cell_h / 17))
            w = round(app.graph_cols * size.cell_w * render_scale)
            h = round(app.graph_rows * size.cell_h * render_scale)
            app.graph.resize(max(1, w), max(1, h), dpr * render_scale)

        def cell_of(m: Mouse) -> tuple[int, int, int, int]:
            if caps.pixel_mouse:
                col, row = int(m.x / size.cell_w), int(m.y / size.cell_h)
                gx, gy = round(m.x * render_scale), round(m.y * render_scale)
            else:  # cell coordinates: aim at the centre of the cell
                col, row = m.x, m.y
                gx = round((m.x + 0.5) * size.cell_w * render_scale)
                gy = round((m.y + 0.5) * size.cell_h * render_scale)
            return col, row, gx, gy

        # SIGWINCH -> self-pipe, so select() wakes up on resize.
        sig_r, sig_w = os.pipe()
        os.set_blocking(sig_w, False)
        signal.set_wakeup_fd(sig_w)
        signal.signal(signal.SIGWINCH, lambda *_: None)

        input_log = os.environ.get("LETHYN_INPUT_LOG")  # debugging aid: raw input bytes
        relayout()
        app.key_events = caps.key_events
        term.mouse(True)
        cursor_shape = 5  # blinking bar cursor, like a GUI editor (a block in vim's normal mode)
        term.write(b"\x1b[5 q")
        overlay = False  # the cheatsheet image is up
        frame_dt = 1 / (args.fps or app.config.fps)
        last_frame = time.perf_counter() - frame_dt
        last_split = (app.graph_cols, app.graph_rows)
        moving, pending, full = True, b"", True
        try:
            while True:
                wait = app.next_timer()
                if moving:
                    wait = min(wait, max(0.0, last_frame + frame_dt - time.perf_counter()))
                data, signalled = term.read(max(0.0, wait), (sig_r,))
                if signalled:
                    os.read(sig_r, 1024)
                    relayout()
                    full = True
                if data:
                    if input_log:
                        with open(input_log, "a") as f:
                            f.write(f"{data!r}\n")
                    events, pending = parse_input(pending + data)
                    for ev in events:
                        if isinstance(ev, Mouse):
                            col, row, gx, gy = cell_of(ev)
                            app.on_mouse(ev, col, row, gx, gy)
                            shape = app.pointer_shape(col, row)
                            if not ev.leave and shape != app.pointer:
                                app.pointer = shape
                                term.write(b"\x1b]22;" + shape.encode() + b"\x1b\\")
                        elif not app.on_event(ev):
                            return
                    moving = True
                if (app.graph_cols, app.graph_rows) != last_split:
                    last_split = (app.graph_cols, app.graph_rows)
                    relayout()
                    full = True
                app.tick()
                moving = moving or app.graph.wake or app.files.animating()
                if app.pane.message and time.monotonic() - app.pane.message_t > 4:
                    app.pane.message = ""

                # The text side is redrawn on every wake-up; row diffing keeps the output small.
                now = time.perf_counter()
                out = b"\x1b[?2026h"
                if full:
                    out += b"\x1b[2J"
                    diff.invalidate()
                # Behind the cheatsheet the graph holds still, blurred.
                sheet = app.sheet != "closed"
                sheet_changed = sheet != overlay
                if sheet_changed:
                    app.graph.set_blur(4.0 if sheet else 0.0)
                if full or sheet_changed or (not sheet and moving and now - last_frame >= frame_dt):
                    dt = min(now - last_frame, 0.1)
                    if not sheet:
                        moving = app.graph.update(dt)
                    rgba = app.graph.render()
                    out += canvas.frame(rgba, 0, 0, app.graph_cols, app.graph_rows)
                    app.record_frame(rgba)
                    app.graph.fps = 1 / max(dt, 1e-3)
                    last_frame = now
                if sheet and (sheet_changed or full):
                    dpr = args.dpr or max(1.0, min(4.0, size.cell_h / 17))
                    out += canvas.overlay(app.sheet_image(size.width, size.height, dpr), size.cols, size.rows)
                elif not sheet and overlay:
                    out += canvas.remove_overlay()
                overlay = sheet
                surfaces, cur = app.draw_text()
                for s in surfaces:
                    out += diff.flush(s)
                if cur is not None and not sheet:
                    out += f"\x1b[{cur[1] + 1};{cur[0] + 1}H\x1b[?25h".encode()
                else:
                    out += b"\x1b[?25l"
                if app.pane.cursor_shape() != cursor_shape:
                    cursor_shape = app.pane.cursor_shape()
                    out += f"\x1b[{cursor_shape} q".encode()
                out += app.clipboard_out + b"\x1b[?2026l"
                app.clipboard_out = b""
                term.write(out)
                full = False
        finally:
            signal.set_wakeup_fd(-1)
            if msg := app.save_or_rescue():
                unsaved.append(msg)
            term.write(b"\x1b]22;default\x1b\\")


def snapshot(vault: Vault, args: argparse.Namespace, cfg: Config) -> None:
    """Headless: settle the layout and write a PNG. Handy for tuning without a Kitty terminal."""
    import skia

    w, h = (int(v) for v in args.size.split("x"))
    view = GraphView(w, h, args.dpr or 2.0)
    view.sync(*vault.graph())
    view.show_labels = cfg.labels
    view.color_groups = cfg.color_folders and not args.no_groups
    if args.snapshot.lower().endswith(".gif"):
        # The layout unfolding from its initial spiral, as an animation.
        rec = Recorder(0.0)
        t = 0.0
        for _ in range(round(args.seconds * 30)):
            view.update(1 / 30)
            rec.add(view.render(), t)
            t += 1 / 30
        rec.save(Path(args.snapshot), t)
        print(f"{len(rec.frames)} frames -> {args.snapshot}")
        return
    t0 = time.perf_counter()
    for _ in range(args.ticks):
        view.update(1 / 60)
    t_sim = (time.perf_counter() - t0) / args.ticks
    view.cam, view.zoom = view.fit_target()
    if args.open:
        view.set_active(vault.resolve(args.open) or args.open)
    # A second of animation, drawn like the app draws it, so colliding labels have faded.
    for _ in range(60):
        view.render()
        view.update(1 / 60)
    t0 = time.perf_counter()
    for _ in range(10):
        buf = view.render()
    t_render = (time.perf_counter() - t0) / 10
    skia.Image.fromarray(buf, colorType=skia.kRGBA_8888_ColorType).save(args.snapshot, skia.kPNG)
    print(f"{view.n} nodes, {len(view.edges)} edges | step+anim {t_sim * 1e3:.2f} ms | "
          f"render {t_render * 1e3:.1f} ms @ {w}x{h} -> {args.snapshot}")


def _version() -> str:
    from importlib.metadata import PackageNotFoundError, version

    try:
        return version("lethyn")
    except PackageNotFoundError:
        return "dev"


def default_demo_dir() -> Path:
    return config.xdg_dir("XDG_CACHE_HOME", ".cache") / "demo-vault"


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(
        prog="lethyn", description="Markdown vault editor with a live, animated link graph (Kitty graphics)."
    )
    p.add_argument("--version", action="version", version=f"%(prog)s {_version()}")
    p.add_argument("vault", nargs="?", type=Path, help="folder of Markdown notes (default: a generated demo vault)")
    p.add_argument("--open", metavar="NOTE", help="note to open first (default: most recently edited)")
    p.add_argument("--demo-extra", type=int, default=0, help="demo vault: add N random notes (stress test)")
    p.add_argument("--config", type=Path, metavar="FILE",
                   help=f"settings file (default: {config.tilde(config.default_path())}, or $LETHYN_CONFIG)")
    p.add_argument("--init-config", action="store_true",
                   help="write a settings file listing every option at its default, then exit")
    p.add_argument("--fps", type=float, help="graph frame rate (default: 60)")
    p.add_argument("--transport", choices=["auto", "shm", "direct"], default="auto")
    p.add_argument("--scale", type=float, default=0, help="graph render resolution (default: 1 shm, 0.5 direct)")
    p.add_argument("--dpr", type=float, default=0, help="graph UI scale; default guesses from cell height")
    p.add_argument("--export-dir", type=Path, help="where F5/F6 save pictures and GIFs (default: ~/Pictures)")
    p.add_argument("--transparent", action=argparse.BooleanOptionalAction,
                   help="let the terminal background show through (overrides the settings file)")
    p.add_argument("--snapshot", metavar="FILE",
                   help="render the graph headlessly to .png (settled) or .gif (unfolding)")
    p.add_argument("--seconds", type=float, default=4.0, help="length of a --snapshot .gif")
    p.add_argument("--size", default="2400x1500", help="snapshot size WxH")
    p.add_argument("--ticks", type=int, default=300, help="snapshot simulation ticks")
    p.add_argument("--no-groups", action="store_true", help="snapshot: don't colour by folder")
    args = p.parse_args(argv)

    if args.init_config:
        target = (args.config or config.default_path()).expanduser()
        try:
            config.write_template(target)
        except (ConfigError, OSError) as e:
            raise SystemExit(f"lethyn: {e}") from None
        print(f"Wrote {config.tilde(target)}: every setting is listed there, commented out.")
        return
    try:
        cfg = config.load(args.config)
    except ConfigError as e:
        raise SystemExit(f"lethyn: {e}") from None
    if args.transparent is not None:
        cfg = replace(cfg, theme=replace(cfg.theme, transparent=args.transparent))
    set_theme(cfg.theme)

    root = args.vault
    if root is None:
        root = default_demo_dir()
        if not root.exists() or args.demo_extra:
            write_demo_vault(root, extra=args.demo_extra)
    if not root.is_dir():
        raise SystemExit(f"Not a folder: {root}")
    vault = Vault(root)
    if args.snapshot:
        snapshot(vault, args, cfg)
    else:
        interactive(vault, args, cfg)

