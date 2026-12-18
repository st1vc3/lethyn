"""Text drawing: characters the main font lacks."""

from lethyn.render import runs, typeface


def test_characters_the_main_font_lacks_come_from_a_font_that_has_them():
    pieces = runs("note 日本 → ☕")
    assert "".join(s for s, _ in pieces) == "note 日本 → ☕"
    for s, tf in pieces:
        assert all(tf.unicharToGlyph(ord(ch)) for ch in s if not ch.isspace()), s  # no boxes
    assert runs("plain ascii") == [("plain ascii", typeface())]
