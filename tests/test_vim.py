from lethyn.editor import Document
from lethyn.vim import INSERT, NORMAL, Action, Vim


def setup(text: str, cur=(0, 0)) -> tuple[Vim, Document]:
    d = Document(text)
    d.move_to(cur)
    return Vim(), d


def keys(v: Vim, d: Document, ks: str) -> list[Action]:
    """Space-separated keys; insert mode types them, `esc` leaves it. <name> is a named key."""
    out = []
    for k in ks.split(" "):
        if not k:
            continue
        if len(k) > 2 and k.startswith("<"):
            k = k[1:-1]
        if v.mode == INSERT:
            v.leave_insert(d) if k == "esc" else d.insert(k)
            continue
        out += v.key(d, k, 20)
    return out


def test_motions():
    v, d = setup("foo bar.baz  qux\nsecond line\n\nlast")
    for ks, cur in [("w", (0, 4)), ("w", (0, 7)), ("W", (0, 13)), ("e", (0, 15)), ("b b", (0, 8)),
                    ("$", (0, 15)), ("0 j", (1, 0)), ("G", (3, 0)), ("g g", (0, 0)), ("2 j", (2, 0)),
                    ("}", (3, 3)), ("g g f z", (0, 10)), ("0 t .", (0, 6)), ("3 G", (2, 0)), ("1 G", (0, 0))]:
        keys(v, d, ks)
        assert d.cur == cur, ks


def test_operators_with_motions_and_counts():
    v, d = setup("one two three four")
    keys(v, d, "d w")
    assert d.text == "two three four"
    keys(v, d, "2 d w")
    assert d.text == "four"
    v, d = setup("one two three", (0, 4))
    keys(v, d, "c w T W O esc")
    assert d.text == "one TWO three" and v.mode == NORMAL
    v, d = setup("keep this", (0, 5))
    keys(v, d, "d $")
    assert d.text == "keep "
    keys(v, d, "u")
    assert d.text == "keep this"
    v, d = setup("last word\nnext", (0, 5))
    keys(v, d, "d w")
    assert d.text == "last \nnext"  # dw stops at the end of the line


def test_lines_yank_put_and_registers():
    v, d = setup("a\nb\nc")
    keys(v, d, "y y j p")
    assert d.text == "a\nb\na\nc" and d.cur == (2, 0)
    keys(v, d, "2 d d")
    assert d.text == "a\nb"
    keys(v, d, "g g P")
    assert d.text == "a\nc\na\nb"
    v, d = setup("abc")
    keys(v, d, "x p")
    assert d.text == "bac"
    v, d = setup("last", (0, 1))
    keys(v, d, "d d")
    assert d.text == ""


def test_insert_commands():
    v, d = setup("  item", (0, 3))
    keys(v, d, "o x esc")
    assert d.text == "  item\n  x"
    keys(v, d, "O y esc")
    assert d.text == "  item\n  y\n  x"
    keys(v, d, "A ! esc I > esc")
    assert d.text == "  item\n  >y!\n  x"
    v, d = setup("ac")
    keys(v, d, "a b esc")
    assert (d.text, d.cur) == ("abc", (0, 1))


def test_text_objects():
    v, d = setup('say "hello there" now (a (b) c)', (0, 7))
    keys(v, d, 'c i " x esc')
    assert d.text == 'say "x" now (a (b) c)'
    keys(v, d, "f a d i (")
    assert d.text == 'say "x" now ()'
    v, d = setup("one two three", (0, 5))
    keys(v, d, "d a w")
    assert d.text == "one three"
    keys(v, d, "y i w")
    assert v.register == ("three", False)


def test_visual_modes():
    v, d = setup("hello world")
    keys(v, d, "v e")
    assert v.selection(d) == ((0, 0), (0, 5))  # includes the cursor's character
    keys(v, d, "d")
    assert d.text == " world" and v.mode == NORMAL
    v, d = setup("a\nb\nc")
    keys(v, d, "V j y")
    assert v.register == ("a\nb\n", True)
    keys(v, d, "V >")
    assert d.lines[0] == "\ta"


def test_search_and_commands():
    v, d = setup("Alpha beta\nalpha gamma\nALPHA")
    for k in ["/", *"alpha", "enter"]:
        v.key(d, k, 20)
    assert d.cur == (1, 0)  # smart case: lowercase matches any case
    keys(v, d, "n")
    assert d.cur == (2, 0)
    keys(v, d, "n")
    assert d.cur == (0, 0)  # wraps around
    keys(v, d, "N")
    assert d.cur == (2, 0)

    def run(cmd: str) -> list[Action]:
        for k in [":", *cmd]:
            v.key(d, k, 20)
        return v.key(d, "enter", 20)

    assert run("wq") == [Action("savequit")]
    assert run("e Fresh note") == [Action("open", "Fresh note")]
    assert run("rename New") == [Action("rename", "New")]
    assert run("bogus")[0].kind == "message"
    run("2")
    assert d.cur == (1, 0)


def test_other_normal_keys():
    v, d = setup("ab\n  cd")
    keys(v, d, "J")
    assert d.text == "ab cd"
    keys(v, d, "0 r x")
    assert (d.text, d.cur) == ("xb cd", (0, 0))  # r leaves the cursor on the character
    keys(v, d, "~")
    assert (d.text, d.cur) == ("Xb cd", (0, 1))
    assert keys(v, d, "<ctrl+w> h") == [Action("pane", "h")]
    assert keys(v, d, "g f") == [Action("follow")]
    assert keys(v, d, "z z") == [Action("scroll", "z")]
    keys(v, d, "D")
    assert d.text == "X"
    keys(v, d, "u")
    assert d.text == "Xb cd"
    keys(v, d, "<ctrl+r>")
    assert d.text == "X"


def test_ctrl_n_p_move_by_lines():
    v, d = setup("a\nb\nc", (2, 0))
    keys(v, d, "<ctrl+p>")
    assert d.cur == (1, 0)
    keys(v, d, "<ctrl+n>")
    assert d.cur == (2, 0)


def test_text_objects_on_empty_and_multibyte_text():
    for text, cur in [("", (0, 0)), ("é", (0, 0)), ('a"é"b', (0, 2)), ("日(本)", (0, 3))]:
        for ks in ['d i "', "d a '", "c i (", "y a b", "d i {", "v i ["]:
            v, d = setup(text, cur)
            keys(v, d, ks)
            r, c = d.cur
            assert r < len(d.lines) and c <= len(d.lines[r]), (text, ks)
    v, d = setup('a"é"b', (0, 2))
    keys(v, d, 'd i "')
    assert d.text == 'a""b'
