import numpy as np

from lethyn.graph import FADE, GraphView
from lethyn.vault import UNRESOLVED


def settle(g: GraphView, seconds: float = 1.0) -> None:
    for _ in range(int(seconds * 60)):
        g.update(1 / 60)


def test_sync_adds_animates_and_removes():
    g = GraphView(400, 300, 1.0)
    g.sync({"a": "a", "b": "b"}, {("a", "b")})
    settle(g)
    assert g.n == 2 and len(g.edges) == 1

    g.sync({"a": "a", "b": "b", UNRESOLVED + "c": "c"}, {("a", "b"), ("a", UNRESOLVED + "c")}, origin="a")
    assert g.n == 3 and len(g.edges) == 2
    new = g.index[UNRESOLVED + "c"]
    assert np.hypot(*(g.sim.pos[new] - g.sim.pos[g.index["a"]])) < 20  # spawned next to its source
    assert g.update(1 / 60)  # animating
    g.render()

    g.sync({"a": "a", "b": "b"}, {("a", "b")})
    assert len(g.dead_edges) == 1 and UNRESOLVED + "c" in g.dying
    g.render()
    settle(g, FADE + 0.2)
    assert g.n == 2 and not g.dying and not g.dead_edges
    g.render()


def test_unresolved_node_becomes_real_in_place():
    g = GraphView(400, 300, 1.0)
    g.sync({"a": "a", UNRESOLVED + "idea": "Idea"}, {("a", UNRESOLVED + "idea")})
    settle(g)
    i = g.index[UNRESOLVED + "idea"]
    pos = g.sim.pos[i].copy()
    g.sync({"a": "a", "Notes/Idea": "Idea"}, {("a", "Notes/Idea")})
    assert g.index["Notes/Idea"] == i and np.allclose(g.sim.pos[i], pos)
    assert not g.dying and not g.dead_edges  # morphed, not removed and re-added


def test_hover_and_compaction_keep_indices_consistent():
    g = GraphView(400, 300, 1.0)
    g.sync({k: k for k in "abcd"}, {("a", "b"), ("c", "d")})
    settle(g)
    g.hover = g.index["d"]
    g.set_active("c")
    g.sync({k: k for k in "acd"}, {("c", "d")})
    settle(g, FADE + 0.2)
    assert g.keys == ["a", "c", "d"] and g.hover == g.index["d"]
    assert g.focus() == (g.index["d"], 1.0)


def test_click_opens_and_drag_does_not():
    from lethyn.kitty import Mouse

    g = GraphView(400, 300, 1.0)
    g.sync({"a": "a"}, set())
    settle(g, 2)
    x, y = g.to_screen(g.sim.pos)[0]
    g.on_mouse(Mouse(int(x), int(y), 0, True, False, 0))
    assert g.on_mouse(Mouse(int(x), int(y), 0, False, False, 0))[1] == "a"
    g.on_mouse(Mouse(int(x), int(y), 0, True, False, 0))
    g.on_mouse(Mouse(int(x) + 30, int(y), 0, True, True, 0))
    assert g.on_mouse(Mouse(int(x) + 30, int(y), 0, False, False, 0))[1] is None
