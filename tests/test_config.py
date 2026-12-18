import os
import re
import time
from pathlib import Path

import numpy as np
import pytest
from PIL import Image

from lethyn import config
from lethyn.app import App, main
from lethyn.config import Config, ConfigError, parse
from lethyn.export import save_png
from lethyn.files import FileTree
from lethyn.graph import GraphView
from lethyn.pane import EditorPane
from lethyn.screen import Style, Surface
from lethyn.theme import Theme, set_theme, theme
from lethyn.vault import Vault


def settings_file(text: str) -> Path:
    path = Path(os.environ["XDG_CONFIG_HOME"]) / "lethyn" / "lethyn.yml"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


# --- loading and validation --------------------------------------------------------------------


def test_no_file_means_defaults():
    assert config.load() == Config()
    assert config.default_path().name == "lethyn.yml"


def test_full_example_is_parsed():
    cfg = parse({
        "transparent": True,
        "colors": {"accent": "#ff0000", "link": "#0f0", "status_bar": "none", "foreground": [1, 2, 3]},
        "editor": {"max_width": 120, "autosave": 0.5, "vim": True},
        "graph": {"fps": 30, "labels": False, "color_folders": False, "folder_colors": ["#000000", [9, 9, 9]]},
        "export": {"folder": "~/Desktop", "gif_fps": 15, "gif_max_width": 640, "gif_max_seconds": 10},
    })
    t = cfg.theme
    assert t.transparent and t.accent == (255, 0, 0) and t.link == (0, 255, 0) and t.foreground == (1, 2, 3)
    assert t.status_bar is None and t.folder_colors == ((0, 0, 0), (9, 9, 9))
    assert (cfg.max_width, cfg.autosave, cfg.fps, cfg.labels, cfg.color_folders) == (120, 0.5, 30, False, False)
    assert cfg.vim
    assert cfg.export_dir == Path.home() / "Desktop"
    assert (cfg.gif_fps, cfg.gif_max_width, cfg.gif_max_seconds) == (15, 640, 10)


def test_every_problem_is_reported_with_its_place():
    with pytest.raises(ConfigError) as e:
        parse({
            "transparnt": True,
            "colors": {"acent": "#fff", "link": "blue", "background": "none", "accent": None},
            "graph": {"fps": 0, "labels": "yes", "folder_colors": ["#fff", "nope"]},
            "editor": {"max_width": 40.5, "wrap": 1},
            "export": 3,
        })
    msg = str(e.value)
    for expected in [
        "transparnt: unknown setting (did you mean transparent?)",
        "colors.acent: unknown setting (did you mean colors.accent?)",
        "colors.link: expected a colour",
        'colors.background: expected a colour like "#8a5cf5" or [138, 92, 245], got \'none\'',  # not optional
        'colors.accent: no value; put hex colours in quotes, like "#8a5cf5"',
        "graph.fps: expected a number from 1 to 240, got 0",
        "graph.labels: expected true or false",
        "graph.folder_colors: item 2: expected a colour",
        "editor.max_width: expected a whole number",
        "editor.wrap: unknown setting (known: max_width, autosave, vim)",
    ]:
        assert expected in msg
    assert "export: expected a section of settings, got 3" in msg


def test_file_errors_name_the_file_and_line(tmp_path, monkeypatch):
    bad = tmp_path / "bad.yml"
    bad.write_text("colors:\n  accent: [1, 2\n")
    with pytest.raises(ConfigError, match=r"bad\.yml \(line \d\): not valid YAML"):
        config.load(bad)
    with pytest.raises(ConfigError, match="no such file"):
        config.load(tmp_path / "missing.yml")
    monkeypatch.setenv("LETHYN_CONFIG", str(tmp_path / "missing.yml"))
    with pytest.raises(ConfigError, match="no such file"):
        config.load()
    good = tmp_path / "good.yaml"
    good.write_text("# only a comment\n")
    monkeypatch.setenv("LETHYN_CONFIG", str(good))
    assert config.load() == Config(path=good)


def test_yaml_suffix_and_unquoted_hex_in_a_file():
    path = settings_file("colors:\n  accent: #ff0000\n")
    path.rename(path.with_suffix(".yaml"))
    assert config.default_path().suffix == ".yaml"
    with pytest.raises(ConfigError, match=r"lethyn\.yaml: invalid settings:\n  colors\.accent: no value; put hex"):
        config.load()


def test_template_lists_every_setting_and_uncommented_gives_the_defaults():
    text = config.template()
    assert parse(__import__("yaml").safe_load(text)) == Config()  # all commented out
    uncommented = re.sub(r"^# ?(?=\S| )", "", text, flags=re.M)
    data = __import__("yaml").safe_load("\n".join(
        line for line in uncommented.splitlines() if not line.startswith(("lethyn", "Colours", "Leave", "(with",
                                                                          "you export"))
    ))
    cfg = parse(data)
    assert vars(cfg.theme) == vars(Theme())
    assert cfg == Config(theme=cfg.theme, export_dir=Path.home() / "Pictures")
    assert set(data["colors"]) == set(config.COLOR_NAMES)


# --- command line ------------------------------------------------------------------------------


def test_init_config_writes_once(capsys):
    main(["--init-config"])
    path = config.default_path()
    assert path.read_text() == config.template()
    assert "every setting is listed there" in capsys.readouterr().out
    with pytest.raises(SystemExit, match="already exists"):
        main(["--init-config"])


def test_bad_settings_stop_before_the_terminal_is_touched(tmp_path):
    settings_file("colours: {}\n")
    with pytest.raises(SystemExit, match=r"lethyn: .*lethyn\.yml: invalid settings:\n  colours: unknown setting \("
                                         r"did you mean colors\?\)"):
        main([str(tmp_path)])


def test_settings_reach_the_snapshot_and_the_flag_overrides_them(tmp_path):
    settings_file('transparent: true\ncolors:\n  background: "#102030"\n')
    (tmp_path / "v").mkdir()
    (tmp_path / "v" / "a.md").write_text("[[b]]")
    out = tmp_path / "g.png"
    main([str(tmp_path / "v"), "--snapshot", str(out), "--size", "120x80", "--ticks", "5"])
    assert theme().transparent and theme().background == (16, 32, 48)
    img = np.asarray(Image.open(out))
    assert img.shape[2] == 4 and img[0, 0, 3] == 0  # the headless snapshot keeps the transparency
    main([str(tmp_path / "v"), "--snapshot", str(out), "--size", "120x80", "--ticks", "5", "--no-transparent"])
    assert not theme().transparent
    assert tuple(np.asarray(Image.open(out))[0, 0, :3]) == (16, 32, 48)


# --- what transparency does --------------------------------------------------------------------


def test_transparent_graph_is_straight_alpha_and_exports_are_opaque(tmp_path):
    g = GraphView(200, 150, 1.0)
    g.sync({"a": "A", "b": "B"}, {("a", "b"): "a"})
    for _ in range(120):
        g.update(1 / 60)
    opaque = g.render().copy()
    assert opaque[..., 3].min() == 255

    set_theme(Theme(transparent=True))
    rgba = g.render().copy()
    assert rgba[0, 0, 3] == 0 and rgba[..., 3].max() == 255
    # Straight alpha: an anti-aliased node edge keeps its colour instead of being darkened.
    edge = (rgba[..., 3] > 30) & (rgba[..., 3] < 200)
    solid = rgba[..., 3] == 255
    assert edge.any() and rgba[edge][:, :3].max() >= 0.8 * rgba[solid][:, :3].max()

    png = np.asarray(Image.open(save_png(rgba, tmp_path / "p.png")))
    assert png.shape[2] == 3 and tuple(png[0, 0]) == Theme().background
    assert np.abs(png.astype(int) - opaque[..., :3]).max() <= 2  # same picture as the opaque view


def test_transparent_cells_leave_the_background_to_the_terminal(tmp_path):
    (tmp_path / "Home.md").write_text("# Home\n\n`code` and [[x]]\n")
    set_theme(Theme(transparent=True, status_bar=None))
    p = EditorPane(Vault(tmp_path))
    p.load("Home", (tmp_path / "Home.md").read_text())
    p.resize(0, 50, 10)
    s = Surface(0, 0, 50, 10, Style())
    p.draw(s)
    bgs = {st.bg for row in s.rows for _, st in row}
    assert None in bgs and Theme().background not in bgs
    assert s.rows[9][0][1].bg is None  # status bar: "none" = the window background
    row = next(r for r in s.rows if "and [[x]]" in "".join(ch for ch, _ in r))
    code = next(st for ch, st in row if ch == "c")
    assert code.bg == Theme().code_background  # highlights keep their colour


def test_new_note_flash_fades_the_text_when_transparent(tmp_path):
    (tmp_path / "a.md").write_text("")
    v = Vault(tmp_path)
    tree = FileTree(v)
    tree.refresh()
    (tmp_path / "b.md").write_text("")
    v.scan()
    tree.refresh()
    for transparent in (False, True):
        set_theme(Theme(transparent=transparent))
        s = Surface(0, 0, 20, 4, Style())
        tree.draw(s, False)
        row = next(r for r in s.rows if "".join(ch for ch, _ in r).strip() == "b")
        st = row[3][1]
        if transparent:
            assert st.bg is None and st.fg != Theme().files_foreground
        else:
            assert st.bg != Theme().background and st.fg == Theme().files_foreground


def test_app_uses_editor_graph_and_export_settings(tmp_path):
    (tmp_path / "a.md").write_text("x " * 300)
    cfg = Config(max_width=40, autosave=0.2, labels=False, color_folders=False, export_dir=tmp_path / "out",
                 gif_fps=10, gif_max_width=100, gif_max_seconds=5)
    app = App(Vault(tmp_path), "a", cfg=cfg)
    app.layout(200, 40)
    assert app.pane.text_w == 40 and app.export_dir == tmp_path / "out"
    assert not app.graph.show_labels and not app.graph.color_groups
    app.on_key("x")
    app.tick()
    assert app.save_due is not None and app.save_due - app.now == pytest.approx(0.2)
    app.toggle_recording()
    rec = app.recorder
    assert (rec.fps, rec.max_width, rec.max_seconds) == (10, 100, 5)
    rec.add(np.full((50, 300, 4), 255, np.uint8), time.monotonic())
    assert rec.frames[0].width == 100
