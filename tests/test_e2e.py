"""End-to-end: the real app in a fake Kitty terminal, driven by real key and mouse bytes."""

from __future__ import annotations

import base64
import os
import subprocess
import time
from pathlib import Path

import numpy as np
import pytest
from harness import FakeKitty

from lethyn.theme import Theme

ACCENT = Theme().accent


@pytest.fixture
def vault(tmp_path: Path) -> Path:
    v = tmp_path / "vault"
    (v / "Notes").mkdir(parents=True)
    (v / "Home.md").write_text("# Home\n\nSee [[Other]].\n")
    (v / "Other.md").write_text("# Other\n\nBack to [[Home]].\n")
    (v / "Notes" / "Idea.md").write_text("# Idea\n")
    return v


@pytest.fixture
def run(vault: Path, tmp_path: Path):
    apps: list[FakeKitty] = []

    def start(*args: str, **kw) -> FakeKitty:
        k = FakeKitty([str(vault), "--open", "Home", "--fps", "120", "--export-dir", str(tmp_path / "out"), *args],
                      **kw)
        apps.append(k)
        k.wait_for(lambda: "Home" in k.lines()[0], 10, "the editor")
        return k

    yield start
    for k in apps:
        k.close()


def header(k: FakeKitty) -> str:
    return k.lines()[0]


def divider_col(k: FakeKitty, row: int = 2) -> int:
    return k.lines()[row].index("│")


def find_left(k: FakeKitty, label: str) -> tuple[int, int]:
    """Cell of a label in the left column (file browser)."""
    d = divider_col(k)
    for y, line in enumerate(k.lines()):
        x = line[:d].find(label)
        if x >= 0 and y > 0:
            return x, y
    raise AssertionError(f"{label!r} not in the file browser\n{k.text()}")


def find_right(k: FakeKitty, text: str) -> tuple[int, int]:
    d = divider_col(k)
    for y, line in enumerate(k.lines()):
        x = line.find(text, d)
        if x >= 0:
            return x, y
    raise AssertionError(f"{text!r} not in the editor\n{k.text()}")


def test_startup_layout_and_clean_exit(run):
    k = run()
    assert divider_col(k) == 60
    keys, img = k.image()
    assert (keys["c"], keys["r"], keys["s"], keys["v"]) == ("60", "22", "600", "440")
    assert img[..., 3].min() == 255  # opaque frame
    assert "Files" in k.lines()[22]
    assert "hold Esc for all keys" in k.status()  # where to find every key
    assert k.transports == {"shm"}
    assert k.quit() == 0
    tail = bytes(k.raw[-120:])
    assert b"\x1b[<u" in tail and b"\x1b[?1049l" in tail and b"\x1b[?25h" in tail  # terminal restored


def test_typing_a_link_with_autocomplete_saves_and_animates(run, vault):
    k = run()
    k.settle()
    frames = k.frames
    k.key("ctrl+end")
    k.type("Next: [[Ide")
    k.wait_text("Idea", 3)  # the popup
    k.key("enter")
    k.wait_text("Next: [[Idea]]")
    k.wait_for(lambda: "[[Idea]]" in (vault / "Home.md").read_text(), 4, "autosave")
    k.wait_for(lambda: k.frames > frames + 10, 3, "the link animation")


def test_new_note_follow_link_creates_file_and_history(run, vault):
    k = run()
    k.key("ctrl+n")
    k.type("Fresh")
    k.key("enter")
    k.wait_for(lambda: "Fresh" in header(k), 3, "the new note")
    assert (vault / "Fresh.md").exists()
    k.type("[[Ghosty")
    k.key("enter")  # "+ new note" is pre-selected
    k.wait_text("[[Ghosty]]")
    k.key("left", "left", "left", "ctrl+enter")
    k.wait_for(lambda: "Ghosty" in header(k), 3, "following the link")
    assert (vault / "Ghosty.md").exists()
    k.key("ctrl+-")
    k.wait_for(lambda: "Fresh" in header(k), 3, "going back")
    k.key("ctrl+shift+-")
    k.wait_for(lambda: "Ghosty" in header(k), 3, "going forward")


def test_click_a_file_in_the_browser(run):
    k = run()
    x, y = find_left(k, "Notes")
    k.mouse(x, y)  # unfold the folder
    k.wait_for(lambda: any("Idea" in line[:60] for line in k.lines()[23:]), 3, "the folder to open")
    x, y = find_left(k, "Idea")
    k.mouse(x, y)
    k.wait_for(lambda: "Idea" in header(k), 3, "Idea to open")
    assert "Notes / Idea" in header(k)


def test_click_a_node_in_the_graph(run, vault):
    (vault / "Notes" / "Idea.md").unlink()  # exactly two notes: see below
    k = run()
    k.settle(quiet=0.6)
    _, img = k.image()
    # The open note and its link to the other note are drawn in the accent colour: the link
    # ends under the other note's disc, so the accent pixel farthest from the open note is on
    # that disc's rim, and a little further along is its middle.
    near = np.abs(img[..., :3].astype(int) - ACCENT).sum(-1) < 40
    ys, xs = np.nonzero(near)
    h, w = img.shape[:2]
    hist, xe, ye = np.histogram2d(xs, ys, bins=(w // 12, h // 12), range=((0, w), (0, h)))
    bx, by = np.unravel_index(hist.argmax(), hist.shape)
    sel = (xs >= xe[bx]) & (xs < xe[bx + 1]) & (ys >= ye[by]) & (ys < ye[by + 1])
    ax, ay = xs[sel].mean(), ys[sel].mean()
    d = np.hypot(xs - ax, ys - ay)
    far = d.argmax()
    ox, oy = round(xs[far] + (xs[far] - ax) / d[far] * 4), round(ys[far] + (ys[far] - ay) / d[far] * 4)
    k.mouse(0, 0, "move", px=(ox, oy))
    k.mouse(0, 0, "click", px=(ox, oy))
    k.wait_for(lambda: "Other" in header(k), 3, "clicking the Other node")


def test_drag_both_dividers(run):
    k = run()
    k.mouse(60, 5, "press")
    k.mouse(40, 5, "drag")
    k.mouse(40, 5, "release")
    k.wait_for(lambda: divider_col(k) == 40, 3, "the vertical divider to move")
    k.wait_for(lambda: k.image()[0]["c"] == "40", 3, "the graph to resize")
    k.mouse(10, 22, "press")
    k.mouse(10, 12, "drag")
    k.mouse(10, 12, "release")
    k.wait_for(lambda: "Files" in k.lines()[12], 3, "the horizontal divider to move")
    assert k.image()[0]["r"] == "12"


def test_editor_mouse_click_double_click_select_and_ctrl_click(run):
    k = run()
    x, y = find_right(k, "See")
    k.mouse(x + 1, y)  # between "S" and "ee"
    k.type("X")
    k.wait_text("SXee [[Other]]")
    k.key("backspace")
    k.mouse(x + 1, y)
    k.mouse(x + 1, y)  # double click selects the word
    k.type("Look at")
    k.wait_text("Look at [[Other]]")
    k.mouse(x, y, "press")
    k.mouse(x + 4, y, "drag")  # drag-select "Look"
    k.mouse(x + 4, y, "release")
    k.type("Peek")
    k.wait_text("Peek at [[Other]]")
    ox, oy = find_right(k, "Other]]")
    k.mouse(ox + 1, oy, ctrl=True)
    k.wait_for(lambda: "Other" in header(k), 3, "ctrl+click to follow")


def test_wheel_scrolls_the_editor(run, vault):
    (vault / "Long.md").write_text("\n".join(f"line {i}" for i in range(200)))
    k = run()
    k.key("ctrl+p")
    k.type("Long")
    k.key("enter")
    k.wait_text("line 0")
    k.mouse(80, 10, "wheeldown")
    k.mouse(80, 10, "wheeldown")
    k.wait_for(lambda: "line 0" not in k.text() and "line 6" in k.text(), 3, "scrolling")


def test_paste_and_copy_to_system_clipboard(run):
    k = run()
    k.key("ctrl+end")
    k.paste("pasted\ntwo lines")
    k.wait_text("two lines")
    k.key("ctrl+a", "ctrl+c")
    k.wait_text("Copied")
    osc = bytes(k.raw).rsplit(b"\x1b]52;c;", 1)[1].split(b"\x1b\\", 1)[0]
    assert base64.b64decode(osc).decode() == "# Home\n\nSee [[Other]].\npasted\ntwo lines"


def test_window_resize_relayouts(run):
    k = run()
    k.resize(80, 24)
    k.wait_for(lambda: divider_col(k) == 40, 4, "relayout after resize")
    k.wait_for(lambda: k.image()[0]["s"] == "400", 3, "a resized graph frame")
    assert "Files" in k.text()
    assert "Home" in k.lines()[0]


def test_inline_transport_when_shared_memory_is_unavailable(run):
    k = run(shm=False)
    k.wait_for(lambda: k.frames > 0, 5, "a frame")
    keys, img = k.image()
    assert k.transports == {"direct"}
    assert (keys["s"], keys["c"]) == ("300", "60")  # half resolution, same cells
    assert img.shape == (220, 300, 4)


def test_cell_mouse_when_pixel_reporting_is_unavailable(run):
    k = run(pixel_mouse=False)
    x, y = find_left(k, "Other")
    k.mouse(x, y)
    k.wait_for(lambda: "Other" in header(k), 3, "a cell-coordinate click")


def test_external_edit_reloads_the_open_note(run, vault):
    k = run()
    time.sleep(0.2)
    (vault / "Home.md").write_text("# Home\n\nChanged elsewhere.\n")
    k.wait_text("Changed elsewhere.", 5)
    k.wait_text("Reloaded", 2)


def test_export_picture_and_gif(run, tmp_path):
    k = run()
    k.key("f5")
    k.wait_for(lambda: list((tmp_path / "out").glob("*.png")), 3, "the PNG")
    k.key("f6")
    k.wait_text("REC", 2)
    k.key("ctrl+end")
    k.type("[[Idea]]")
    time.sleep(1.2)
    k.key("f6")
    k.wait_for(lambda: list((tmp_path / "out").glob("*.gif")), 10, "the GIF")
    k.wait_text("Saved graph-", 5)


def test_graph_and_files_focus_modes(run):
    k = run()
    k.key("ctrl+g")
    k.wait_text("GRAPH")
    k.key("l")  # a graph key, not typed into the note
    k.key("esc")
    k.wait_for(lambda: "GRAPH" not in k.status(), 2, "leaving graph focus")
    assert "lSee" not in k.text() and "l" not in k.lines()[4].split("See")[0].strip("│ ")
    k.key("ctrl+e")
    k.wait_text("FILES")
    k.key("home", "enter")  # first row is the Notes folder: unfolds
    k.wait_for(lambda: any("Idea" in line[:60] for line in k.lines()[23:]), 3, "keyboard unfold")


def test_help_overlay_and_wide_characters(run, vault):
    (vault / "Wide.md").write_text("# Wide\n\n日本語のノート and émoji ✓\n")
    k = run()
    k.key("f1")
    k.wait_for(lambda: k.overlay() is not None, 5, "the cheatsheet")
    k.key("x")
    k.wait_for(lambda: k.overlay() is None, 2, "the cheatsheet to close")
    assert "x" not in k.lines()[4]  # the key closed it and typed nothing
    k.key("ctrl+p")
    k.type("Wide")
    k.key("enter")
    k.wait_text("日本語のノート and émoji ✓")
    _, y = find_right(k, "and")
    cols = [k.cell(c, y).data for c in range(k.cols)]
    x = cols.index("ト")
    assert cols[x + 1] == "" and cols[x + 2 : x + 6] == [" ", "a", "n", "d"]  # wide chars take two cells


def test_transparent_setting_from_the_config_file(run):
    settings = Path(os.environ["XDG_CONFIG_HOME"]) / "lethyn" / "lethyn.yml"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text('transparent: true\ncolors:\n  status_bar: none\n  accent: "#ff8800"\n')
    k = run()
    k.settle(quiet=0.6)
    _, img = k.image()
    assert img[0, 0, 3] == 0 and img[..., 3].max() == 255  # the window shows through the graph
    assert (np.abs(img[..., :3].astype(int) - (255, 136, 0)).sum(-1) < 30).any()  # the open note, in the accent
    x, y = find_right(k, "See")
    assert k.cell(x, y).bg == "default" and k.cell(x - 2, y).bg == "default"
    assert k.cell(1, k.rows - 1).bg == "default" and k.cell(k.cols - 1, k.rows - 1).bg == "default"  # status bar
    assert k.cell(2, 30).bg == "default"  # file browser


def test_default_cells_are_painted(run):
    k = run()
    x, y = find_right(k, "See")
    assert k.cell(x, y).bg == "1e1e1e"


def test_holding_esc_shows_the_cheatsheet_until_it_is_let_go(run):
    k = run()
    k.key("ctrl+g")
    k.wait_text("GRAPH")
    k.key_down("esc")
    time.sleep(0.2)
    assert k.overlay() is None  # not held long enough yet
    k.wait_for(lambda: k.overlay() is not None, 3, "the cheatsheet")
    sheet = k.overlay()
    assert sheet.shape == (800, 1200, 4)  # the whole window, in pixels
    assert (k.overlay_keys["c"], k.overlay_keys["r"], k.overlay_keys["z"]) == ("120", "40", "1")
    assert 100 < sheet[1, 1, 3] < 255  # the window shows dimmed through
    assert sheet[400, 600, 3] == 255  # the panel
    k.send(b"\x1b[27;1:2u")  # the key repeating
    k.key_up("esc")
    k.wait_for(lambda: k.overlay() is None, 3, "the cheatsheet to close")
    time.sleep(0.2)
    assert "GRAPH" in k.status()  # holding Esc did not also leave the graph
    k.key("esc")  # a tap still does
    k.wait_for(lambda: "GRAPH" not in k.status(), 3, "leaving graph focus")


def test_without_key_release_events_a_held_esc_still_shows_the_cheatsheet(run):
    k = run(key_events=False)
    # Holding the key: the same press repeats (every 50 ms here) for as long as it is held. The
    # sheet shows while they keep coming, so keep sending until it does (polling for a sheet
    # that comes and goes after a fixed few could miss it on a slow machine).
    start = time.monotonic()
    while k.overlay() is None:
        assert time.monotonic() - start < 5, "no cheatsheet after 5 s of Esc repeats"
        k.send(b"\x1b[27u")
        time.sleep(0.05)
    k.wait_for(lambda: k.overlay() is None, 3, "the cheatsheet to close once the repeats stop")


def test_leaving_the_window_clears_the_hover(run):
    k = run()
    x, y = find_left(k, "Other")
    k.mouse(x, y, "move")
    k.wait_for(lambda: k.underlined(x, y), 3, "the hover underline")
    # kitty reports the leave at the pointer's last position, here still over the file.
    k.send(f"\x1b[<288;{x * 10 + 6};{y * 20 + 11}M".encode())  # LEAVE | MOTION
    k.wait_for(lambda: not k.underlined(x, y), 3, "the hover to clear")
    assert "Home" in header(k)  # the leave was not taken for a click or a drag


def test_new_folder_rename_and_trash_in_the_file_browser(run, vault):
    k = run()
    k.key("ctrl+e")
    k.wait_text("FILES")
    k.key("home", "A")  # the first row is the Notes folder
    k.wait_text("New folder in “Notes”", 3)
    k.type("Drafts")
    k.key("enter")
    k.wait_for(lambda: (vault / "Notes/Drafts").is_dir(), 3, "the new folder")
    k.wait_text("Drafts", 3)
    x, y = find_left(k, "Other")
    k.mouse(x, y)
    k.wait_for(lambda: "Other" in header(k), 3, "Other to open")
    k.key("f2", "ctrl+u")
    k.type("Elsewhere")
    k.key("enter")
    k.wait_for(lambda: "Elsewhere" in header(k), 3, "the rename")
    k.wait_for(lambda: "[[Elsewhere]]" in (vault / "Home.md").read_text(), 3, "the link to follow")
    assert not (vault / "Other.md").exists()
    k.key("ctrl+e")
    x, y = find_left(k, "Elsewhere")
    k.mouse(x, y)
    k.key("ctrl+e", "d")
    k.wait_text("to .trash?", 3)
    k.key("y")
    k.wait_for(lambda: (vault / ".trash/Elsewhere.md").exists(), 3, "the note in .trash")
    k.wait_for(lambda: not any("Elsewhere" in line[:60] for line in k.lines()[23:]), 3, "it to leave the browser")


def test_vim_mode_edits_saves_and_switches_panes(run, vault):
    settings = Path(os.environ["XDG_CONFIG_HOME"]) / "lethyn" / "lethyn.yml"
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text("editor:\n  vim: true\n")
    k = run()
    k.wait_text("NORMAL")
    assert b"\x1b[2 q" in bytes(k.raw)  # a block cursor
    k.type("dd")  # the cursor starts on the line after the title: "See [[Other]]."
    k.type("ggOTop")
    k.key("esc")
    k.wait_text("NORMAL", 3)
    k.type(":w")
    k.key("enter")
    k.wait_for(lambda: (vault / "Home.md").read_text() == "Top\n# Home\n\n", 3, "the save")
    k.key("super+g")  # with vim, the app's shortcuts are on cmd
    k.wait_text("GRAPH", 3)
    k.key("super+g")
    k.wait_for(lambda: "NORMAL" in k.status(), 3, "back in the editor")
    k.key("ctrl+w")
    k.type("h")
    k.wait_text("FILES", 3)
    k.key("ctrl+w")
    k.type("l")
    k.wait_for(lambda: "NORMAL" in k.status(), 3, "back in the editor")


def cpu_seconds(pid: int) -> float:
    out = subprocess.run(["ps", "-o", "time=", "-p", str(pid)], capture_output=True, text=True).stdout
    total = 0.0
    for part in out.strip().split(":"):  # [[hh:]mm:]ss.cc
        total = total * 60 + float(part or 0)
    return total


@pytest.mark.skipif(os.geteuid() == 0, reason="root can write to a read-only folder")
def test_edits_that_cannot_be_saved_are_never_lost(run, vault, tmp_path):
    state = tmp_path / "state"
    k = run(env={"XDG_STATE_HOME": str(state)})
    vault.chmod(0o555)  # saving writes a temp file next to the note, then renames it
    try:
        k.key("ctrl+end")
        k.type(" words nobody saved")
        k.wait_text("Could not save", 5)
        # While it waits to retry, the app is idle, not spinning on the failing save (measured
        # once the graph has settled, so its animation doesn't count).
        k.settle(0.5)
        cpu = cpu_seconds(k.proc.pid)
        time.sleep(1)
        assert cpu_seconds(k.proc.pid) - cpu < 0.3
        code = k.quit()
    finally:
        vault.chmod(0o755)
    assert code != 0, "quitting with edits that could not be saved is not a clean exit"
    assert (vault / "Home.md").read_text() == "# Home\n\nSee [[Other]].\n"
    rescued = list((state / "lethyn" / "unsaved").iterdir())
    assert len(rescued) == 1 and rescued[0].read_text().endswith("words nobody saved\n")
    time.sleep(0.1)  # the reader thread takes the last bytes
    assert str(rescued[0]) in bytes(k.raw).decode(errors="replace"), "the user is told where the text is"
