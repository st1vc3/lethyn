"""Editor pane: every key binding and mouse interaction, without a terminal."""

from __future__ import annotations

import pytest

from lethyn.kitty import Mouse, Paste
from lethyn.pane import EditorPane
from lethyn.screen import Style, Surface
from lethyn.theme import Theme
from lethyn.vault import Vault


@pytest.fixture
def vault(tmp_path):
    for name, text in {"Home": "", "Books/Dune": "", "Notes/Dune": "", "Crimson Garden": ""}.items():
        p = tmp_path / f"{name}.md"
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    return Vault(tmp_path)


def pane(vault, text: str, cur=(0, 0), w: int = 60, h: int = 20) -> EditorPane:
    p = EditorPane(vault)
    p.load("Home", text)
    p.resize(0, w, h)
    p.doc.move_to(cur)
    draw(p)
    return p


def draw(p: EditorPane) -> Surface:
    s = Surface(0, 0, p.w, p.h, Style())
    p.draw(s)
    return s


def row_text(s: Surface, y: int) -> str:
    return "".join(ch for ch, _ in s.rows[y])


def keys(p: EditorPane, *ks: str) -> None:
    for k in ks:
        p.on_key(k)


def click(p: EditorPane, col: int, row: int, **kw) -> str | None:
    r = p.on_mouse(Mouse(0, 0, 0, True, False, 0, **kw), col, row)
    p.on_mouse(Mouse(0, 0, 0, False, False, 0), col, row)
    return r


# --- keys ------------------------------------------------------------------------------------


@pytest.mark.parametrize(("key", "text", "cur", "expect_text", "expect_cur"), [
    ("delete", "abc", (0, 1), "ac", (0, 1)),
    ("delete", "ab\ncd", (0, 2), "abcd", (0, 2)),
    ("ctrl+delete", "foo bar", (0, 0), " bar", (0, 0)),
    ("alt+d", "foo bar", (0, 3), "foo", (0, 3)),
    ("ctrl+backspace", "foo bar", (0, 7), "foo ", (0, 4)),
    ("alt+backspace", "foo bar", (0, 7), "foo ", (0, 4)),
    ("ctrl+w", "foo bar", (0, 7), "foo ", (0, 4)),
    ("super+backspace", "foo bar", (0, 5), "ar", (0, 0)),
    ("backspace", "ab\ncd", (1, 0), "abcd", (0, 2)),
    ("tab", "plain", (0, 5), "plain\t", (0, 6)),
    ("tab", "- item", (0, 6), "\t- item", (0, 7)),
    ("shift+tab", "\t- item", (0, 7), "- item", (0, 6)),
    ("enter", "  indented", (0, 10), "  indented\n  ", (1, 2)),
])
def test_editing_keys(vault, key, text, cur, expect_text, expect_cur):
    p = pane(vault, text, cur)
    p.on_key(key)
    assert (p.doc.text, p.doc.cur) == (expect_text, expect_cur)


@pytest.mark.parametrize(("key", "cur", "expect"), [
    ("home", (0, 6), (0, 2)),  # smart home: first non-blank
    ("end", (0, 0), (0, 9)),
    ("ctrl+home", (1, 3), (0, 0)),
    ("ctrl+end", (0, 0), (1, 4)),
    ("super+left", (0, 6), (0, 2)),
    ("super+right", (0, 0), (0, 9)),
    ("super+up", (1, 3), (0, 0)),
    ("super+down", (0, 0), (1, 4)),
    ("alt+left", (0, 9), (0, 6)),
    ("alt+right", (0, 2), (0, 5)),
    ("alt+b", (0, 9), (0, 6)),
    ("alt+f", (0, 2), (0, 5)),
    ("ctrl+left", (0, 9), (0, 6)),
    ("down", (0, 3), (1, 3)),
    ("up", (1, 3), (0, 3)),
])
def test_motion_keys(vault, key, cur, expect):
    p = pane(vault, "  foo bar\nbaz!", cur)
    p.on_key(key)
    assert p.doc.cur == expect


def test_home_toggles_between_indent_and_column_zero(vault):
    p = pane(vault, "  foo", (0, 4))
    keys(p, "home")
    assert p.doc.cur == (0, 2)
    keys(p, "home")
    assert p.doc.cur == (0, 0)


def test_shift_selection_then_typing_replaces(vault):
    p = pane(vault, "hello world", (0, 0))
    keys(p, "ctrl+shift+right", "shift+right")
    assert p.doc.selected_text() == "hello "
    keys(p, *"bye ")
    assert p.doc.text == "bye world"
    keys(p, "shift+end", "esc")
    assert p.doc.selection() is None


def test_page_keys_move_by_a_screen(vault):
    p = pane(vault, "\n".join(f"line {i}" for i in range(100)), h=20)
    keys(p, "pagedown")
    assert p.doc.cur[0] == p.text_rows - 2
    draw(p)
    assert p.top[0] > 0
    keys(p, "pageup")
    assert p.doc.cur[0] == 0


def test_cut_copy_paste_and_line_mode(vault):
    p = pane(vault, "one\ntwo", (0, 0))
    keys(p, "shift+end")
    assert p.on_key("ctrl+c") == ["copy"] and p.clipboard == "one"
    assert p.on_key("ctrl+x") == ["copy"] and p.doc.text == "\ntwo"
    keys(p, "ctrl+v")
    assert p.doc.text == "one\ntwo"
    p.doc.move_to((1, 1))
    assert p.on_key("ctrl+c") == ["copy-line"] and p.clipboard == "two\n"
    assert p.on_key("ctrl+x") == ["copy"] and p.doc.text == "one\n"


def test_undo_redo_and_nothing_to_undo_message(vault):
    p = pane(vault, "", (0, 0))
    keys(p, "ctrl+z")
    assert p.message == "Nothing to undo"
    keys(p, *"abc", "ctrl+z")
    assert p.doc.text == ""
    keys(p, "ctrl+shift+z")
    assert p.doc.text == "abc"
    keys(p, "ctrl+y")
    assert p.message == "Nothing to redo"


def test_paste_event_inserts_multiline_text(vault):
    p = pane(vault, "ab", (0, 1))
    p.on_key(Paste("1\n2"))
    assert p.doc.text == "a1\n2b"


def test_unknown_keys_do_nothing(vault):
    p = pane(vault, "ab", (0, 1))
    p.on_key("f9")
    assert p.doc.text == "ab" and not p.follow


# --- completion ------------------------------------------------------------------------------


def test_completion_navigation_and_ambiguous_names_link_by_path(vault):
    p = pane(vault, "", (0, 0))
    keys(p, *"[[dune")
    c = p.completion
    assert c and c.items[:2] == ["Books/Dune", "Notes/Dune"]
    keys(p, "down", "enter")
    assert p.doc.text == "[[Notes/Dune]]"  # two notes named Dune: the path disambiguates


def test_completion_escape_dismisses_until_a_new_link(vault):
    p = pane(vault, "", (0, 0))
    keys(p, *"[[cri", "esc")
    assert p.completion is None
    keys(p, "m")
    assert p.completion is None  # same link: stays dismissed
    keys(p, "end", " ", *"[[cri")
    assert p.completion is not None


def test_completion_hidden_for_aliases_headings_and_selection(vault):
    p = pane(vault, "", (0, 0))
    keys(p, *"[[Crimson Garden|")
    assert p.completion is None
    keys(p, "ctrl+a")
    assert p.completion is None


def test_completion_click_accepts(vault):
    p = pane(vault, "", (0, 0))
    keys(p, *"[[crim")
    draw(p)
    x, y, _ = p.completion.rows
    click(p, x + 2, y)
    assert p.doc.text == "[[Crimson Garden]]"


def test_completion_popup_flips_above_near_the_bottom(vault):
    p = pane(vault, "\n" * 30, (30, 0), h=20)
    keys(p, *"[[d")
    draw(p)
    _, y, _ = p.completion.rows
    cy = p._cursor_xy[1]
    assert y < cy


# --- switcher --------------------------------------------------------------------------------


def test_switcher_editing_and_navigation(vault):
    p = pane(vault, "")
    p.open_switcher()
    for k in [*"crim", "backspace"]:
        p.switcher_key(k)
    assert p.switcher.query == "cri"
    p.switcher_key("alt+backspace")
    assert p.switcher.query == ""
    p.switcher_key(Paste("du\nne"))
    assert p.switcher.query == "du ne"
    p.switcher_key("ctrl+u")
    assert p.switcher.query == ""
    n = len(p.switcher.items)
    p.switcher_key("tab")
    p.switcher_key("down")
    p.switcher_key("shift+tab")
    assert p.switcher.sel == 1
    p.switcher_key("up")
    p.switcher_key("up")
    assert p.switcher.sel == n - 1  # wraps around
    assert p.switcher_key("esc") is None and p.switcher is None


def test_switcher_shift_enter_and_create_mode(vault):
    p = pane(vault, "")
    p.open_switcher()
    for k in "Dune":
        p.switcher_key(k)
    assert p.switcher_key("shift+enter") == ("create", "Dune")
    p.open_switcher(create=True)
    for k in "Dun":
        p.switcher_key(k)
    assert p.switcher.items[0] == ""
    assert p.switcher_key("enter") == ("create", "Dun")


def test_switcher_mouse(vault):
    p = pane(vault, "")
    p.open_switcher()
    for k in "dune":
        p.switcher_key(k)
    draw(p)
    x, _, w, first = p.switcher.rect
    assert click(p, x + 3, first + 1) == "open:Notes/Dune"
    p.open_switcher()
    draw(p)
    click(p, 0, p.h - 2)  # outside the box closes it
    assert p.switcher is None


# --- mouse -----------------------------------------------------------------------------------


def test_wheel_scrolls_without_moving_the_cursor(vault):
    p = pane(vault, "\n".join(f"l{i}" for i in range(100)))
    p.on_mouse(Mouse(0, 0, 0, True, False, -1), 5, 5)
    draw(p)
    assert p.top == (3, 0) and p.doc.cur == (0, 0)
    p.on_mouse(Mouse(0, 0, 0, True, False, 1), 5, 5)
    assert p.top == (0, 0)


def test_drag_past_the_edges_scrolls_and_extends_selection(vault):
    p = pane(vault, "\n".join(f"line {i}" for i in range(100)), h=12)
    tx = p.text_x
    p.on_mouse(Mouse(0, 0, 0, True, False, 0), tx, 2)
    for _ in range(5):
        p.on_mouse(Mouse(0, 0, 0, True, True, 0), tx + 3, p.h - 1)
        draw(p)
    p.on_mouse(Mouse(0, 0, 0, False, False, 0), tx + 3, p.h - 1)
    assert p.top[0] > 0 and p.doc.selection() is not None
    assert p.doc.cur[0] > p.text_rows


def test_shift_click_extends_and_header_arrows(vault):
    p = pane(vault, "hello world")
    click(p, p.text_x + 5, 2, shift=True)
    assert p.doc.selected_text() == "hello"
    assert click(p, 2, 0) == "back" and click(p, 3, 0) == "forward"


def test_hover_and_ctrl_click_on_links(vault):
    p = pane(vault, "see [[Crimson Garden]] here")
    x = p.text_x + 8
    p.on_mouse(Mouse(0, 0, 3, True, True, 0), x, 2)
    assert p.hover_link == "Crimson Garden"
    p.on_mouse(Mouse(0, 0, 3, True, True, 0), p.text_x + 40, 2)
    assert p.hover_link is None
    assert click(p, x, 2, ctrl=True) == "follow" and p.link_under_cursor() == "Crimson Garden"


def test_click_below_the_text_goes_to_the_end(vault):
    p = pane(vault, "a\nb")
    click(p, p.text_x, p.h - 3)
    assert p.doc.cur == (1, 1)


def test_status_bar_keeps_the_help_hint_in_narrow_panes(vault):
    p = pane(vault, "some words here", w=32)
    p.message = ""
    assert "F1 keys" in row_text(draw(p), p.h - 1)
    p.doc.insert(" [[Crimson Garden]]")
    p.doc.move_to((0, 20))
    p.message = ""
    assert "ctrl+enter" in row_text(draw(pane(vault, "[[Crimson Garden]]", (0, 4), w=90)), 19)


def test_status_bar_modes_and_recording(vault):
    p = pane(vault, "")
    p.mode, p.recording, p.message = "graph", 2.5, ""
    status = row_text(draw(p), p.h - 1)
    assert "REC  2.5s" in status and "GRAPH" in status
    p.mode = "files"
    assert "FILES" in row_text(draw(p), p.h - 1)


def test_header_shows_folder_and_unsaved_dot(vault):
    p = EditorPane(vault)
    p.load("Books/Dune", "x")
    p.resize(0, 60, 10)
    p.doc.insert("y")
    assert "Books / Dune ●" in row_text(draw(p), 0)


def test_code_blocks_selection_and_wrapping_render(vault):
    text = "```\ncode\n```\n" + "word " * 40
    p = pane(vault, text, w=40)
    p.doc.move_to((1, 0))
    p.doc.move_to((3, 10), select=True)
    s = draw(p)
    assert row_text(s, 3).strip() == "code"
    assert sum(1 for y in range(p.h) if "word" in row_text(s, y)) > 1  # soft-wrapped
    selected = [st.bg for ch, st in s.rows[3] if ch == "c"]
    assert selected and selected[0] != s.rows[3][0][1].bg


def test_prompts_take_a_name_or_a_yes(vault):
    p = pane(vault, "")
    p.open_prompt("new_folder", "", "New folder")
    for k in ["A", "b", "backspace", "c"]:
        assert p.prompt_key(k) is None
    p.prompt.error = "taken"
    p.prompt_key("d")
    assert p.prompt.error == ""  # typing clears the error
    answer = p.prompt_key("enter")
    assert answer is p.prompt and answer.input == "Acd"  # the app closes it once the folder exists
    assert any("› Acd" in row_text(draw(p), y) for y in range(p.h))
    p.prompt_key("esc")
    assert p.prompt is None
    p.open_prompt("trash", "Home", "Move?")
    assert p.prompt_key("x") is None
    assert p.prompt_key("y") is p.prompt


def vim_pane(vault, text: str) -> EditorPane:
    p = EditorPane(vault, vim=True)
    p.load("Home", text)
    p.resize(0, 60, 20)
    p.message = ""
    return p


def test_vim_modes_show_in_the_status_bar_and_cursor(vault):
    p = vim_pane(vault, "hello")
    assert " NORMAL " in row_text(draw(p), 19) and p.cursor_shape() == 2  # block
    keys(p, "i")
    assert " INSERT " in row_text(draw(p), 19) and p.cursor_shape() == 5  # bar
    keys(p, "esc", "v", "l")
    s = draw(p)
    assert " VISUAL " in row_text(s, 19)
    tx = p.text_x
    selected = sum(1 for _, st in s.rows[2][tx : tx + 3] if st.bg == Theme().selection)
    assert selected == 2  # visual mode covers the character under the cursor too
    keys(p, "esc", ":", "w")
    status = row_text(draw(p), 19)
    assert " NORMAL " in status and status.rstrip().endswith(":w")
    assert p.draw(Surface(0, 0, 60, 20, Style()))[1] == 19  # the cursor is on the command line


def test_vim_normal_mode_types_nothing_and_autocomplete_waits_for_insert(vault):
    p = vim_pane(vault, "")
    keys(p, "[", "[")  # normal mode: commands, not text
    assert p.doc.text == "" and p.completion is None
    keys(p, "i", *"[[cri")
    assert p.completion is not None
    keys(p, "esc")
    assert p.completion is None and p.vim.mode == "NORMAL"
    assert p.doc.text == "[[cri]]"


def test_the_focused_pane_shows_even_with_a_message(vault):
    p = pane(vault, "")
    p.mode = "files"
    p.flash("Saved")
    status = row_text(draw(p), p.h - 1)
    assert " FILES " in status and "Saved" in status


def test_mode_hints_shrink_to_whole_phrases(vault):
    for w in (100, 60, 40, 24):
        p = pane(vault, "", w=w)
        p.mode, p.message = "graph", ""
        hint = row_text(draw(p), p.h - 1).split(" GRAPH ")[1].strip()
        assert hint.endswith("esc back"), (w, hint)
