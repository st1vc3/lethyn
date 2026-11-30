from lethyn.screen import ScreenDiff, Style, Surface, sgr

S = Style((200, 200, 200), (30, 30, 30))


def text(s: Surface, y: int) -> str:
    return "".join(ch for ch, _ in s.rows[y])


def test_sgr_encodes_all_attributes():
    st = Style((1, 2, 3), (4, 5, 6), bold=True, italic=True, underline=True, strike=True)
    assert sgr(st) == "\x1b[0;1;3;4;9;38;2;1;2;3;48;2;4;5;6m"
    assert sgr(Style()) == "\x1b[0m"


def test_put_clips_and_returns_the_next_column():
    s = Surface(0, 0, 10, 2, S)
    assert s.put(7, 0, "abcdef", S) == 10
    assert text(s, 0) == "       abc"
    assert s.put(0, 1, "abcdef", S, clip=3) == 3
    assert s.put(0, 5, "outside", S) == 0  # off-surface rows are ignored


def test_wide_characters_tabs_and_control_characters():
    s = Surface(0, 0, 10, 1, S)
    s.put(0, 0, "日\tx\x01 ", S)
    assert text(s, 0) == "日    x�  "
    s = Surface(0, 0, 3, 1, S)
    assert s.put(0, 0, "a日", S) == 3
    assert s.put(2, 0, "日", S) == 2  # doesn't fit in the last cell: not drawn


def test_overwriting_half_of_a_wide_character_blanks_the_other_half():
    s = Surface(0, 0, 6, 1, S)
    s.put(0, 0, "日本", S)
    s.put(1, 0, "x", S)
    assert text(s, 0) == " x本  "
    s.fill(2, 0, 1, S, "-")
    assert text(s, 0) == " x-   "


def test_encode_row_only_switches_style_when_it_changes():
    s = Surface(0, 0, 4, 1, S)
    s.put(0, 0, "ab", S.but(bold=True))
    row = s.encode_row(0)
    assert row.count("\x1b[") == 2 and row.endswith("  ")


def test_restyle_keeps_characters():
    s = Surface(0, 0, 4, 1, S)
    s.put(0, 0, "abcd", S)
    s.restyle(1, 0, 2, bg=(9, 9, 9))
    assert text(s, 0) == "abcd" and s.rows[0][1][1].bg == (9, 9, 9) and s.rows[0][3][1].bg == S.bg


def test_diff_sends_only_changed_rows_at_their_screen_position():
    d = ScreenDiff()
    s = Surface(5, 2, 4, 3, S)
    first = d.flush(s)
    assert first.count(b"\x1b[") >= 3 and b"\x1b[3;6H" in first
    assert d.flush(s) == b""  # nothing changed
    s2 = Surface(5, 2, 4, 3, S)
    s2.put(0, 1, "x", S)
    out = d.flush(s2)
    assert b"\x1b[4;6H" in out and b"\x1b[3;6H" not in out
    d.invalidate()
    assert d.flush(s2).count(b"H") == 3
