"""Markdown syntax highlighting for the editor: one line at a time, into styled spans.

Block state that spans lines (fenced code, front matter) comes from `line_states`, so a
visible line can be highlighted without looking at the rest of the document.
"""

from __future__ import annotations

import re
from collections.abc import Callable

Span = tuple[int, int, str]  # start, end, style name

PLAIN, CODE, FRONTMATTER = 0, 1, 2

_FENCE = re.compile(r"^\s*(```|~~~)")
_HEADING = re.compile(r"^(#{1,6})(\s+)")
_QUOTE = re.compile(r"^(\s*>+\s?)")
_LIST = re.compile(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[([ xX])\](\s|$))?")
_HR = re.compile(r"^\s*([-*_])(\s*\1){2,}\s*$")
_INLINE = re.compile(
    r"(?P<code>`[^`]+`)"
    r"|(?P<wiki>!?\[\[(?P<target>[^\[\]|#^]*)(?P<rest>[^\[\]]*)\]\])"
    r"|(?P<mdlink>!?\[(?P<mdtext>[^\]]*)\]\((?P<url>[^)\s]*)\))"
    r"|(?P<bare>https?://[^\s<>()\[\]]+)"
    r"|(?P<bold>(?P<bm>\*\*|__)(?=\S).+?(?<=\S)(?P=bm))"
    r"|(?P<italic>(?<![\w*])(?P<im>[*_])(?=[^\s*_]).+?(?<=[^\s*_])(?P=im)(?![\w*]))"
    r"|(?P<strike>~~(?=\S).+?(?<=\S)~~)"
    r"|(?P<mark>==(?=\S).+?(?<=\S)==)"
    r"|(?P<tag>(?<![\w&#/])#[^\s#.,;:!?\"'()\[\]{}]*[A-Za-z_\-/][^\s#.,;:!?\"'()\[\]{}]*)"
)


def line_states(lines: list[str]) -> list[int]:
    """The block state each line is in (and starts in, for fences)."""
    out, state, fence = [], PLAIN, ""
    for i, line in enumerate(lines):
        if i == 0 and line.strip() == "---" and len(lines) > 1:
            out.append(FRONTMATTER)
            state = FRONTMATTER
            continue
        if state == FRONTMATTER:
            out.append(FRONTMATTER)
            if line.strip() in ("---", "..."):
                state = PLAIN
            continue
        m = _FENCE.match(line)
        if state == CODE:
            out.append(CODE)
            if m and m[1] == fence:
                state = PLAIN
        elif m:
            out.append(CODE)
            state, fence = CODE, m[1]
        else:
            out.append(PLAIN)
    return out


def highlight(line: str, state: int, resolved: Callable[[str], bool]) -> list[Span]:
    """Styled spans covering `line`. `resolved(target)` says whether a wikilink target exists."""
    if state == FRONTMATTER:
        return [(0, len(line), "frontmatter")]
    if state == CODE:
        return [(0, len(line), "fence" if _FENCE.match(line) else "codeblock")]
    if _HR.match(line) and line.strip():
        return [(0, len(line), "hr")]

    spans: list[Span] = []
    base, pos = "text", 0
    if m := _HEADING.match(line):
        level = len(m[1])
        base = f"h{level}"
        spans.append((0, m.end(), "hmark"))
        pos = m.end()
    elif m := _QUOTE.match(line):
        spans.append((0, m.end(), "quotemark"))
        base, pos = "quote", m.end()
    if base == "text" and (m := _LIST.match(line, pos)):
        spans.append((m.start(2), m.end(3), "bullet"))
        pos = m.end(3)
        if m[4]:
            done = m[5] in "xX"
            spans.append((m.start(4), m.start(4) + 3, "taskdone" if done else "task"))
            pos = m.end(4)
            if done:
                base = "done"
    spans += _inline(line, pos, base, resolved)
    return spans


def _inline(line: str, pos: int, base: str, resolved: Callable[[str], bool]) -> list[Span]:
    spans: list[Span] = []
    for m in _INLINE.finditer(line, pos):
        if m.start() > pos:
            spans.append((pos, m.start(), base))
        kind = m.lastgroup if m.lastgroup in ("code", "bare", "strike", "mark", "tag") else None
        if m["wiki"]:
            s, e = m.start(), m.end()
            opener = 3 if line[s] == "!" else 2
            target = m["target"].strip()
            style = "link" if not target or resolved(target) else "unresolved"
            spans.append((s, s + opener, "linkmark"))
            if "|" in m["rest"]:
                bar = s + opener + len(m["target"]) + m["rest"].index("|")
                spans += [(s + opener, bar + 1, "linkmark"), (bar + 1, e - 2, style)]
            else:
                spans.append((s + opener, e - 2, style))
            spans.append((e - 2, e, "linkmark"))
        elif m["mdlink"]:
            s, e = m.start(), m.end()
            t0, t1 = m.start("mdtext"), m.end("mdtext")
            spans += [(s, t0, "linkmark"), (t0, t1, "link"), (t1, m.start("url"), "linkmark"),
                      (m.start("url"), m.end("url"), "url"), (m.end("url"), e, "linkmark")]
        elif m["bold"] or m["italic"]:
            style = "bold" if m["bold"] else "italic"
            n = 2 if m["bold"] else 1
            spans += [(m.start(), m.start() + n, "mdmark"), (m.start() + n, m.end() - n, style),
                      (m.end() - n, m.end(), "mdmark")]
        elif kind:
            spans.append((m.start(), m.end(), kind))
        pos = m.end()
    if pos < len(line):
        spans.append((pos, len(line), base))
    return spans


def link_at(line: str, col: int) -> str | None:
    """The link target under column `col` (inclusive of the brackets), if any."""
    for m in _INLINE.finditer(line):
        if m.start() > col:
            break
        if m.start() <= col <= m.end():
            if m["wiki"] and m["target"].strip():
                return m["target"].strip()
            if m["mdlink"] and m["url"].endswith(".md") and "://" not in m["url"]:
                from urllib.parse import unquote

                return unquote(m["url"])[:-3]
    return None
