from lethyn.cheatsheet import layout, render, sections
from lethyn.theme import Theme


def test_sheet_fits_wide_and_narrow_windows():
    for w, h, vim in [(1600, 1000, True), (900, 1400, False), (500, 400, True)]:
        secs = sections(vim)
        px = 13.0
        lay = layout(secs, px, w * 0.94)
        while (lay.w > w * 0.96 or lay.h > h * 0.94) and px > 7:
            px *= 0.92
            lay = layout(secs, px, w * 0.94)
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
