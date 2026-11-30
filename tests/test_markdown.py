from lethyn.markdown import CODE, FRONTMATTER, PLAIN, highlight, line_states, link_at


def styles(line: str, resolved=lambda t: True) -> list[tuple[str, str]]:
    return [(line[a:b], s) for a, b, s in highlight(line, PLAIN, resolved) if a < b]


def test_spans_cover_the_whole_line_in_order():
    line = "## Title with [[Link]] and **bold** `code` #tag"
    spans = highlight(line, PLAIN, lambda t: True)
    assert "".join(line[a:b] for a, b, _ in spans) == line


def test_link_styles_follow_resolution():
    assert ("Gone", "unresolved") in styles("[[Gone]]", lambda t: False)
    assert ("Here", "link") in styles("[[Here]]")
    assert ("shown", "link") in styles("[[target|shown]]")


def test_block_states():
    lines = ["---", "a: 1", "---", "text", "```py", "x = 1", "```", "after"]
    assert line_states(lines) == [FRONTMATTER] * 3 + [PLAIN, CODE, CODE, CODE, PLAIN]


def test_task_and_list_markers():
    assert styles("- [x] done")[:3] == [("- ", "bullet"), ("[x]", "taskdone"), ("done", "done")]


def test_link_at():
    line = "see [[Alpha#h|a]] and [[Beta]]"
    assert link_at(line, 6) == "Alpha"
    assert link_at(line, 4) == "Alpha"
    assert link_at(line, 19) is None
    assert link_at(line, 25) == "Beta"
