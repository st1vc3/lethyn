"""The cheatsheet: every key, as a floating panel over the whole window. It shows while Esc is
held (or after F1) and is drawn as an image above the text, so the app stays visible, dimmed,
behind it."""

from __future__ import annotations

from dataclasses import dataclass

import numpy as np
import skia

from .render import _typeface
from .theme import Rgb, Theme

Section = tuple[str, tuple[tuple[str, str], ...]]  # title, (keys, what they do)

NAVIGATE: Section = ("Move around", (
    ("ctrl+p", "open or create a note"),
    ("ctrl+g", "graph (esc returns)"),
    ("ctrl+e", "file browser (esc returns)"),
    ("ctrl+enter", "follow the link under the cursor"),
    ("ctrl+alt+← →", "back / forward"),
    ("hold esc", "this sheet · F1 keeps it open"),
))
FILES: Section = ("Notes and folders", (
    ("ctrl+n", "new note"),
    ("F2", "rename this note"),
    ("a", "files: new note in the folder"),
    ("A", "files: new folder"),
    ("r", "files: rename note or folder"),
    ("d", "files: move to .trash"),
))
EDITING: Section = ("Editing", (
    ("[[", "link to a note"),
    ("ctrl+z  ctrl+shift+z", "undo / redo"),
    ("ctrl+x  c  v", "cut / copy / paste"),
    ("ctrl+a", "select all"),
    ("tab  shift+tab", "indent / outdent"),
    ("ctrl+s", "save (notes also autosave)"),
))
GRAPH: Section = ("Graph", (
    ("click  drag  scroll", "open · move · zoom"),
    ("f  l  c  r", "fit · labels · colours · reheat"),
    ("+  -  arrows", "zoom · pan"),
    ("F5  F6", "picture / GIF recording"),
    ("drag a divider", "resize the panes"),
    ("ctrl+q", "quit"),
))
# With vim on, the app's shortcuts are on cmd and ctrl belongs to vim.
NAVIGATE_VIM: Section = ("Move around", (
    ("cmd+p", "open or create a note"),
    ("cmd+g", "graph (esc returns)"),
    ("cmd+e", "file browser (esc returns)"),
    ("gf  enter", "follow the link under the cursor"),
    ("cmd+[  cmd+]", "back / forward"),
    ("hold esc", "this sheet · F1 keeps it open"),
))
FILES_VIM: Section = ("Notes and folders", (
    ("cmd+shift+n", "new note"),
    ("F2  :rename", "rename this note"),
    ("a", "files: new note in the folder"),
    ("A", "files: new folder"),
    ("r", "files: rename note or folder"),
    ("d", "files: move to .trash"),
))
EDITING_VIM: Section = ("Insert mode", (
    ("[[", "link to a note"),
    ("ctrl+z  ctrl+shift+z", "undo / redo"),
    ("ctrl+x  c  v", "cut / copy / paste"),
    ("tab  shift+tab", "indent / outdent"),
    ("cmd+s  :w", "save (notes also autosave)"),
    ("ctrl+q  :q", "quit"),
))
VIM: Section = ("Vim (normal mode)", (
    ("i a o  I A O", "insert · esc back to normal"),
    ("h j k l  w b e", "move"),
    ("0 ^ $  gg G", "line start / end · first / last line"),
    ("d c y + motion", "delete · change · yank (dw ciw y$)"),
    ("dd yy p P x", "line · put · delete a character"),
    ("u  ctrl+r", "undo / redo"),
    ("v  V", "visual · visual line"),
    ("/ ?  n N", "search"),
    ("gf  ctrl+o ctrl+i", "follow link · back / forward"),
    ("ctrl+w h j k l", "switch panes"),
    ("ctrl+e ctrl+y  ctrl+d ctrl+u", "scroll · half a page"),
    (":w :q :e :rename", "save · quit · open · rename"),
))

TITLE = 1.45  # the title's size, in units of the text size
SECTION_GAP = 1.4  # space after a section, likewise


def sections(vim: bool) -> list[Section]:
    return [NAVIGATE_VIM, FILES_VIM, EDITING_VIM, GRAPH, VIM] if vim else [NAVIGATE, FILES, EDITING, GRAPH]


def _line_h(px: float) -> float:
    return px * 1.8


def _section_h(s: Section, px: float) -> float:
    return _line_h(px) * (len(s[1]) + 1) + px * SECTION_GAP


@dataclass
class Layout:
    px: float
    key_w: float
    col_w: float
    gutter: float
    pad: float
    header: float
    columns: list[list[int]]
    w: float
    h: float


def _font(px: float) -> skia.Font:
    f = skia.Font(_typeface(), px)
    f.setEdging(skia.Font.Edging.kAntiAlias)
    f.setSubpixel(True)
    return f


def layout(secs: list[Section], px: float, max_w: float) -> Layout:
    """Columns of sections at text size `px`, and the panel's size."""
    font = _font(px)
    cap = px * 0.55  # padding inside a key cap
    rows = [row for s in secs for row in s[1]]
    key_w = max(font.measureText(k) for k, _ in rows) + 2 * cap
    desc_w = max(font.measureText(d) for _, d in rows)
    col_w = max(key_w + px * 1.1 + desc_w, max(font.measureText(s[0]) for s in secs))
    gutter, pad = px * 2.6, px * 2.0
    n = max(1, min(3, int((max_w - 2 * pad + gutter) // (col_w + gutter)), len(secs)))
    # Fill columns in order, starting the next one when this one would pass an even share.
    heights = [_section_h(s, px) for s in secs]
    target = sum(heights) / n
    columns: list[list[int]] = [[]]
    col_h = 0.0
    for i, h in enumerate(heights):
        left = len(secs) - i
        if columns[-1] and len(columns) < n and (col_h + h > target * 1.1 or left <= n - len(columns)):
            columns.append([])
            col_h = 0.0
        columns[-1].append(i)
        col_h += h
    # the gap after a column's last section is not part of the panel
    tallest = max(sum(heights[i] for i in c) for c in columns) - SECTION_GAP * px
    header = pad + TITLE * px + px * 1.2
    cols = len(columns)
    return Layout(px, key_w, col_w, gutter, pad, header, columns,
                  cols * col_w + (cols - 1) * gutter + 2 * pad, header + tallest + pad * 0.8)


def _rgba(c: Rgb, a: float = 1.0) -> int:
    return skia.Color(c[0], c[1], c[2], round(a * 255))


def render(theme: Theme, w: int, h: int, dpr: float, vim: bool, held: bool) -> np.ndarray:
    """The cheatsheet over a `w` x `h` pixel window, as straight-alpha RGBA."""
    w, h = max(w, 1), max(h, 1)
    buf = np.zeros((h, w, 4), np.uint8)
    surface = skia.Surface(buf, colorType=skia.kRGBA_8888_ColorType, alphaType=skia.kPremul_AlphaType)
    c = surface.getCanvas()
    # The app behind, dimmed: what a terminal can do instead of a frosted blur of its text.
    c.clear(_rgba((8, 8, 10), 0.62))
    secs = sections(vim)
    px = 13 * dpr
    lay = layout(secs, px, w * 0.94)
    while (lay.w > w * 0.96 or lay.h > h * 0.94) and px > 7:
        px *= 0.92  # a small window: smaller text rather than a cut-off sheet
        lay = layout(secs, px, w * 0.94)
    x0, y0 = max(0.0, (w - lay.w) / 2), max(0.0, (h - lay.h) / 2)
    radius = 12 * dpr
    shadow = skia.Paint(AntiAlias=True, Color=_rgba((0, 0, 0), 0.55),
                        MaskFilter=skia.MaskFilter.MakeBlur(skia.kNormal_BlurStyle, 18 * dpr))
    c.drawRRect(skia.RRect.MakeRectXY(skia.Rect.MakeXYWH(x0, y0 + 6 * dpr, lay.w, lay.h), radius, radius), shadow)
    panel = skia.RRect.MakeRectXY(skia.Rect.MakeXYWH(x0, y0, lay.w, lay.h), radius, radius)
    c.drawRRect(panel, skia.Paint(AntiAlias=True, Color=_rgba(theme.panel)))
    c.drawRRect(panel, skia.Paint(AntiAlias=True, Style=skia.Paint.kStroke_Style, StrokeWidth=dpr,
                                  Color=_rgba(theme.divider, 0.9)))

    font, title = _font(lay.px), _font(lay.px * TITLE)
    text = skia.Paint(AntiAlias=True)

    def draw(s: str, x: float, y: float, f: skia.Font, color: int) -> None:
        text.setColor(color)
        c.drawString(s, x, y, f, text)

    baseline = y0 + lay.pad + lay.px * TITLE * 0.8
    draw("Keys", x0 + lay.pad, baseline, title, _rgba(theme.accent))
    hint = "release Esc to close" if held else "press any key to close"
    draw(hint, x0 + lay.w - lay.pad - font.measureText(hint), baseline, font, _rgba(theme.muted))
    cap, cap_h = lay.px * 0.55, lay.px * 1.45
    keycap = skia.Paint(AntiAlias=True, Color=_rgba(theme.panel_highlight, 0.6))
    for col, column in enumerate(lay.columns):
        cx = x0 + lay.pad + col * (lay.col_w + lay.gutter)
        y = y0 + lay.header
        for i in column:
            name, rows = secs[i]
            draw(name, cx, y + lay.px, font, _rgba(theme.accent))
            y += _line_h(lay.px)
            for key, desc in rows:
                top = y + (_line_h(lay.px) - cap_h) / 2
                kw = font.measureText(key) + 2 * cap
                c.drawRRect(skia.RRect.MakeRectXY(skia.Rect.MakeXYWH(cx, top, kw, cap_h), 4 * dpr, 4 * dpr), keycap)
                ty = top + cap_h / 2 + lay.px * 0.36
                draw(key, cx + cap, ty, font, _rgba(theme.foreground))
                draw(desc, cx + lay.key_w + lay.px * 1.1, ty, font, _rgba(theme.foreground, 0.72))
                y += _line_h(lay.px)
            y += lay.px * SECTION_GAP
    out = np.zeros_like(buf)
    surface.readPixels(skia.ImageInfo.Make(w, h, skia.kRGBA_8888_ColorType, skia.kUnpremul_AlphaType), out, w * 4, 0, 0)
    return out
