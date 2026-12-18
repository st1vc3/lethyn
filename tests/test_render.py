"""Text drawing: characters the main font lacks."""

import skia

from lethyn.render import runs, typeface


def installed(ch: str) -> bool:
    """Whether any installed font can draw `ch`."""
    tf = skia.FontMgr().matchFamilyStyleCharacter(typeface().getFamilyName(), skia.FontStyle(), ["und"], ord(ch))
    return bool(tf and tf.unicharToGlyph(ord(ch)))


def test_characters_the_main_font_lacks_come_from_a_font_that_has_them():
    text = "note 日本 → ☕"
    pieces = runs(text)
    assert "".join(s for s, _ in pieces) == text
    for s, tf in pieces:
        for ch in s.replace(" ", ""):
            # a box only when no installed font has the character (e.g. a bare Linux machine)
            assert tf.unicharToGlyph(ord(ch)) or not installed(ch), ch
    assert runs("plain ascii") == [("plain ascii", typeface())]
