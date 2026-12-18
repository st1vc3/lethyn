from lethyn.editor import Document, text_width, wrap


def doc(text: str, cur=(0, 0)) -> Document:
    d = Document(text)
    d.move_to(cur)
    return d


def test_insert_and_undo_groups_typing():
    d = doc("")
    for ch in "hello":
        d.type_char(ch)
    d.type_char(" ")
    for ch in "you":
        d.type_char(ch)
    assert d.text == "hello you"
    d.undo()
    assert d.text == "hello "
    d.undo()
    assert d.text == "hello"
    d.undo()
    assert d.text == ""
    d.redo()
    assert d.text == "hello"


def test_newline_continues_lists_and_ends_on_empty_item():
    d = doc("- one", (0, 5))
    d.newline()
    assert d.lines == ["- one", "- "]
    d.newline()
    assert d.lines == ["- one", ""]
    d = doc("3. three", (0, 8))
    d.newline()
    assert d.lines[1] == "4. "
    d = doc("  - [x] done", (0, 12))
    d.newline()
    assert d.lines[1] == "  - [ ] "


def test_double_bracket_autocloses_and_backspace_removes_pair():
    d = doc("")
    d.type_char("[")
    d.type_char("[")
    assert d.text == "[[]]" and d.cur == (0, 2)
    d.backspace()
    assert d.text == ""


def test_typing_closing_bracket_skips_over_autoinserted_one():
    d = doc("")
    for ch in "[[Note]]":
        d.type_char(ch)
    assert d.text == "[[Note]]" and d.cur == (0, 8)


def test_selection_replace_and_multiline_delete():
    d = doc("abc\ndef", (0, 1))
    d.move_to((1, 2), select=True)
    assert d.selected_text() == "bc\nde"
    d.insert("X")
    assert d.text == "aXf"


def test_backspace_and_delete_remove_the_selection():
    for key in ("backspace", "delete"):
        d = doc("abc\ndef", (0, 1))
        d.move_to((1, 2), select=True)
        d.backspace() if key == "backspace" else d.delete()
        assert (d.text, d.cur) == ("af", (0, 1)), key
        d.undo()
        assert d.text == "abc\ndef"


def test_word_motions():
    d = doc("foo bar_baz  qux", (0, 0))
    d.right(word=True)
    assert d.cur == (0, 3)
    d.right(word=True)
    assert d.cur == (0, 11)
    d.left(word=True)
    assert d.cur == (0, 4)
    d.backspace(word=True)
    assert d.text == "bar_baz  qux"


def test_wrap_breaks_after_spaces_and_hangs_trailing_space():
    line = "aaa bbb ccc"
    assert wrap(line, 8) == (0, 8)
    assert wrap("abcdefghij", 4) == (0, 4, 8)
    assert wrap("short", 80) == (0,)


def test_wide_characters_count_two_cells():
    assert text_width("日本") == 4
    assert wrap("日本語テキスト", 6) == (0, 3, 6)


def test_vertical_moves_follow_wrapped_rows_and_keep_column():
    d = doc("aaaa bbbb cccc\nxy", (0, 1))
    d.vertical(1, 5)  # rows: "aaaa ", "bbbb ", "cccc"
    assert d.cur == (0, 6)
    d.vertical(1, 5)
    assert d.cur == (0, 11)
    d.vertical(1, 5)
    assert d.cur == (1, 1)
    d.vertical(-3, 5)
    assert d.cur == (0, 1)


def test_indent_and_outdent_list_items():
    d = doc("- a\n- b", (1, 3))
    d.indent()
    assert d.lines[1] == "\t- b" and d.cur == (1, 4)
    d.indent(outdent=True)
    assert d.lines[1] == "- b" and d.cur == (1, 3)
