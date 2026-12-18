"""Skia renderer: draws a Frame of graph primitives into an RGBA numpy buffer, ready for Kitty."""

from __future__ import annotations

from dataclasses import dataclass, field
from functools import cache

import numpy as np
import skia

from .theme import theme

Rgba = tuple[float, float, float, float]


@dataclass
class Frame:
    """Everything to draw, in screen pixels. Colours are 0..255 floats."""

    nodes_xy: np.ndarray = field(default_factory=lambda: np.zeros((0, 2)))
    nodes_r: np.ndarray = field(default_factory=lambda: np.zeros(0))
    nodes_rgba: np.ndarray = field(default_factory=lambda: np.zeros((0, 4)))
    order: np.ndarray = field(default_factory=lambda: np.zeros(0, np.intp))  # node draw order
    # static edges: (E, 4) segments, (E, 4) rgba, (E,) widths; batched by paint
    edges: tuple[np.ndarray, np.ndarray, np.ndarray] | None = None
    # animated edges: x0, y0, x1, y1, rgba, width, glow 0..1
    strokes: list[tuple[float, float, float, float, Rgba, float, float]] = field(default_factory=list)
    dots: list[tuple[float, float, float, Rgba, float]] = field(default_factory=list)  # x, y, r, rgba, glow
    rings: list[tuple[float, float, float, float, Rgba, float]] = field(default_factory=list)  # x,y,r,w,rgba,dash
    labels: list[tuple[str, float, float, float, Rgba]] = field(default_factory=list)  # text, cx, y, px, rgba
    title: str = ""
    title_rgb: tuple[int, int, int] = (110, 110, 110)
    hud_left: str = ""
    hud_right: str = ""


def _color(rgba: Rgba | tuple[int, int, int], alpha: float | None = None) -> int:
    if alpha is None:
        alpha = rgba[3] / 255 if len(rgba) == 4 else 1.0
    r, g, b = (max(0, min(255, round(c))) for c in rgba[:3])
    return skia.Color(r, g, b, max(0, min(255, round(alpha * 255))))


# --- text ------------------------------------------------------------------------------------
# Labels, the HUD and the cheatsheet draw text through these, so a character the main font
# lacks (日本語, arrows, emoji) comes from a font that has it instead of drawing as a box.


@cache
def typeface() -> skia.Typeface:
    mgr = skia.FontMgr()
    for family in ("Inter", "Helvetica Neue", "Arial", "DejaVu Sans", "Noto Sans"):
        tf = mgr.matchFamilyStyle(family, skia.FontStyle())
        if tf is not None:
            return tf
    return mgr.legacyMakeTypeface("", skia.FontStyle())


@cache
def _fallback(cp: int) -> skia.Typeface:
    """A font with the character `cp` (the main font when there is none). The language list must
    not be empty: skia-python crashes on that; "und" means undetermined."""
    tf = skia.FontMgr().matchFamilyStyleCharacter(typeface().getFamilyName(), skia.FontStyle(), ["und"], cp)
    return tf or typeface()


_RUNS: dict[str, list[tuple[str, skia.Typeface]]] = {}
_WIDTHS: dict[tuple[str, float], float] = {}


def runs(text: str) -> list[tuple[str, skia.Typeface]]:
    """`text` split into pieces that one font can draw each."""
    if (out := _RUNS.get(text)) is not None:
        return out
    main = typeface()
    if text.isascii():
        out = [(text, main)]
    else:
        out = []
        for ch in text:
            tf = main if main.unicharToGlyph(ord(ch)) else _fallback(ord(ch))
            if out and out[-1][1] is tf:
                out[-1] = (out[-1][0] + ch, tf)
            else:
                out.append((ch, tf))
    if len(_RUNS) > 20000:
        _RUNS.clear()
    _RUNS[text] = out
    return out


_FONTS: dict[tuple[int, float], skia.Font] = {}


def font(tf: skia.Typeface, px: float) -> skia.Font:
    """A font at size `px` (callers round it, so the cache stays small). Typefaces aren't
    hashable in skia-python, so the cache is keyed by their unique id."""
    key = (tf.uniqueID(), px)
    if (f := _FONTS.get(key)) is None:
        f = _FONTS[key] = skia.Font(tf, px)
        f.setEdging(skia.Font.Edging.kAntiAlias)
        f.setSubpixel(True)
    return f


def _px(px: float) -> float:
    return round(px * 2) / 2


def measure(text: str, px: float) -> float:
    px = _px(px)
    key = (text, px)
    if (w := _WIDTHS.get(key)) is None:
        if len(_WIDTHS) > 20000:
            _WIDTHS.clear()
        w = _WIDTHS[key] = sum(font(tf, px).measureText(s) for s, tf in runs(text))
    return w


def draw_text(c: skia.Canvas, text: str, x: float, y: float, px: float, paint: skia.Paint) -> None:
    px = _px(px)
    for s, tf in runs(text):
        f = font(tf, px)
        c.drawString(s, x, y, f, paint)
        x += f.measureText(s)


class Renderer:
    def __init__(self) -> None:
        self._buf: np.ndarray | None = None
        self._out: np.ndarray | None = None  # unpremultiplied copy, for transparent frames
        self._surface: skia.Surface | None = None
        self._blurs: dict[float, skia.MaskFilter] = {}
        self.blur = 0.0  # blur the whole frame by this sigma (0: sharp), e.g. behind the cheatsheet

    def text_width(self, text: str, px: float) -> float:
        return measure(text, px)

    def _blur(self, sigma: float) -> skia.MaskFilter:
        sigma = round(sigma * 2) / 2
        if sigma not in self._blurs:
            self._blurs[sigma] = skia.MaskFilter.MakeBlur(skia.kNormal_BlurStyle, sigma)
        return self._blurs[sigma]

    def render(self, width: int, height: int, dpr: float, f: Frame) -> np.ndarray:
        """RGBA with straight (not premultiplied) alpha, as Kitty expects. Opaque unless the
        theme is transparent."""
        if self._buf is None or self._buf.shape[:2] != (height, width):
            self._buf = np.zeros((height, width, 4), np.uint8)
            self._out = np.zeros_like(self._buf)
            self._surface = skia.Surface(
                self._buf, colorType=skia.kRGBA_8888_ColorType, alphaType=skia.kPremul_AlphaType
            )
        t = theme()
        c = self._surface.getCanvas()
        c.clear(skia.ColorTRANSPARENT if t.transparent else _color(t.background))
        self._draw(c, width, height, dpr, f, t.graph_hud)
        if self.blur > 0:
            sharp = self._surface.makeImageSnapshot()
            c.clear(skia.ColorTRANSPARENT if t.transparent else _color(t.background))
            blur = skia.ImageFilters.Blur(self.blur * dpr, self.blur * dpr)
            c.drawImage(sharp, 0, 0, skia.SamplingOptions(), skia.Paint(ImageFilter=blur))
        if not t.transparent:
            return self._buf  # premultiplied == straight when everything is opaque
        info = skia.ImageInfo.Make(width, height, skia.kRGBA_8888_ColorType, skia.kUnpremul_AlphaType)
        self._surface.readPixels(info, self._out, width * 4, 0, 0)
        return self._out

    def _draw(self, c: skia.Canvas, width: int, height: int, dpr: float, f: Frame,
              hud_rgb: tuple[int, int, int]) -> None:

        # --- edges -------------------------------------------------------------------------
        line = skia.Paint(AntiAlias=True, Style=skia.Paint.kStroke_Style, StrokeCap=skia.Paint.kRound_Cap)
        if f.edges is not None and len(f.edges[0]):
            seg, rgba, widths = f.edges
            batches: dict[tuple, skia.Path] = {}
            for s, col, w in zip(seg.tolist(), rgba.tolist(), widths.tolist(), strict=False):
                p = batches.get((*col, w))
                if p is None:
                    p = batches[(*col, w)] = skia.Path()
                p.moveTo(s[0], s[1])
                p.lineTo(s[2], s[3])
            line.setStrokeCap(skia.Paint.kButt_Cap)
            for (*col, w), p in sorted(batches.items(), key=lambda kv: kv[0][3]):
                line.setColor(_color(col))
                line.setStrokeWidth(w)
                c.drawPath(p, line)
            line.setStrokeCap(skia.Paint.kRound_Cap)
        for x0, y0, x1, y1, col, w, glow in f.strokes:
            if glow > 0.02:
                halo = skia.Paint(AntiAlias=True, Style=skia.Paint.kStroke_Style, StrokeWidth=w * 3.5,
                                  StrokeCap=skia.Paint.kRound_Cap, MaskFilter=self._blur(3 * dpr),
                                  Color=_color(col, col[3] / 255 * 0.55 * glow))
                c.drawLine(x0, y0, x1, y1, halo)
            line.setColor(_color(col))
            line.setStrokeWidth(w)
            c.drawLine(x0, y0, x1, y1, line)

        # --- nodes -------------------------------------------------------------------------
        fill = skia.Paint(AntiAlias=True)
        xy, radius, rgba = f.nodes_xy.tolist(), f.nodes_r.tolist(), f.nodes_rgba.tolist()
        for i in f.order.tolist():
            if radius[i] <= 0.05 or rgba[i][3] < 1:
                continue
            fill.setColor(_color(rgba[i]))
            c.drawCircle(xy[i][0], xy[i][1], radius[i], fill)
        for x, y, r, col, glow in f.dots:
            if glow > 0:
                halo = skia.Paint(AntiAlias=True, MaskFilter=self._blur(4 * dpr),
                                  Color=_color(col, col[3] / 255 * 0.7 * glow))
                c.drawCircle(x, y, r * 2.2, halo)
            fill.setColor(_color(col))
            c.drawCircle(x, y, r, fill)

        for x, y, r, w, col, dash in f.rings:
            if col[3] < 1:
                continue
            ring = skia.Paint(AntiAlias=True, Style=skia.Paint.kStroke_Style, StrokeWidth=w, Color=_color(col))
            if dash:
                ring.setPathEffect(skia.DashPathEffect.Make([dash, dash * 0.8], 0))
            c.drawCircle(x, y, r, ring)

        # --- labels ------------------------------------------------------------------------
        text = skia.Paint(AntiAlias=True)
        for s, cx, y, px, col in f.labels:
            text.setColor(_color(col))
            draw_text(c, s, cx - measure(s, px) / 2, y, px, text)

        # --- HUD ---------------------------------------------------------------------------
        for s, x, y, px, is_title in self.hud_layout(f, width, height, dpr):
            text.setColor(_color(f.title_rgb if is_title else hud_rgb))
            draw_text(c, s, x, y, px, text)

    def hud_layout(self, f: Frame, width: float, height: float,
                   dpr: float) -> list[tuple[str, float, float, float, bool]]:
        """Where the title and HUD texts go: (text, left, baseline, size, is the title)."""
        hud, title, pad = 11 * dpr, 12 * dpr, 10 * dpr
        out = []
        if f.hud_left:
            out.append((f.hud_left, pad, height - pad, hud, False))
        if f.hud_right:
            out.append((f.hud_right, width - pad - self.text_width(f.hud_right, hud), height - pad, hud, False))
        if f.title:
            out.append((f.title, (width - self.text_width(f.title, title)) / 2, pad + title, title, True))
        return out
