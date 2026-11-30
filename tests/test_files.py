from lethyn.app import App
from lethyn.files import FileTree
from lethyn.kitty import Mouse
from lethyn.vault import Vault


def vault(tmp_path, names):
    for n in names:
        p = tmp_path / f"{n}.md"
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text("")
    return Vault(tmp_path)


def labels(t: FileTree) -> list[str]:
    return [("  " * r.depth) + r.label + ("/" if r.folder else "") for r in t.rows]


def test_tree_folders_first_and_folding(tmp_path):
    t = FileTree(vault(tmp_path, ["b", "A/x", "A/Sub/y", "C/z"]))
    t.refresh()
    assert labels(t) == ["A/", "C/", "b"]
    t.activate(0)
    assert labels(t) == ["A/", "  Sub/", "  x", "C/", "b"]
    t.sel = 2
    t.on_key("left")  # on a note: jump to its folder
    assert t.sel == 0
    t.on_key("left")  # on an open folder: fold it
    assert labels(t) == ["A/", "C/", "b"]


def test_active_note_is_revealed_and_new_notes_flash(tmp_path):
    v = vault(tmp_path, ["A/Sub/y", "b"])
    t = FileTree(v)
    t.refresh()
    t.set_active("A/Sub/y", set())
    assert "    y" in labels(t) and t.rows[t.sel].key == "A/Sub/y"
    v.create("fresh")
    t.refresh()
    assert "fresh" in t.born and t.animating()


def test_app_routes_files_clicks_and_keys(tmp_path):
    v = vault(tmp_path, ["Home", "Notes/Idea"])
    app = App(v, "Home")
    app.layout(120, 40)
    app.draw_text()
    i = next(i for i, r in enumerate(app.files.rows) if r.key == "Notes")
    row = app.graph_rows + 1 + i - app.files.top
    app.on_mouse(Mouse(0, 0, 0, True, False, 0), 3, row, 0, 0)
    app.on_mouse(Mouse(0, 0, 0, False, False, 0), 3, row, 0, 0)
    assert "Notes" in app.files.expanded
    app.on_mouse(Mouse(0, 0, 3, True, True, 0), 5, row + 1, 0, 0)
    assert app.files.hover == "Notes/Idea" and app.peek_key() == "Notes/Idea"
    app.on_key("ctrl+e")
    assert app.focus == "files" and not app.pane.focused
    app.files.sel = next(i for i, r in enumerate(app.files.rows) if r.key == "Notes/Idea")
    app.on_key("enter")
    assert app.pane.note == "Notes/Idea" and app.focus == "editor"


def test_dividers_resize_both_ways(tmp_path):
    app = App(vault(tmp_path, ["Home"]), "Home")
    app.layout(120, 40)
    gc, gr = app.graph_cols, app.graph_rows
    app.on_mouse(Mouse(0, 0, 0, True, False, 0), gc, 5, 0, 0)
    app.on_mouse(Mouse(0, 0, 0, True, True, 0), 30, 5, 0, 0)
    app.on_mouse(Mouse(0, 0, 0, False, False, 0), 30, 5, 0, 0)
    assert app.graph_cols == 30
    app.on_mouse(Mouse(0, 0, 0, True, False, 0), 3, gr, 0, 0)
    app.on_mouse(Mouse(0, 0, 0, True, True, 0), 3, 10, 0, 0)
    app.on_mouse(Mouse(0, 0, 0, False, False, 0), 3, 10, 0, 0)
    assert app.graph_rows == 10
    app.layout(60, 8)  # tiny terminal still leaves room for both
    assert app.graph_rows >= 1 and app.rows - app.graph_rows >= 4


def test_folder_and_note_with_the_same_name_are_distinct(tmp_path):
    t = FileTree(vault(tmp_path, ["Movies", "Movies/Alien"]))
    t.refresh()
    t.set_active("Movies", set())
    assert t.rows[t.sel].id == (False, "Movies")
    t.set_active("Movies/Alien", set())
    t.sel = 1
    t.on_key("left")
    assert t.rows[t.sel].id == (True, "Movies")
