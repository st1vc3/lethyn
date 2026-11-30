import numpy as np
import pytest
from PIL import Image

from lethyn.app import main
from lethyn.graph import GraphView


def test_snapshot_png_and_gif_from_a_vault(tmp_path, capsys):
    (tmp_path / "v").mkdir()
    (tmp_path / "v" / "a.md").write_text("[[b]] [[c]]")
    main([str(tmp_path / "v"), "--snapshot", str(tmp_path / "g.png"), "--size", "320x200", "--ticks", "20",
          "--open", "a"])
    assert Image.open(tmp_path / "g.png").size == (320, 200)
    main([str(tmp_path / "v"), "--snapshot", str(tmp_path / "g.gif"), "--size", "160x100", "--seconds", "0.5"])
    assert Image.open(tmp_path / "g.gif").n_frames == 15
    assert "frames" in capsys.readouterr().out


def test_demo_vault_is_generated_on_first_run(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path))
    main(["--snapshot", str(tmp_path / "g.png"), "--size", "100x80", "--ticks", "5"])
    assert len(list((tmp_path / "lethyn" / "demo-vault").rglob("*.md"))) == 141


def test_bad_vault_and_version(tmp_path, capsys):
    with pytest.raises(SystemExit, match="Not a folder"):
        main([str(tmp_path / "missing")])
    with pytest.raises(SystemExit):
        main(["--version"])
    assert capsys.readouterr().out.startswith("lethyn ")


def test_interactive_needs_a_terminal(tmp_path):
    with pytest.raises(SystemExit, match="interactive terminal"):
        main([str(tmp_path)])


def test_graph_keyboard_camera():
    g = GraphView(400, 300, 1.0)
    g.sync({"a": "a", "b": "b"}, {("a", "b")})
    for _ in range(30):
        g.update(1 / 60)
    z, cam = g.zoom, g.cam.copy()
    assert g.on_key("+") and g.zoom > z and not g.auto_fit
    assert g.on_key("-") and g.on_key("right") and g.cam[0] > cam[0]
    assert g.on_key("l") and not g.show_labels
    assert g.on_key("c") and not g.color_groups
    assert g.on_key("r") and g.sim.alpha >= 0.8
    assert g.on_key("f") and g.auto_fit
    assert not g.on_key("x")
    g.render()
    assert np.isfinite(g.cam).all()
