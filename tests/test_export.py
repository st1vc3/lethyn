import time

import numpy as np
from PIL import Image

from lethyn.app import App
from lethyn.export import Recorder, stamp_path
from lethyn.kitty import Mouse
from lethyn.vault import Vault


def frame(w=40, h=30, v=0):
    a = np.zeros((h, w, 4), np.uint8)
    a[..., :3], a[..., 3] = v, 255
    return a


def test_recorder_throttles_and_times_frames(tmp_path):
    rec = Recorder(0.0)
    for i, t in enumerate([0.0, 0.01, 0.05, 0.5]):  # 0.01 is dropped (over 30 fps)
        rec.add(frame(v=i * 60), t)
    assert len(rec.frames) == 3
    assert rec.durations(1.0) == [50, 450, 500]
    out = rec.save(tmp_path / "a.gif", 1.0)
    im = Image.open(out)
    assert im.n_frames == 3 and im.info["loop"] == 0


def test_recorder_downscales_wide_frames():
    rec = Recorder(0.0)
    rec.add(frame(w=1920, h=1000), 0.0)
    assert rec.frames[0].size == (960, 500)


def test_stamp_path_never_overwrites(tmp_path):
    a = stamp_path(tmp_path, ".png")
    a.write_bytes(b"")
    assert stamp_path(tmp_path, ".png") != a


def make_app(tmp_path):
    (tmp_path / "v").mkdir()
    (tmp_path / "v" / "Home.md").write_text("[[Other]]")
    app = App(Vault(tmp_path / "v"), "Home", tmp_path / "out")
    app.layout(120, 40)
    app.graph.resize(300, 200, 1.0)
    return app


def test_app_picture_and_gif_export(tmp_path):
    app = make_app(tmp_path)
    app.on_key("f5")
    (png,) = (tmp_path / "out").glob("*.png")
    assert Image.open(png).size == (300, 200)
    app.on_key("f6")
    assert app.recorder is not None
    for _ in range(5):
        app.graph.update(1 / 30)
        app.record_frame(app.graph.render())
        time.sleep(0.035)
    app.on_key("ctrl+g")
    app.on_key("g")  # same toggle from graph focus
    deadline = time.monotonic() + 10
    while app.encoding and time.monotonic() < deadline:
        app.tick()
        time.sleep(0.02)
    (gif,) = (tmp_path / "out").glob("*.gif")
    assert Image.open(gif).n_frames == 5 and app.pane.message.startswith(f"Saved {gif.name}")


def test_usability_details(tmp_path):
    app = make_app(tmp_path)
    app.on_event("f1")
    assert app.sheet == "open"
    app.on_event("a")  # closes the sheet without typing
    assert app.sheet == "closed" and "a" not in app.pane.doc.text
    app.on_key("ctrl+c")
    assert "ctrl+q" in app.pane.message
    for k in ["ctrl+n", *"Home", "enter"]:  # ctrl+n: create is the default even if names are close
        app.on_key(k)
    assert app.pane.note == "Home"  # exact name exists: opening it, not a duplicate
    for k in ["ctrl+n", *"Hom", "enter"]:
        app.on_key(k)
    assert app.pane.note == "Hom"
    app.on_mouse(Mouse(0, 0, 8, True, False, 0), 90, 5, 0, 0)
    assert app.pane.note == "Home"
    app.on_key("ctrl+shift+-")
    assert app.pane.note == "Hom"
