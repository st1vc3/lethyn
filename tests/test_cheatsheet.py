from lethyn.cheatsheet import fit, render, sections
from lethyn.theme import Theme


def test_sheet_fits_wide_and_narrow_windows():
    for w, h, vim in [(1600, 1000, True), (900, 1400, False), (500, 400, True), (500, 400, False), (380, 620, True)]:
        secs = sections(vim)
        lay = fit(secs, w, h, 1.0)
        assert lay.w <= w and lay.h <= h, (w, h, lay.w, lay.h)
        assert sum(len(c) for c in lay.columns) == len(secs)  # every section is on the sheet


def test_sheet_dims_the_window_and_draws_an_opaque_panel():
    rgba = render(Theme(), 1200, 800, 1.0, False, True)
    assert rgba.shape == (800, 1200, 4)
    assert 100 < rgba[2, 2, 3] < 255  # the corner: a translucent scrim
    assert rgba[400, 600, 3] == 255  # the centre: the panel


def test_vim_keys_only_with_vim_and_then_the_app_is_on_cmd():
    def keys(vim):
        return " ".join(k for _, rows in sections(vim) for k, _ in rows)

    assert not any(t.startswith("Vim") for t, _ in sections(False))
    assert any(t.startswith("Vim") for t, _ in sections(True))
    assert "ctrl+p" in keys(False) and "cmd+" not in keys(False)
    assert "cmd+p" in keys(True) and "ctrl+p" not in keys(True) and "ctrl+g" not in keys(True)


def test_a_small_window_wraps_descriptions_before_shrinking_the_text():
    lay = fit(sections(False), 500, 400, 1.0)
    assert len(lay.columns) > 1 and lay.px > 9  # readable, in columns
    assert any(len(d) > 1 for sec in lay.descs for d in sec)  # by wrapping some descriptions
    big = fit(sections(False), 1600, 1000, 1.0)
    assert all(len(d) == 1 for sec in big.descs for d in sec)  # a large window doesn't wrap
