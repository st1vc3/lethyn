"""Vim-style modal editing for the editor pane (opt-in with `editor: vim: true`).

Normal, insert, visual and visual-line modes; counts, operators (d c y > <) with motions and text
objects, registers, search, and a few `:` commands. Insert mode is the pane's ordinary editing;
everything else is handled here, on the pane's Document.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from .editor import Document, Pos, col_at_x, text_width
from .markdown import link_at

NORMAL, INSERT, VISUAL, VISUAL_LINE = "NORMAL", "INSERT", "VISUAL", "V-LINE"
EXCLUSIVE, INCLUSIVE, LINES = "exclusive", "inclusive", "lines"  # what a motion reaches
PENDING = "pending"  # a motion or command waiting for more keys


@dataclass
class Action:
    """What a vim key asks the rest of the app to do: save, quit, savequit, open (arg: a note),
    rename (arg: a name), follow, back, forward, pane (arg: h j k l w), yanked, scroll (arg: z t
    b), message (arg: text)."""

    kind: str
    arg: str = ""


SPACE, WORD, PUNCT = 0, 1, 2


def _class(c: str, big: bool) -> int:
    if c.isspace():
        return SPACE
    return WORD if big or c.isalnum() or c == "_" else PUNCT


class Flat:
    """The document as one character sequence ("\\n" between lines), with each character's position."""

    def __init__(self, doc: Document) -> None:
        self.chars: list[str] = []
        self.pos: list[Pos] = []
        for r, line in enumerate(doc.lines):
            for c, ch in enumerate(line):
                self.chars.append(ch)
                self.pos.append((r, c))
            if r + 1 < len(doc.lines):
                self.chars.append("\n")
                self.pos.append((r, len(line)))
        self.pos.append((len(doc.lines) - 1, len(doc.lines[-1])))  # end sentinel

    def index(self, p: Pos) -> int:
        lo, hi = 0, len(self.pos)
        while lo < hi:
            mid = (lo + hi) // 2
            if self.pos[mid] < p:
                lo = mid + 1
            else:
                hi = mid
        return lo

    def cls(self, i: int, big: bool) -> int:
        return _class(self.chars[i], big)


def _word_forward(f: Flat, i: int, big: bool) -> int:
    n = len(f.chars)
    if i >= n:
        return n
    c0 = f.cls(i, big)
    if c0 != SPACE:
        while i < n and f.cls(i, big) == c0:
            i += 1
    while i < n and f.cls(i, big) == SPACE:
        if f.chars[i] == "\n" and i + 1 < n and f.chars[i + 1] == "\n":
            return i + 1  # an empty line counts as a word
        i += 1
    return i


def _word_end(f: Flat, i: int, big: bool) -> int:
    n = len(f.chars)
    j = i + 1
    while j < n and f.cls(j, big) == SPACE:
        j += 1
    if j >= n:
        return max(n - 1, i)
    c = f.cls(j, big)
    while j + 1 < n and f.cls(j + 1, big) == c:
        j += 1
    return j


def _word_back(f: Flat, i: int, big: bool) -> int:
    if i == 0:
        return 0
    j = i - 1
    while j > 0 and f.cls(j, big) == SPACE:
        if f.chars[j] == "\n" and f.chars[j - 1] == "\n":
            return j
        j -= 1
    c = f.cls(j, big)
    while j > 0 and f.cls(j - 1, big) == c:
        j -= 1
    return j


def _last_char(doc: Document, r: int) -> int:
    return max(0, len(doc.lines[r]) - 1)


def _first_non_blank(doc: Document, r: int) -> int:
    line = doc.lines[r]
    return len(line) - len(line.lstrip())


def _clamp_normal(doc: Document, p: Pos) -> Pos:
    return p[0], min(p[1], _last_char(doc, p[0]))


def _digits(keys: list[str], i: int) -> tuple[int, int]:
    """A count at keys[i:] (0 when there is none) and the index after it."""
    count = 0
    while i < len(keys) and len(keys[i]) == 1 and keys[i].isdigit() and not (count == 0 and keys[i] == "0"):
        count = count * 10 + int(keys[i])
        i += 1
    return count, i


@dataclass
class Vim:
    mode: str = NORMAL
    keys: list[str] = field(default_factory=list)
    cmdline: str | None = None  # ":" "/" or "?" and what was typed after it
    search: tuple[str, bool] | None = None  # pattern, backwards
    find: tuple[str, str] | None = None  # last f/t/F/T and its character
    register: tuple[str, bool] = ("", False)  # the unnamed register: text, whole lines

    @property
    def pending(self) -> str:
        return "".join(self.keys)

    def enter_insert(self, doc: Document) -> None:
        self.mode = INSERT
        doc.anchor = None

    def leave_insert(self, doc: Document) -> None:
        """Esc in insert mode: back to normal, the cursor onto the last character typed."""
        self.mode = NORMAL
        r, c = doc.cur
        doc.move_to((r, max(0, c - 1)))

    def settle(self, doc: Document) -> None:
        """After a mouse click or drag: a selection is visual mode, and the cursor sits on a character."""
        if self.mode in (VISUAL, VISUAL_LINE) and doc.anchor is None:
            self.mode = NORMAL  # a plain click ends visual mode
        if self.mode == NORMAL and doc.selection():
            self.mode = VISUAL  # a mouse drag selected text
            doc.cur = (doc.cur[0], max(0, doc.cur[1] - 1))
        if self.mode == NORMAL:
            doc.cur = _clamp_normal(doc, doc.cur)

    def selection(self, doc: Document) -> tuple[Pos, Pos] | None:
        """The selected range for drawing: visual mode includes the character under the cursor."""
        if doc.anchor is None:
            return None
        lo, hi = sorted((doc.anchor, doc.cur))
        if self.mode == VISUAL:
            return lo, (hi[0], min(hi[1] + 1, len(doc.lines[hi[0]])))
        if self.mode == VISUAL_LINE:
            return (lo[0], 0), (hi[0], len(doc.lines[hi[0]]))
        return doc.selection()

    def key(self, doc: Document, key: str, page: int) -> list[Action]:
        """A key in normal, visual or command-line mode. `page` is the editor height in rows."""
        if self.cmdline is not None:
            return self._cmdline_key(doc, key)
        if key == "esc":
            self.keys = []
            if self.mode != NORMAL:
                self.mode = NORMAL
                doc.anchor = None
                doc.cur = _clamp_normal(doc, doc.cur)
            return []
        self.keys.append(key)
        actions = self._run(doc, page)
        if actions is None:
            return []  # waiting for more keys
        self.keys = []
        if self.mode == NORMAL:
            doc.cur = _clamp_normal(doc, doc.cur)
        return actions

    def _cmdline_key(self, doc: Document, key: str) -> list[Action]:
        line = self.cmdline or ""
        if key == "esc":
            self.cmdline = None
        elif key == "backspace":
            self.cmdline = line[:-1] if len(line) > 1 else None
        elif key == "enter":
            self.cmdline = None
            kind, text = line[0], line[1:]
            if kind == ":":
                return _command(doc, text.strip())
            if text:
                self.search = (text, kind == "?")
            return self._search_next(doc, False, 1)
        elif len(key) == 1:
            self.cmdline = line + key
        return []

    def _search_next(self, doc: Document, reverse: bool, count: int) -> list[Action]:
        if self.search is None:
            return [Action("message", "No previous search")]
        pat, back = self.search
        backward = back != reverse
        text = doc.text
        hay, needle = (text, pat) if any(c.isupper() for c in pat) else (text.lower(), pat.lower())  # smart case
        if len(hay) != len(text):
            hay = text
        starts = []
        i = hay.find(needle)
        while i >= 0:
            starts.append(i)
            i = hay.find(needle, i + 1)
        if not starts:
            return [Action("message", f"Not found: {pat}")]
        line_starts = []
        acc = 0
        for line in doc.lines:
            line_starts.append(acc)
            acc += len(line) + 1
        target = line_starts[doc.cur[0]] + doc.cur[1]
        for _ in range(count):
            if backward:
                target = next((s for s in reversed(starts) if s < target), starts[-1])
            else:
                target = next((s for s in starts if s > target), starts[0])
        r = max(i for i, s in enumerate(line_starts) if s <= target)
        doc.move_to((r, target - line_starts[r]), select=self.mode != NORMAL)
        return []

    def _run(self, doc: Document, page: int) -> list[Action] | None:
        """Interpret the pending keys. None: incomplete, wait for more."""
        keys = self.keys
        count, i = _digits(keys, 0)
        if i >= len(keys):
            return None
        k, rest = keys[i], keys[i + 1 :]
        visual = self.mode in (VISUAL, VISUAL_LINE)
        n = max(count, 1)

        # Operators: d c y > <, followed by a motion, a text object, or themselves (whole lines).
        if k in ("d", "c", "y", ">", "<"):
            if visual:
                return self._operate_visual(doc, k)
            count2, j = _digits(rest, 0)
            total = n * max(count2, 1)
            if j >= len(rest):
                return None
            m = rest[j]
            if m == k:
                r = doc.cur[0]
                return self._operate(doc, k, (r, 0), (min(r + total - 1, len(doc.lines) - 1), 0), LINES)
            if m in ("i", "a"):
                if len(rest) <= j + 1:
                    return None
                obj = _text_object(doc, m == "a", rest[j + 1])
                return self._operate(doc, k, *obj, EXCLUSIVE) if obj else []
            motion = {("c", "w"): "e", ("c", "W"): "E"}.get((k, m), m)  # cw acts like ce, as in vim
            got = self._motion(doc, [motion, *rest[j + 1 :]], total, page, True)
            if got is None:
                return []
            if got == PENDING:
                return None
            end, reach = got
            if motion == "w" and end[0] > doc.cur[0] and reach == EXCLUSIVE:
                end = (doc.cur[0], len(doc.lines[doc.cur[0]]))  # dw on the line's last word stops at its end
                if end <= doc.cur:
                    reach = INCLUSIVE
            return self._operate(doc, k, doc.cur, end, reach)

        if visual and k in ("i", "a"):
            if not rest:
                return None
            obj = _text_object(doc, k == "a", rest[0])
            if obj:
                doc.anchor, doc.cur = obj[0], (obj[1][0], max(0, obj[1][1] - 1))
            return []

        out: list[Action] = []
        r, c = doc.cur
        line = doc.lines[r]
        if k == "o" and visual:
            doc.anchor, doc.cur = doc.cur, doc.anchor or doc.cur
        elif k == "i":
            self.enter_insert(doc)
        elif k == "a":
            self.enter_insert(doc)
            doc.move_to((r, min(c + 1, len(line))))
        elif k == "I":
            self.enter_insert(doc)
            doc.move_to((r, _first_non_blank(doc, r)))
        elif k == "A":
            self.enter_insert(doc)
            doc.move_to((r, len(line)))
        elif k in ("o", "O"):
            indent = line[: _first_non_blank(doc, r)]
            self.enter_insert(doc)
            if k == "o":
                doc.replace((r, len(line)), (r, len(line)), "\n" + indent)
            else:
                doc.replace((r, 0), (r, 0), indent + "\n")
                doc.move_to((r, len(indent)))
        elif k in ("v", "V"):
            mode = VISUAL if k == "v" else VISUAL_LINE
            if self.mode == mode:
                self.mode, doc.anchor = NORMAL, None
            else:
                if not visual:
                    doc.anchor = doc.cur
                self.mode = mode
        elif k in ("x", "X") and visual:
            out = self._operate_visual(doc, "d")
        elif k in ("J", "~") and visual:
            a, b = self.selection(doc) or (doc.cur, doc.cur)
            if k == "J":
                _join(doc, a[0], max(b[0] - a[0], 1))
            else:
                _toggle_case(doc, a, b)
            self.mode, doc.anchor = NORMAL, None
        elif k == "x":
            end = min(c + n, len(line))
            if end > c:
                self.register = (line[c:end], False)
                doc.replace((r, c), (r, end), "")
        elif k == "X":
            start = max(0, c - n)
            if start < c:
                self.register = (line[start:c], False)
                doc.replace((r, start), (r, c), "")
        elif k in ("D", "C"):
            out = self._operate(doc, "d" if k == "D" else "c", doc.cur, (r, len(line)), EXCLUSIVE)
        elif k == "s":
            out = self._operate(doc, "c", doc.cur, (r, min(c + n, len(line))), EXCLUSIVE)
        elif k in ("S", "Y"):
            out = self._operate(doc, "c" if k == "S" else "y", (r, 0), (min(r + n - 1, len(doc.lines) - 1), 0), LINES)
        elif k in ("p", "P"):
            self._put(doc, k == "p", n)
        elif k in ("u", "ctrl+r"):
            for _ in range(n):
                if not (doc.undo() if k == "u" else doc.redo()):
                    out.append(Action("message", f"Already at {'oldest' if k == 'u' else 'newest'} change"))
                    break
        elif k == "r":
            if not rest:
                return None
            ch = " " if rest[0] == "space" else rest[0]
            if len(ch) == 1 and c + n <= len(line):
                doc.replace((r, c), (r, c + n), ch * n)
                doc.move_to((r, c + n - 1))
        elif k == "J":
            _join(doc, r, max(n, 2) - 1)
        elif k == "~":
            end = min(c + n, len(line))
            _toggle_case(doc, (r, c), (r, end))
            doc.move_to((r, end))
        elif k in (":", "/", "?"):
            self.cmdline = k
        elif k in ("n", "N"):
            out = self._search_next(doc, k == "N", n)
        elif k == "g" and rest[:1] == ["f"] or (k == "enter" and link_at(line, c)):
            out.append(Action("follow"))
        elif k in ("ctrl+o", "ctrl+i"):
            out.append(Action("back" if k == "ctrl+o" else "forward"))
        elif k == "ctrl+w":
            if not rest:
                return None
            if rest[0] in ("h", "j", "k", "l", "w"):
                out.append(Action("pane", rest[0]))
        elif k == "z":
            if not rest:
                return None
            kind = {"z": "z", "t": "t", "enter": "t", "b": "b", "-": "b"}.get(rest[0])
            if kind:
                out.append(Action("scroll", kind))
        else:
            got = self._motion(doc, [k, *rest], n, page, False)
            if got == PENDING:
                return None
            if got is not None:
                p, reach = got
                keep_goal = k in ("j", "k", "down", "up", "ctrl+n", "ctrl+p", "ctrl+d", "ctrl+u")
                if reach == LINES and not keep_goal:
                    p = (p[0], _first_non_blank(doc, p[0]))
                doc.move_to(p, select=visual, keep_goal=keep_goal)
        return out

    def _motion(self, doc: Document, keys: list[str], n: int, page: int, operator: bool):  # noqa: ANN202
        """Where a motion lands: (position, reach), PENDING, or None when it isn't one."""
        k = keys[0]
        r, c = doc.cur
        last = len(doc.lines) - 1
        if k in ("h", "left", "backspace"):
            return (r, max(0, c - n)), EXCLUSIVE
        if k in ("l", "right", "space", " "):
            limit = len(doc.lines[r]) if operator else _last_char(doc, r)
            return (r, min(c + n, limit)), EXCLUSIVE
        if k in ("j", "k", "down", "up", "ctrl+n", "ctrl+p", "ctrl+d", "ctrl+u"):
            down = k in ("j", "down", "ctrl+n", "ctrl+d")
            lines = max(page // 2, 1) if k in ("ctrl+d", "ctrl+u") else n
            target = min(r + lines, last) if down else max(r - lines, 0)
            if target == r and not operator:
                return None
            if doc.goal_x is None:
                doc.goal_x = text_width(doc.lines[r][:c])
            line = doc.lines[target]
            return (target, col_at_x(line, 0, len(line), doc.goal_x)), LINES
        if k in ("w", "W", "e", "E", "b", "B"):
            f = Flat(doc)
            i = f.index((r, c))
            step = {"w": _word_forward, "e": _word_end, "b": _word_back}[k.lower()]
            for _ in range(n):
                i = step(f, i, k.isupper())
            return f.pos[min(i, len(f.chars))], INCLUSIVE if k in ("e", "E") else EXCLUSIVE
        if k in ("0", "home"):
            return (r, 0), EXCLUSIVE
        if k == "^":
            return (r, _first_non_blank(doc, r)), EXCLUSIVE
        if k in ("$", "end"):
            t = min(r + n - 1, last)
            return ((t, len(doc.lines[t])), EXCLUSIVE) if operator else ((t, _last_char(doc, t)), INCLUSIVE)
        if k == "G":
            line = n if n > 1 or len(self.keys) > 1 and self.keys[0].isdigit() else last + 1
            return (min(max(line, 1), last + 1) - 1, 0), LINES
        if k == "g":
            if len(keys) < 2:
                return PENDING
            if keys[1] == "g":
                return (min(max(n, 1), last + 1) - 1, 0), LINES
            if keys[1] == "e":
                f = Flat(doc)
                i = f.index((r, c))
                for _ in range(n):
                    i = _word_back(f, i, False)
                return f.pos[i], INCLUSIVE
            return None
        if k in ("}", "{"):
            t = r
            blank = lambda i: not doc.lines[i].strip()  # noqa: E731
            for _ in range(n):
                if k == "}":
                    while t < last and blank(t):
                        t += 1
                    while t < last and not blank(t):
                        t += 1
                else:
                    while t > 0 and blank(t):
                        t -= 1
                    while t > 0 and not blank(t):
                        t -= 1
            col = len(doc.lines[t]) if k == "}" and t == last and not blank(t) else 0
            return (t, col), EXCLUSIVE
        if k in ("f", "t", "F", "T"):
            if len(keys) < 2:
                return PENDING
            ch = " " if keys[1] == "space" else keys[1][:1]
            self.find = (k, ch)
            return _find_in_line(doc, k, ch, n)
        if k in (";", ","):
            if self.find is None:
                return None
            kind, ch = self.find
            if k == ",":
                kind = {"f": "F", "F": "f", "t": "T", "T": "t"}[kind]
            return _find_in_line(doc, kind, ch, n)
        if k in ("n", "N"):
            before = doc.cur
            self._search_next(doc, k == "N", n)
            p, doc.cur = doc.cur, before
            return p, EXCLUSIVE
        return None

    def _operate(self, doc: Document, op: str, a: Pos, b: Pos, reach: str) -> list[Action]:
        """Apply operator `op` from `a` to `b` (either order)."""
        lo, hi = sorted((a, b))
        if reach == LINES:
            r0, r1 = lo[0], hi[0]
            text = "".join(line + "\n" for line in doc.lines[r0 : r1 + 1])
            if op == "y":
                self.register = (text, True)
                doc.move_to((r0, min(doc.cur[1], _last_char(doc, r0))))
                return [Action("yanked")]
            if op in (">", "<"):
                cur = doc.cur
                doc.anchor, doc.cur = (r0, 0), (r1, len(doc.lines[r1]))
                doc.indent(outdent=op == "<")
                doc.anchor = None
                doc.move_to((cur[0], _first_non_blank(doc, cur[0])))
                return []
            self.register = (text, True)
            if op == "c":
                indent = doc.lines[r0][: _first_non_blank(doc, r0)]
                doc.replace((r0, 0), (r1, len(doc.lines[r1])), indent)
                self.enter_insert(doc)
                return [Action("yanked")]
            if r1 < len(doc.lines) - 1:
                doc.replace((r0, 0), (r1 + 1, 0), "")
            elif r0 > 0:
                doc.replace((r0 - 1, len(doc.lines[r0 - 1])), (r1, len(doc.lines[r1])), "")
            else:
                doc.replace((r0, 0), (r1, len(doc.lines[r1])), "")
            r = min(r0, len(doc.lines) - 1)
            doc.move_to((r, _first_non_blank(doc, r)))
            return [Action("yanked")]
        if reach == INCLUSIVE and hi[1] < len(doc.lines[hi[0]]):
            hi = (hi[0], hi[1] + 1)
        if lo == hi and op != "c":
            return []
        text = doc.get_text(lo, hi)
        if op == "y":
            self.register = (text, False)
            doc.move_to(lo)
            return [Action("yanked")]
        if op in (">", "<"):
            return self._operate(doc, op, lo, hi, LINES)
        self.register = (text, False)
        doc.replace(lo, hi, "")
        if op == "c":
            self.enter_insert(doc)
        return [Action("yanked")]

    def _operate_visual(self, doc: Document, op: str) -> list[Action]:
        lines = self.mode == VISUAL_LINE
        anchor, cur = doc.anchor or doc.cur, doc.cur
        self.mode, doc.anchor = NORMAL, None
        return self._operate(doc, op, anchor, cur, LINES if lines else INCLUSIVE)

    def _put(self, doc: Document, after: bool, n: int) -> None:
        text, lines = self.register
        if not text:
            return
        r, c = doc.cur
        if lines:
            body = text * n
            if after:
                end = (r, len(doc.lines[r]))
                doc.replace(end, end, "\n" + body.rstrip("\n"))
                doc.move_to((r + 1, _first_non_blank(doc, r + 1)))
            else:
                doc.replace((r, 0), (r, 0), body)
                doc.move_to((r, _first_non_blank(doc, r)))
            return
        at = (r, c + 1) if after and doc.lines[r] else (r, c)
        doc.replace(at, at, text * n)
        end = doc.cur
        doc.move_to((end[0], max(0, end[1] - 1)))


def _find_in_line(doc: Document, kind: str, ch: str, n: int):  # noqa: ANN202
    r, c = doc.cur
    line = doc.lines[r]
    hits = 0
    if kind in ("f", "t"):
        for i in range(c + 1, len(line)):
            if line[i] == ch:
                hits += 1
                if hits == n:
                    return (r, i - 1 if kind == "t" else i), INCLUSIVE
    else:
        for i in range(c - 1, -1, -1):
            if line[i] == ch:
                hits += 1
                if hits == n:
                    return (r, i + 1 if kind == "T" else i), EXCLUSIVE
    return None


def _text_object(doc: Document, around: bool, obj: str) -> tuple[Pos, Pos] | None:
    """The range of a text object (`around`: with its surroundings) at the cursor."""
    r, c = doc.cur
    line = doc.lines[r]
    if obj in ("w", "W"):
        big = obj == "W"
        f = Flat(doc)
        i = f.index((r, c))
        if i >= len(f.chars):
            return None
        cls = f.cls(i, big)
        a = b = i
        while a > 0 and f.cls(a - 1, big) == cls and f.chars[a - 1] != "\n":
            a -= 1
        while b < len(f.chars) and f.cls(b, big) == cls and f.chars[b] != "\n":
            b += 1
        if around:
            b0 = b
            while b < len(f.chars) and f.chars[b] != "\n" and f.cls(b, big) == SPACE:
                b += 1
            if b == b0:
                while a > 0 and f.chars[a - 1] != "\n" and f.cls(a - 1, big) == SPACE:
                    a -= 1
        return f.pos[a], f.pos[b]
    if obj in ('"', "'", "`"):
        before = line.rfind(obj, 0, c + 1)
        after = line.find(obj, before + 1) if before >= 0 else -1
        if after < 0:
            return None
        return ((r, before), (r, after + 1)) if around else ((r, before + 1), (r, after))
    pairs = {"(": "()", ")": "()", "b": "()", "[": "[]", "]": "[]", "{": "{}", "}": "{}", "B": "{}",
             "<": "<>", ">": "<>"}
    if obj not in pairs:
        return None
    open_, close = pairs[obj]
    f = Flat(doc)
    i = f.index((r, c))
    depth, a = 0, None
    for k in range(min(i, len(f.chars) - 1), -1, -1):
        ch = f.chars[k]
        if ch == close and k != i:
            depth += 1
        elif ch == open_:
            if depth == 0:
                a = k
                break
            depth -= 1
    if a is None:
        return None
    depth, b = 0, None
    for k in range(a + 1, len(f.chars)):
        ch = f.chars[k]
        if ch == open_:
            depth += 1
        elif ch == close:
            if depth == 0:
                b = k
                break
            depth -= 1
    if b is None:
        return None
    return (f.pos[a], f.pos[b + 1]) if around else (f.pos[a + 1], f.pos[b])


def _join(doc: Document, r: int, n: int) -> None:
    """Join `n` lines below `r` onto it, with single spaces (vim's J)."""
    for _ in range(n):
        if r + 1 >= len(doc.lines):
            break
        end = len(doc.lines[r])
        nxt = doc.lines[r + 1]
        skip = len(nxt) - len(nxt.lstrip())
        sep = "" if doc.lines[r].endswith(" ") or not nxt.strip() or end == 0 else " "
        doc.replace((r, end), (r + 1, skip), sep)
        doc.move_to((r, end))


def _toggle_case(doc: Document, a: Pos, b: Pos) -> None:
    text = doc.get_text(a, b)
    if (flipped := text.swapcase()) != text:
        doc.replace(a, b, flipped)
    doc.move_to(a)


def _command(doc: Document, cmd: str) -> list[Action]:
    """A `:` command."""
    name, _, arg = cmd.partition(" ")
    arg = arg.strip()
    if not name:
        return []
    if name in ("w", "write"):
        return [Action("save")]
    if name in ("q", "q!", "quit", "qa", "qa!"):
        return [Action("quit")]
    if name in ("wq", "x", "xit", "wqa"):
        return [Action("savequit")]
    if name in ("e", "edit", "o", "open") and arg:
        return [Action("open", arg)]
    if name in ("rename", "ren", "mv") and arg:
        return [Action("rename", arg)]
    if name in ("noh", "nohlsearch"):
        return []
    if name.isdigit():
        r = min(max(int(name), 1), len(doc.lines)) - 1
        doc.move_to((r, _first_non_blank(doc, r)))
        return []
    return [Action("message", f"Not a command: {cmd}")]
