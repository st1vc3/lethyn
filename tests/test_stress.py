"""Random input against the whole app: whatever happens, it must not raise, and the editor's
cursor must stay inside its text. LETHYN_STRESS_SEEDS runs more seeds."""

import os
import random

import pytest

from lethyn.app import App
from lethyn.config import Config
from lethyn.kitty import Mouse, Paste, Release
from lethyn.vault import Vault

KEYS = [
    "a", "b", "é", "日", "🙂", " ", "[", "]", "#", "-", "*", "`", "|", "enter", "backspace", "delete", "tab",
    "shift+tab", "left", "right", "up", "down", "home", "end", "pageup", "pagedown", "ctrl+home", "ctrl+end",
    "shift+left", "shift+right", "shift+up", "shift+down", "ctrl+left", "ctrl+right", "alt+backspace",
    "ctrl+z", "ctrl+shift+z", "ctrl+a", "ctrl+c", "ctrl+x", "ctrl+v", "ctrl+p", "ctrl+n", "esc", "f1", "f2",
    "ctrl+g", "ctrl+e", "ctrl+s", "ctrl+enter", "ctrl+alt+left", "ctrl+alt+right", "f5", "y", "n", "A", "r",
    "d", "c", "p", "u", "v", "V", ":", "/", "?", "g", "G", "x", "J", "~", "w", "e", "o", "O", "i", "I", "$",
    "0", "2", "f", "t", "%", "ctrl+w", "ctrl+o", "ctrl+i", "ctrl+r", "ctrl+d", "ctrl+u", "ctrl+e", "ctrl+y",
    "super+g", "super+e", "super+p", "super+s", "super+[", "super+]", "shift+super+n", "z", "h", "j", "k", "l",
]  # fmt: skip

FILES = {
    "Home": "# Home\n\nSee [[Other]] and [[Notes/Idea]].\n- item\n```\ncode\n```\n",
    "Other": "back to [[Home]]\n日本語 [[ghost]]",
    "Notes/Idea": "# Idea\n\n1. one\n2. two",
}


def run(tmp_path, seed, vim, events):
    for name, text in FILES.items():
        p = tmp_path / f"{name}.md"
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    out = tmp_path / "out"

    def fresh(start):
        app = App(Vault(tmp_path), start, out, Config(vim=vim))
        app.layout(120, 40)
        app.graph.resize(300, 200, 1.0)
        return app

    app = fresh("Home")
    rng = random.Random(seed)
    for step in range(events):
        roll = rng.randrange(100)
        if roll < 70:
            k = rng.choice(KEYS)
            if not app.on_event(k):
                app = fresh(None)  # quit asked for: carry on as a fresh app on the same vault
            if k == "esc" and rng.random() < 0.5:
                app.on_event(Release("esc"))
        elif roll < 80:
            col, row = rng.randrange(130) - 5, rng.randrange(45) - 2
            m = Mouse(col, row, rng.choice([0, 0, 0, 2, 3, 8, 9]), rng.random() < 0.6, rng.random() < 0.4,
                      rng.choice([0, 0, 0, 1, -1]), shift=rng.random() < 0.1, ctrl=rng.random() < 0.1,
                      leave=rng.random() < 0.03)
            app.on_mouse(m, col, row, col * 3, row * 5)
        elif roll < 85:
            app.on_event(Paste(rng.choice(["x\ny", "[[Pasted]]", "", "日本\n\n", "  - [ ] task\n"])))
        elif roll < 88:
            app.layout(rng.randint(1, 200), rng.randint(1, 60))
        elif roll < 91:
            # Someone else edits, creates or deletes notes on disk.
            path = tmp_path / f"{rng.choice(['Home', 'Other', 'Notes/Idea', 'Fresh'])}.md"
            if rng.random() < 0.3:
                path.unlink(missing_ok=True)
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(rng.choice(["", "short", "[[Home]]\n\n\nend", "日本\n[["]))
            app.rescan()
        else:
            app.tick()
            app.sync_due = app.save_due = 0.0
            app.tick()
            app.graph.update(1 / 60)
        app.draw_text()
        if step % 50 == 0:
            app.graph.render()
            app.sheet_image(200, 120, 1.0)
        r, c = app.pane.doc.cur
        assert r < len(app.pane.doc.lines) and c <= len(app.pane.doc.lines[r]), (seed, step, app.pane.doc.cur)


SEEDS = int(os.environ.get("LETHYN_STRESS_SEEDS", "2"))


@pytest.mark.parametrize("vim", [False, True])
@pytest.mark.parametrize("seed", range(1, SEEDS + 1))
def test_random_input_never_breaks_the_app(tmp_path, seed, vim):
    run(tmp_path, seed + (1000 if vim else 0), vim, 2000)
