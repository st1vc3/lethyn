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

from . import config
from .config import Config, ConfigError
from .export import Recorder, export_dir, save_png, stamp_path
from .files import FileTree
from .graph import GraphView
from .kitty import KittyCanvas, Mouse, Paste, Terminal, TermSize, osc52_copy, parse_input, probe
from .pane import EditorPane
from .screen import ScreenDiff, Style, Surface
from .theme import set_theme, theme
from .vault import UNRESOLVED, Vault, write_demo_vault

LINK_SYNC_DELAY = 0.25  # s after the last keystroke before links are re-read
RESCAN_EVERY = 2.0
MIN_GRAPH_COLS, MIN_EDITOR_COLS = 16, 30
MIN_GRAPH_ROWS, MIN_FILES_ROWS = 4, 4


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
        self.pane = EditorPane(vault, cfg.max_width)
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

        if not vault.notes:
            vault.save("Welcome", "# Welcome\n\nStart writing. Type [[ to link to another note.\n")
        self.resync()
        if start is None or start not in vault.notes:
            hit = vault.resolve(start) if start else None
            start = hit or max(vault.notes, key=lambda i: vault.notes[i].mtime)
        self.open(start)
        self.pane.flash("F1 shows all keys · ctrl+p opens notes · [[ links them")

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
            p.flash(f"Could not save: {e.strerror}")
            return
        p.saved_text = text
        self.save_due = None
        self.sync_links()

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
                p.doc.set_text(disk.text)
                p.saved_text = disk.text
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
    def on_key(self, key: str | Paste) -> bool:
        """Returns False to quit."""
        p = self.pane
        if key == "ctrl+q":
            return False
        if p.switcher is not None:
            result = p.switcher_key(key)
            if result:
                self.open(result[1]) if result[0] == "open" else self.create(result[1])
            return True
        if p.help:
            p.help = False  # any key just closes the help
            return True
        if key in ("ctrl+p", "ctrl+o", "ctrl+n"):
            self.set_focus("editor")
            p.open_switcher(create=key == "ctrl+n")
        elif key in ("f1", "ctrl+/", "ctrl+?"):
            p.help = True
        elif key == "ctrl+g":
            self.set_focus("editor" if self.focus == "graph" else "graph")
        elif key in ("ctrl+e", "ctrl+shift+e"):
            self.set_focus("editor" if self.focus == "files" else "files")
        elif key == "f5":
            self.export_picture()
        elif key == "f6":
            self.toggle_recording()
        elif key == "ctrl+s":
            self.save()
            p.flash("Saved")
        elif key in ("ctrl+alt+left", "ctrl+-"):
            self.go(-1)
        elif key in ("ctrl+alt+right", "ctrl+shift+-", "ctrl+_"):
            self.go(1)
        elif self.focus == "graph":
            self.graph_key(key)
        elif self.focus == "files":
            self.files_key(key)
        elif key in ("ctrl+enter", "ctrl+]", "alt+enter", "f12"):
            self.follow(p.link_under_cursor())
        else:
            copied = p.on_key(key)
            if copied:
                self.clipboard_out += osc52_copy(p.clipboard)
                # ctrl+c quits in most terminal apps; say what happened instead
                p.flash("Copied" if copied == "copy" else "Copied the line · ctrl+q quits")
        return True

    def graph_key(self, key: str | Paste) -> None:
        if key in ("esc", "tab", "i"):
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
        due = [t for t in due if t > self.now] or [self.now + RESCAN_EVERY]
        return min(due) - time.monotonic()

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
        term.mouse(True)
        term.write(b"\x1b[5 q")  # blinking bar cursor, like a GUI editor
        frame_dt = 1 / (args.fps or cfg.fps)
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
                            if shape != app.pointer:
                                app.pointer = shape
                                term.write(b"\x1b]22;" + shape.encode() + b"\x1b\\")
                        elif not app.on_key(ev):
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
                if full or (moving and now - last_frame >= frame_dt):
                    dt = min(now - last_frame, 0.1)
                    moving = app.graph.update(dt)
                    rgba = app.graph.render()
                    out += canvas.frame(rgba, 0, 0, app.graph_cols, app.graph_rows)
                    app.record_frame(rgba)
                    app.graph.fps = 1 / max(dt, 1e-3)
                    last_frame = now
                surfaces, cur = app.draw_text()
                for s in surfaces:
                    out += diff.flush(s)
                if cur is not None:
                    out += f"\x1b[{cur[1] + 1};{cur[0] + 1}H\x1b[?25h".encode()
                else:
                    out += b"\x1b[?25l"
                out += app.clipboard_out + b"\x1b[?2026l"
                app.clipboard_out = b""
                term.write(out)
                full = False
        finally:
            signal.set_wakeup_fd(-1)
            app.save()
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
        for _ in range(60):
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
    cache = Path(os.environ.get("XDG_CACHE_HOME", "~/.cache")).expanduser()
    return cache / "lethyn" / "demo-vault"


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

