from lethyn.kitty import Mouse, Paste, parse_input


def keys(data: bytes):
    events, rest = parse_input(data)
    assert rest == b""
    return events


def test_text_and_utf8():
    assert keys("aé日".encode()) == ["a", "é", "日"]
    assert parse_input("é".encode()[:1]) == ([], "é".encode()[:1])


def test_legacy_and_kitty_keys_with_modifiers():
    assert keys(b"\x13\x7f\r\t") == ["ctrl+s", "backspace", "enter", "tab"]
    assert keys(b"\x1b[115;5u\x1b[13;5u\x1b[122;6u\x1b[27u") == ["ctrl+s", "ctrl+enter", "ctrl+shift+z", "esc"]
    assert keys(b"\x1b[1;5C\x1b[1;2A\x1b[1;7D\x1b[3~\x1b[5;5~\x1b[Z") == [
        "ctrl+right", "shift+up", "ctrl+alt+left", "delete", "ctrl+pageup", "shift+tab"]
    assert keys(b"\x1b[97;2u\x1b[32;2u") == ["A", " "]
    assert keys(b"\x1bb\x1b\x7f") == ["alt+b", "alt+backspace"]


def test_replies_are_swallowed():
    assert keys(b"\x1b_Gi=31;OK\x1b\\\x1b[?1016;1$y\x1b[?62;c\x1b[?1u") == []


def test_mouse_and_horizontal_wheel():
    (m,) = keys(b"\x1b[<16;10;20M")
    assert m == Mouse(9, 19, 0, True, False, 0, ctrl=True)
    (w,) = keys(b"\x1b[<65;1;1M")
    assert w.wheel == -1
    assert keys(b"\x1b[<66;1;1M\x1b[<67;1;1M") == []


def test_bracketed_paste_waits_for_the_end():
    events, rest = parse_input(b"\x1b[200~hello\r\nwor")
    assert events == [] and rest.startswith(b"\x1b[200~")
    assert keys(rest + b"ld\x1b[201~") == [Paste("hello\nworld")]


def test_incomplete_escape_waits():
    assert parse_input(b"\x1b[1;5") == ([], b"\x1b[1;5")
    assert parse_input(b"\x1b") == (["esc"], b"")


def test_key_repeat_and_release_events():
    from lethyn.kitty import Release, Repeat

    assert keys(b"\x1b[27u\x1b[27;1:2u\x1b[27;1:3u\x1b[115;5:3u\x1b[1;1:2A\x1b[1;5:1C") == [
        "esc", Repeat("esc"), Release("esc"), Release("ctrl+s"), Repeat("up"), "ctrl+right"]


def test_pointer_leave_is_not_a_drag_and_alt_takes_a_whole_character():
    (leave,) = keys(b"\x1b[<288;344;715M")  # kitty: LEAVE | MOTION
    assert leave.leave and leave.button == 3 and leave.motion
    (back,) = keys(b"\x1b[<128;5;5M")
    assert back.button == 8 and not back.leave
    assert keys("\x1bé".encode()) == ["alt+é"]
