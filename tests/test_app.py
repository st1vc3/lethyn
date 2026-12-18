"""Headless end-to-end flows through App (everything but the terminal)."""

import os
import time as _time

import pytest

from lethyn.app import HOLD, App
from lethyn.config import Config
from lethyn.kitty import Mouse, Release, Repeat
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


# --- hold Esc, file operations, vim ---------------------------------------------------------


def test_holding_esc_shows_the_sheet_until_it_is_let_go(tmp_path):
    app = make_app(tmp_path, {"Home": ""})
    app.key_events = True
    app.set_focus("graph")
    app.on_event("esc")
    app.tick()
    assert app.sheet == "closed"  # not yet held long enough
    app.esc_down = _time.monotonic() - HOLD - 0.01
    app.tick()
    assert app.sheet == "held"
    app.on_event(Repeat("esc"))  # the key repeating changes nothing
    assert app.sheet == "held"
    app.on_event(Release("esc"))
    assert app.sheet == "closed" and app.focus == "graph"  # a hold is not a tap
    app.on_event("esc")
    app.on_event(Release("esc"))  # a tap
    assert (app.sheet, app.focus) == ("closed", "editor")


def test_a_key_while_esc_is_down_counts_esc_as_a_tap(tmp_path):
    app = make_app(tmp_path, {"Home": ""})
    app.key_events = True
    app.set_focus("files")
    app.on_event("esc")
    app.on_event("x")  # pressed before Esc came up
    app.on_event(Release("esc"))
    assert app.focus == "editor" and app.pane.doc.text == "x"


def test_without_release_events_a_run_of_escs_is_a_hold(tmp_path):
    app = make_app(tmp_path, {"Home": ""})
    app.set_focus("graph")
    app.on_event("esc")  # the first one acts at once
    assert app.focus == "editor"
    app.on_event("esc")
    app.on_event("esc")  # key repeat: held
    assert app.sheet == "held"
    app.tick()
    assert app.sheet == "held"
    app.last_esc -= 1.0  # the repeats stopped
    app.tick()
    assert app.sheet == "closed"


def answer(app, text):
    for c in text:
        app.on_event(c)
    app.on_event("enter")


def select(app, folder, key):
    app.files.sel = [r.id for r in app.files.rows].index((folder, key))


def test_new_folder_new_note_rename_and_trash_from_the_file_browser(tmp_path):
    app = make_app(tmp_path, {"Home": "See [[Idea]]", "Notes/Idea": "# Idea"})
    app.on_event("ctrl+e")
    select(app, True, "Notes")
    app.on_event("A")
    assert "New folder in “Notes”" in app.pane.prompt.title
    answer(app, "Drafts")
    assert (tmp_path / "Notes/Drafts").is_dir()
    assert ("Notes/Drafts" in [r.key for r in app.files.rows if r.folder])  # shown while empty
    app.on_event("a")  # the new folder is selected: the note goes in it
    answer(app, "First")
    assert app.pane.note == "Notes/Drafts/First" and app.focus == "editor"

    app.on_event("ctrl+e")
    select(app, False, "Notes/Idea")
    app.on_event("r")
    assert app.pane.prompt.input == "Idea"
    app.on_event("ctrl+u")
    answer(app, "First")
    assert app.pane.prompt is None
    # Two notes are named First; the shorter path wins, as in Obsidian, so [[First]] is this one.
    assert (tmp_path / "Home.md").read_text() == "See [[First]]"
    assert "links updated in 1 note" in app.pane.message

    select(app, True, "Notes")
    app.on_event("r")
    app.on_event("ctrl+u")
    answer(app, "Ideas")
    assert (tmp_path / "Ideas/First.md").exists() and (tmp_path / "Ideas/Drafts/First.md").exists()
    assert app.vault.resolve("First") == "Ideas/First" and "Ideas" in app.files.expanded

    select(app, False, "Ideas/First")
    app.on_event("d")
    app.on_event("n")  # keep it
    assert app.pane.prompt is None and (tmp_path / "Ideas/First.md").exists()
    app.on_event("d")
    app.on_event("y")
    assert (tmp_path / ".trash/First.md").exists() and "Ideas/First" not in app.vault.notes


def test_a_name_that_is_taken_keeps_the_prompt_open_with_the_reason(tmp_path):
    app = make_app(tmp_path, {"Home": "", "Other": ""})
    app.on_event("f2")
    app.on_event("ctrl+u")
    answer(app, "other")
    assert "already exists" in app.pane.prompt.error
    app.on_event("esc")
    assert app.pane.prompt is None and (tmp_path / "Home.md").exists()


def test_f2_renames_the_open_note_and_its_node_stays(tmp_path):
    app = make_app(tmp_path, {"Home": "[[Other]]", "Other": "back to [[Home]]"})
    i = app.graph.index["Home"]
    app.on_event("f2")
    app.on_event("ctrl+u")
    answer(app, "Start")
    assert app.pane.note == "Start" and app.vault.notes["Other"].text == "back to [[Start]]"
    assert app.graph.index["Start"] == i and not app.graph.dying  # same node, no fade out and in


def vim_app(tmp_path, files):
    for name, text in files.items():
        (tmp_path / f"{name}.md").write_text(text)
    app = App(Vault(tmp_path), "Home", cfg=Config(vim=True))
    app.layout(140, 40)
    return app


def test_vim_mode_commands_reach_the_app(tmp_path):
    app = vim_app(tmp_path, {"Home": "see [[Other]]", "Other": ""})
    for k in ["A", "!", "esc", ":", "w", "enter"]:
        app.on_event(k)
    assert (tmp_path / "Home.md").read_text() == "see [[Other]]!"
    for k in ["0", "f", "O", "g", "f"]:
        app.on_event(k)
    assert app.pane.note == "Other"
    app.on_event("ctrl+o")
    assert app.pane.note == "Home"
    for keys, focus in [(("ctrl+w", "h"), "files"), (("ctrl+w", "k"), "graph"), (("ctrl+w", "l"), "editor")]:
        for k in keys:
            app.on_event(k)
        assert app.focus == focus
    for k in [":", "e", " ", "N", "e", "w", "enter"]:
        app.on_event(k)
    assert app.pane.note == "New"
    assert app.on_event(":") and app.on_event("q") and not app.on_event("enter")


def test_with_vim_the_app_keys_are_on_cmd_and_ctrl_is_vims(tmp_path):
    app = vim_app(tmp_path, {"Home": "one\ntwo\nthree", "Other": ""})
    app.on_event("G")
    app.on_event("ctrl+p")  # vim: up a line, not the switcher
    assert app.pane.switcher is None and app.pane.doc.cur[0] == 1
    app.on_event("ctrl+g")  # vim's, not the graph
    assert app.focus == "editor"
    for k, focus in [("super+g", "graph"), ("super+e", "files"), ("super+e", "editor")]:
        app.on_event(k)
        assert app.focus == focus
    app.on_event("super+p")
    assert app.pane.switcher is not None
    for k in ["O", "t", "h", "enter"]:
        app.on_event(k)
    assert app.pane.note == "Other"
    app.on_event("ctrl+o")  # vim's jump back
    assert app.pane.note == "Home"
    app.on_event("super+]")
    assert app.pane.note == "Other"
    app.on_event("super+[")
    assert app.pane.note == "Home"
    for k in ["A", "!", "esc", "super+s"]:
        app.on_event(k)
    assert (tmp_path / "Home.md").read_text() == "one!\ntwo\nthree"  # reopened: cursor on line 1
    app.on_event("shift+super+n")
    assert app.pane.switcher is not None and app.pane.switcher.create_first


def test_without_vim_cmd_keys_do_nothing_and_ctrl_works(tmp_path):
    app = make_app(tmp_path, {"Home": ""})
    app.on_event("super+g")
    assert app.focus == "editor" and app.pane.doc.text == ""
    app.on_event("ctrl+g")
    assert app.focus == "graph"


def test_leaving_the_window_clears_every_hover(tmp_path):
    app = make_app(tmp_path, {"Home": "[[Other]]", "Notes/Idea": ""})
    app.draw_text()
    app.graph.hover, app.files.hover, app.pane.hover_link = 0, "Notes/Idea", "Other"
    app.on_mouse(Mouse(10, 10, 3, True, True, 0, leave=True), 10, 10, 50, 50)
    assert app.graph.hover is None and app.files.hover is None and app.pane.hover_link is None
    assert app.pane.note == "Home"  # and nothing was clicked or dragged


def test_a_failed_save_is_retried_later_not_every_frame(tmp_path):
    if os.geteuid() == 0:
        pytest.skip("root can write to a read-only folder")
    app = make_app(tmp_path, {"Home": "text"})
    tmp_path.chmod(0o555)
    try:
        type_keys(app, "x")
        app.save()
        assert "Could not save" in app.pane.message and app.pane.dirty
        assert app.save_due is not None and app.save_due >= app.now + 1
    finally:
        tmp_path.chmod(0o755)
    assert app.save_or_rescue() is None  # writable again: saved, nothing to rescue
    assert not app.pane.dirty
