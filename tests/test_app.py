"""Headless end-to-end flows through App (everything but the terminal)."""

from lethyn.app import App
from lethyn.vault import UNRESOLVED, Vault


def make_app(tmp_path, files):
    for name, text in files.items():
        p = tmp_path / f"{name}.md"
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    app = App(Vault(tmp_path), "Home")
    app.layout(140, 40)
    return app


def type_keys(app, *keys):
    for k in keys:
        app.on_key(k)


def flush(app):
    """Run the debounced link sync and autosave now."""
    app.tick()
    app.sync_due = app.save_due = 0.0
    app.tick()


def test_typing_a_link_with_autocomplete_updates_graph_and_disk(tmp_path):
    app = make_app(tmp_path, {"Home": "# Home\n", "Movies/Crimson Garden": ""})
    type_keys(app, "ctrl+end", *"See [[", *"crim")
    assert app.pane.completion and app.pane.completion.items[0] == "Movies/Crimson Garden"
    flush(app)
    assert len(app.graph.edges) == 0  # the link being typed is not in the graph yet
    type_keys(app, "enter")
    assert app.pane.doc.lines[-1] == "See [[Crimson Garden]]"
    flush(app)
    assert ("Home", "Movies/Crimson Garden") in app.graph.edges
    assert (tmp_path / "Home.md").read_text().endswith("See [[Crimson Garden]]")


def test_following_an_unresolved_link_creates_the_note_and_morphs_the_node(tmp_path):
    app = make_app(tmp_path, {"Home": ""})
    app.pane.doc.insert("[[Fresh idea]]")
    flush(app)
    ghost = UNRESOLVED + "fresh idea"
    i = app.graph.index[ghost]
    app.pane.doc.move_to((0, 4))
    app.on_key("ctrl+enter")
    assert app.pane.note == "Fresh idea" and (tmp_path / "Fresh idea.md").exists()
    assert app.graph.index["Fresh idea"] == i and ghost not in app.graph.index
    app.on_key("ctrl+alt+left")
    assert app.pane.note == "Home"
    app.on_key("ctrl+alt+right")
    assert app.pane.note == "Fresh idea"


def test_switcher_opens_and_creates(tmp_path):
    app = make_app(tmp_path, {"Home": "", "Books/Dune": ""})
    type_keys(app, "ctrl+p", *"dune", "enter")
    assert app.pane.note == "Books/Dune"
    type_keys(app, "ctrl+p", *"Brand new", "up", "enter")  # "Create" is the last row
    assert app.pane.note == "Brand new" and (tmp_path / "Brand new.md").exists()


def test_external_edit_reloads_clean_buffer_and_keeps_dirty_one(tmp_path):
    app = make_app(tmp_path, {"Home": "one"})
    (tmp_path / "Home.md").write_text("two [[x]]")
    app.rescan()
    assert app.pane.doc.text == "two [[x]]" and UNRESOLVED + "x" in app.graph.index
    app.pane.doc.insert("mine ")
    import os
    os.utime(tmp_path / "Home.md", (1, 1))
    app.rescan()
    assert app.pane.doc.text.startswith("mine ")


def test_text_pane_draws_without_errors_at_odd_sizes(tmp_path):
    app = make_app(tmp_path, {"Home": "# Home\n\n" + "日本語 wide text and [[links]] " * 20})
    for cols, rows in [(140, 40), (50, 10), (48, 5), (300, 80)]:
        app.layout(cols, rows)
        app.on_key("ctrl+p")
        app.draw_text()
        app.on_key("esc")
        app.on_key("f1")
        app.draw_text()
        app.on_key("esc")
        type_keys(app, "ctrl+end", *"[[")
        app.draw_text()


def test_autocomplete_never_silently_links_a_different_note(tmp_path):
    app = make_app(tmp_path, {"Home": "", "Genres/Domestic suspense": "", "Books/Dune Messiah": ""})
    type_keys(app, *"[[Dune", "enter")
    assert app.pane.doc.lines[-1] == "[[Dune Messiah]]"  # real substring match: taken
    type_keys(app, "enter", *"[[Hyperion", "enter")
    assert app.pane.doc.lines[-1] == "[[Hyperion]]"  # no real match: "+ new note" is the default
    from lethyn.vault import fuzzy_score

    assert fuzzy_score("dune", "domestic suspense") is None  # letters scattered inside words
    assert fuzzy_score("dsus", "domestic suspense") is not None  # word starts + runs still match


def test_opening_a_longer_note_after_a_short_one(tmp_path):
    """Regression: the per-line highlight cache was keyed only by document version, which
    restarts at 0 for every opened note, so the second note was drawn with the first's cache."""
    app = make_app(tmp_path, {"Home": "short", "Long": "\n".join(f"line {i}" for i in range(50))})
    app.draw_text()
    app.open("Long")
    app.draw_text()
