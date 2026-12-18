"""Live graph view: a d3-style layout of the vault that animates as links come and go.

The view is fed the vault's node/edge sets through `sync()`, diffs them against what it
shows, and animates the difference: new notes pop in next to the note that links to them,
new links grow out of their source, removed ones retract and fade, and an unresolved link
target that becomes a real note morphs in place. Hover, the active note and "peeked" links
(the link under the editor cursor) are highlighted with crossfading weights.
"""

from __future__ import annotations

import math
import random
from dataclasses import dataclass

import numpy as np

from . import plural
from .kitty import Mouse
from .physics import Simulation
from .render import Frame, Renderer
from .theme import theme
from .vault import UNRESOLVED

NODE_POP = 0.6  # s, scale-in of a new node
EDGE_GROW = 0.45  # s, a new link growing from its source
EDGE_GLOW = 1.8  # s, accent glow on a new link
FADE = 0.4  # s, removed nodes and links
RIPPLE = 1.0  # s
ACTIVE_STRENGTH = 0.5  # how strongly the open note's neighbourhood is highlighted (hover = 1)


def _ease_out(t: float) -> float:
    return 1 - (1 - t) ** 3


def _ease_out_back(t: np.ndarray) -> np.ndarray:
    c = 1.9
    return 1 + (c + 1) * (t - 1) ** 3 + c * (t - 1) ** 2


def _approach(cur: np.ndarray, target: np.ndarray, dt: float, rate: float) -> bool:
    """Exponential ease of `cur` toward `target` in place. Returns True while still moving."""
    cur += (target - cur) * (1 - math.exp(-dt * rate))
    done = np.abs(target - cur) < 0.004
    cur[done] = target[done]
    return not done.all()


@dataclass
class Edge:
    src: str  # note the link is written in (animations grow from here)
    born: float


@dataclass
class DeadEdge:
    a: str
    b: str
    src: str
    died: float
    weight: float  # highlight weight when it died, so it fades from what it looked like


@dataclass
class Ripple:
    key: str
    t0: float
    rgb: tuple[float, float, float]
    strength: float = 1.0


class GraphView:
    """Terminal-agnostic view state. Feed it events, call update(dt), then render()."""

    def __init__(self, width: int, height: int, dpr: float, seed: int = 0) -> None:
        self.rng = random.Random(seed)
        self.renderer = Renderer()
        self.sim = Simulation(0, np.zeros((0, 2)))
        self.keys: list[str] = []
        self.names: list[str] = []
        self.groups: list[str] = []
        self.index: dict[str, int] = {}
        self.born = np.zeros(0)
        self.edges: dict[tuple[str, str], Edge] = {}
        self.dead_edges: list[DeadEdge] = []
        self.dying: dict[str, float] = {}
        self.ripples: list[Ripple] = []
        self._edges_dirty = True
        self._e = np.zeros((0, 2), np.intp)
        self._e_born = np.zeros(0)
        self._e_src_first = np.zeros(0, bool)
        self._nbrs: list[set[int]] = []
        # per-node animated state
        self.radius_w = np.zeros(0)  # world radius, eased toward the degree-based target
        self.hl = np.zeros(0)  # neighbourhood highlight
        self.aw = np.zeros(0)  # "this is the focused node" weight
        self.group_rgb = np.zeros((0, 3))
        self._palette: dict[str, int] = {}  # folder -> colour slot, stable for the session
        self.label_vis = np.zeros(0)  # eased: a label hidden behind a more important one fades out
        self.occluded: set[str] = set()  # nodes whose label was hidden in the last frame

        self.now = 0.0
        self.resize(width, height, dpr)
        self.cam = np.zeros(2)
        self.zoom = 1.0  # logical px per world unit
        self.cam_goal: np.ndarray | None = None  # eased camera target (reveal)
        self.auto_fit = True  # follow the layout until the user takes over the camera
        self.hover: int | None = None
        self.active: str | None = None  # note open in the editor
        self.active_since = -1e9
        self.peek: str | None = None  # link under the editor cursor
        self.peek_since = 0.0
        self.drag: tuple | None = None
        self.focused = False  # keyboard focus is on the graph pane
        self.show_labels = True
        self.color_groups = True
        self.fps = 0.0
        self.wake = True  # something changed outside update(); the app should animate again

    # --- model -----------------------------------------------------------------------------
    @property
    def n(self) -> int:
        return len(self.keys)

    def sync(self, nodes: dict[str, str], edges: set[tuple[str, str]], origin: str | None = None) -> bool:
        """Show exactly `nodes` (key -> name) and directed `edges`, animating the difference.
        `origin` is the note being edited; new nodes without other placed neighbours spawn there.
        Returns True if anything changed."""
        first = self.n == 0
        now = self.now if not first else -1e9
        changed = False

        # An unresolved target that became a real note keeps its node (and its position).
        for key, name in nodes.items():
            if key in self.index or key.startswith(UNRESOLVED):
                continue
            for ghost in (UNRESOLVED + name.lower(), UNRESOLVED + key.lower()):
                if ghost in self.index and ghost not in nodes:
                    self._rename(ghost, key)
                    self.ripples.append(Ripple(key, self.now, theme().accent))
                    changed = True
                    break

        want: dict[tuple[str, str], str] = {}
        for s, d in edges:
            want.setdefault((s, d) if s < d else (d, s), s)

        new_keys = [k for k in nodes if k not in self.index]
        if new_keys:
            self._add_nodes(new_keys, nodes, want, origin, now)
            changed = True
        for key, name in nodes.items():
            i = self.index[key]
            self.names[i] = name
            if self.dying.pop(key, None) is not None:
                changed = True
        for key in self.keys:
            if key not in nodes and key not in self.dying:
                self.dying[key] = self.now
                changed = True

        for kk in [kk for kk in self.edges if kk not in want]:
            e = self.edges.pop(kk)
            ia, ib = self.index[kk[0]], self.index[kk[1]]
            self.dead_edges.append(DeadEdge(*kk, e.src, self.now, float(max(self.aw[ia], self.aw[ib]))))
            changed = True
        for kk, src in want.items():
            if kk not in self.edges:
                self.edges[kk] = Edge(src, now)
                if not first:
                    dst = kk[1] if src == kk[0] else kk[0]
                    self.ripples.append(Ripple(dst, now + EDGE_GROW * 0.8, theme().accent, 0.8))
                changed = True

        if changed:
            self.wake = True
            self._edges_dirty = True
            if not first:
                self.sim.reheat(0.3)
        return changed

    def rename_key(self, old: str, new: str) -> None:
        """A note was renamed: its node keeps its place and links (no fade out and in)."""
        if old in self.index and new not in self.index:
            self._rename(old, new)
            if self.active == old:
                self.active = new
            self._edges_dirty = True
            self.wake = True

    def set_blur(self, sigma: float) -> None:
        """Blur the graph (behind the cheatsheet); 0 for sharp."""
        self.renderer.blur = sigma
        self.wake = True

    def _rename(self, old: str, new: str) -> None:
        i = self.index.pop(old)
        self.keys[i], self.index[new] = new, i
        self.groups[i] = new.split("/", 1)[0] if "/" in new else ""
        self.group_rgb[i] = self._group_color(i)
        self.dying.pop(old, None)
        for kk in [kk for kk in self.edges if old in kk]:
            e = self.edges.pop(kk)
            a, b = (new if k == old else k for k in kk)
            self.edges[(a, b) if a < b else (b, a)] = Edge(new if e.src == old else e.src, e.born)

    def _add_nodes(self, keys: list[str], nodes: dict[str, str], want: dict, origin: str | None,
                   now: float) -> None:
        start = self.n
        for g in sorted({k.split("/", 1)[0] for k in keys if "/" in k and not k.startswith(UNRESOLVED)}):
            self._palette.setdefault(g, len(self._palette))
        if self.n == 0:
            # d3's phyllotaxis initial placement: deterministic, no overlaps
            self.sim = Simulation(len(keys), np.zeros((0, 2)))
            pos = self.sim.pos
        else:
            placed_nbr: dict[str, str] = {}
            for a, b in want:
                if a in self.index and b not in self.index:
                    placed_nbr.setdefault(b, a)
                elif b in self.index and a not in self.index:
                    placed_nbr.setdefault(a, b)
            pos = np.zeros((len(keys), 2))
            for j, key in enumerate(keys):
                anchor = placed_nbr.get(key) or (origin if origin in self.index else None)
                angle = self.rng.uniform(0, 2 * math.pi)
                if anchor is not None:
                    base, dist = self.sim.pos[self.index[anchor]], 14.0
                else:
                    base, dist = self.sim.pos.mean(0), 60.0 + self.rng.uniform(0, 80)
                pos[j] = base + dist * np.array([math.cos(angle), math.sin(angle)])
            self.sim.add_nodes(pos)
        for key in keys:
            self.index[key] = len(self.keys)
            self.keys.append(key)
            self.names.append(nodes[key])
            self.groups.append(key.split("/", 1)[0] if "/" in key and not key.startswith(UNRESOLVED) else "")
        k = len(keys)
        self.born = np.concatenate([self.born, np.full(k, now)])
        self.radius_w = np.concatenate([self.radius_w, np.full(k, 2.0)])
        self.hl = np.concatenate([self.hl, np.zeros(k)])
        self.aw = np.concatenate([self.aw, np.zeros(k)])
        self.label_vis = np.concatenate([self.label_vis, np.ones(k)])
        self.group_rgb = np.vstack([self.group_rgb, [self._group_color(i) for i in range(start, self.n)]])
        if now > -1e8:
            for key in keys:
                self.ripples.append(Ripple(key, now, theme().accent, 0.7))

    def _group_color(self, i: int) -> tuple[float, float, float]:
        t, g = theme(), self.groups[i]
        if self.keys[i].startswith(UNRESOLVED):
            return tuple(float(c) for c in 0.55 * np.array(t.graph_node) + 0.45 * np.array(t.background))  # type: ignore[return-value]
        if not g:
            return tuple(float(c) for c in t.graph_node)  # type: ignore[return-value]
        slot = self._palette.setdefault(g, len(self._palette))
        return t.folder_colors[slot % len(t.folder_colors)]

    def _rebuild_edges(self) -> None:
        pairs = [(self.index[a], self.index[b], e.born, e.src == a) for (a, b), e in self.edges.items()]
        self._e = np.array([p[:2] for p in pairs], np.intp).reshape(-1, 2)
        self._e_born = np.array([p[2] for p in pairs], float)
        self._e_src_first = np.array([p[3] for p in pairs], bool)
        self._nbrs = [set() for _ in range(self.n)]
        for a, b in self._e.tolist():
            self._nbrs[a].add(b)
            self._nbrs[b].add(a)
        self.sim.set_edges(self._e)
        self._edges_dirty = False

    def _compact(self) -> None:
        gone = {k for k, t in self.dying.items() if self.now - t > FADE}
        if not gone:
            return
        keep = np.array([i for i, k in enumerate(self.keys) if k not in gone], np.intp)
        hover_key = self.keys[self.hover] if self.hover is not None else None
        if self.drag and self.drag[0] == "node" and self.keys[self.drag[1]] in gone:
            self.drag = None
        drag_key = self.keys[self.drag[1]] if self.drag and self.drag[0] == "node" else None
        self.sim.keep_nodes(keep)
        self.keys = [self.keys[i] for i in keep]
        self.names = [self.names[i] for i in keep]
        self.groups = [self.groups[i] for i in keep]
        self.index = {k: i for i, k in enumerate(self.keys)}
        for name in ("born", "radius_w", "hl", "aw", "group_rgb", "label_vis"):
            setattr(self, name, getattr(self, name)[keep])
        for k in gone:
            del self.dying[k]
        self.hover = self.index.get(hover_key) if hover_key else None
        if self.drag and self.drag[0] == "node":
            self.drag = ("node", self.index[drag_key], *self.drag[2:])
        self._edges_dirty = True

    # --- editor coupling -------------------------------------------------------------------
    def set_active(self, key: str | None, reveal: bool = True) -> None:
        if key == self.active:
            return
        self.active, self.active_since = key, self.now
        self.wake = True
        if key in self.index:
            self.ripples.append(Ripple(key, self.now, theme().accent))
            if reveal:
                self.reveal(key)

    def set_peek(self, key: str | None) -> None:
        if key != self.peek:
            self.peek, self.peek_since = key, self.now
            self.wake = True

    def reveal(self, key: str) -> None:
        """Pan so the node is comfortably on screen (when the user controls the camera)."""
        if self.auto_fit or key not in self.index:
            return
        x, y = self.to_screen(self.sim.pos[self.index[key]][None])[0]
        mx, my = self.w * 0.15, self.h * 0.15
        if not (mx < x < self.w - mx and my < y < self.h - my):
            self.cam_goal = self.sim.pos[self.index[key]].copy()

    # --- geometry --------------------------------------------------------------------------
    def resize(self, width: int, height: int, dpr: float) -> None:
        self.w, self.h, self.dpr = width, height, dpr
        self.wake = True
        self.center = np.array([width / 2, height / 2])

    @property
    def scale(self) -> float:
        return self.zoom * self.dpr

    def to_screen(self, p: np.ndarray) -> np.ndarray:
        return (p - self.cam) * self.scale + self.center

    def to_world(self, x: float, y: float) -> np.ndarray:
        return (np.array([x, y]) - self.center) / self.scale + self.cam

    def radii(self) -> np.ndarray:
        pop = np.clip((self.now - self.born) / NODE_POP, 0, 1)
        grow = np.where(pop < 1, _ease_out_back(pop), 1.0)
        fade = np.ones(self.n)
        for k, t in self.dying.items():
            fade[self.index[k]] = 1 - _ease_out(min(1.0, (self.now - t) / FADE))
        return np.maximum(self.radius_w * self.scale, 1.6 * self.dpr) * grow * fade

    def node_at(self, x: float, y: float) -> int | None:
        if self.n == 0:
            return None
        xy = self.to_screen(self.sim.pos)
        d = np.hypot(xy[:, 0] - x, xy[:, 1] - y)
        alive = np.array([k not in self.dying for k in self.keys])
        hits = np.flatnonzero((d <= self.radii() + 4 * self.dpr) & alive)
        return int(hits[np.argmin(d[hits])]) if len(hits) else None

    def fit_target(self) -> tuple[np.ndarray, float]:
        if self.n == 0:
            return np.zeros(2), 1.0
        lo, hi = self.sim.pos.min(0), self.sim.pos.max(0)
        span = np.maximum(hi - lo, 1.0)
        w, h, dpr = self.w, self.h, self.dpr
        # Keep clear of the title (top) and the HUD plus the lowest node's label (bottom), and
        # leave room at the sides for labels; on a large graph the proportional margin rules
        # (capped, so a small view still has room for the graph).
        top, bottom, side = min(34 * dpr, h * 0.12), min(56 * dpr, h * 0.2), min(28 * dpr, w * 0.1)
        fit = min(max(w - 2 * side, 1) / span[0], max(h - top - bottom, 1) / span[1])
        scale = min(fit, min(w / span[0], h / span[1]) * 0.86, 3.0 * dpr)
        centre = (lo + hi) / 2 + np.array([0.0, (bottom - top) / 2 / scale])  # in the band between them
        return centre, scale / dpr

    def zoom_at(self, x: float, y: float, factor: float) -> None:
        before = self.to_world(x, y)
        self.zoom = float(np.clip(self.zoom * factor, 0.05, 10.0))
        self.cam += before - self.to_world(x, y)

    def _take_camera(self) -> None:
        self.auto_fit = False
        self.cam_goal = None

    # --- input -----------------------------------------------------------------------------
    def on_mouse(self, m: Mouse) -> tuple[bool, str | None]:
        """Returns (needs redraw, key of a note that was clicked)."""
        x, y = m.x, m.y
        if m.wheel:
            self._take_camera()
            self.zoom_at(x, y, 1.15 if m.wheel > 0 else 1 / 1.15)
            return True, None
        if m.motion:
            if self.drag and self.drag[0] == "node":
                i, (x0, y0) = self.drag[1], self.drag[2]
                if self.drag[3] or math.hypot(x - x0, y - y0) > 4 * self.dpr:
                    self.drag = ("node", i, (x0, y0), True)
                    self.sim.alpha_target = 0.3
                    self.sim.fix(i, *self.to_world(x, y))
                return True, None
            if self.drag and self.drag[0] == "pan":
                (x0, y0), cam0 = self.drag[1], self.drag[2]
                self.cam = cam0 - np.array([x - x0, y - y0]) / self.scale
                return True, None
            hover = self.node_at(x, y)
            changed = hover != self.hover
            self.hover = hover
            return changed, None
        if m.press and m.button == 0:
            i = self.node_at(x, y)
            if i is not None:
                self.drag = ("node", i, (x, y), False)
                self.hover = i
            else:
                self._take_camera()
                self.drag = ("pan", (x, y), self.cam.copy())
            return True, None
        if not m.press and self.drag:
            clicked = None
            if self.drag[0] == "node":
                i, moved = self.drag[1], self.drag[3]
                if moved:
                    self._take_camera()
                    self.sim.unfix(i)
                    self.sim.alpha_target = 0.0
                else:
                    clicked = self.keys[i]
                self.hover = self.node_at(x, y)
            self.drag = None
            return True, clicked
        return False, None

    def on_key(self, key: str) -> bool:
        if key == "f":
            self.auto_fit, self.cam_goal = True, None
        elif key == "l":
            self.show_labels = not self.show_labels
        elif key == "c":
            self.color_groups = not self.color_groups
        elif key == "r":
            self.sim.reheat(0.8)
        elif key in ("+", "="):
            self._take_camera()
            self.zoom_at(*self.center, 1.25)
        elif key == "-":
            self._take_camera()
            self.zoom_at(*self.center, 1 / 1.25)
        elif key in ("up", "down", "left", "right"):
            self._take_camera()
            step = 60 / self.zoom
            dx, dy = {"up": (0, -1), "down": (0, 1), "left": (-1, 0), "right": (1, 0)}[key]
            self.cam += np.array([dx, dy]) * step
        else:
            return False
        return True

    # --- animation -------------------------------------------------------------------------
    def update(self, dt: float) -> bool:
        """Advance physics and animations by dt seconds. Returns True while anything moves."""
        self.now += dt
        self.wake = False
        moving = False
        self._compact()
        if self._edges_dirty:
            self._rebuild_edges()
        if self.n and self.sim.active:
            self.sim.step()
            moving = True

        k = 1 - math.exp(-dt * 5)
        if self.auto_fit:
            c, z = self.fit_target()
            self.cam += (c - self.cam) * k
            self.zoom *= (z / self.zoom) ** k
            if np.abs(c - self.cam).max() * self.scale > 0.5 or abs(math.log(z / self.zoom)) > 0.003:
                moving = True
        elif self.cam_goal is not None:
            self.cam += (self.cam_goal - self.cam) * k
            if np.abs(self.cam_goal - self.cam).max() * self.scale < 0.5:
                self.cam_goal = None
            moving = True

        deg = np.bincount(self._e.ravel(), minlength=self.n)[: self.n]
        moving |= _approach(self.radius_w, 2.0 + 1.6 * np.sqrt(deg), dt, 8)

        focus, strength = self.focus()
        hl_t, aw_t = np.zeros(self.n), np.zeros(self.n)
        if focus is not None:
            aw_t[focus] = 1.0
            hl_t[focus] = strength
            hl_t[list(self._nbrs[focus])] = strength
        moving |= _approach(self.hl, hl_t, dt, 12)
        moving |= _approach(self.aw, aw_t, dt, 12)
        vis_t = np.array([0.0 if k in self.occluded else 1.0 for k in self.keys])
        moving |= _approach(self.label_vis, vis_t, dt, 10)

        self.ripples = [r for r in self.ripples if self.now - r.t0 < RIPPLE and r.key in self.index]
        self.dead_edges = [e for e in self.dead_edges if self.now - e.died < FADE]
        if (self.ripples or self.dead_edges or self.dying or self.peek in self.index
                or (len(self.born) and self.now - self.born.max() < NODE_POP)
                or (len(self._e_born) and self.now - self._e_born.max() < EDGE_GLOW)
                or self.now - self.active_since < RIPPLE):
            moving = True
        return moving

    def focus(self) -> tuple[int | None, float]:
        if self.hover is not None:
            return self.hover, 1.0
        if self.active in self.index:
            return self.index[self.active], ACTIVE_STRENGTH
        return None, 0.0

    # --- drawing ---------------------------------------------------------------------------
    def render(self) -> np.ndarray:
        if self._edges_dirty:  # sync() since the last update(), e.g. an export right after typing a link
            self._rebuild_edges()
        now, dpr, n = self.now, self.dpr, self.n
        th = theme()
        accent, edge, white = (np.array(c, float) for c in (th.accent, th.graph_edge, th.graph_highlight))
        f = Frame(title="Graph view", title_rgb=th.accent if self.focused else th.graph_hud)
        notes = sum(1 for k in self.keys if not k.startswith(UNRESOLVED))
        f.hud_left = f"{plural(notes, 'note')} · {plural(len(self.edges), 'link')}"
        focus, _ = self.focus()
        if focus is not None:
            f.hud_right = f"{self.names[focus]}  ·  {plural(len(self._nbrs[focus]), 'link')}"
        if n == 0:
            return self.renderer.render(self.w, self.h, dpr, f)

        xy = self.to_screen(self.sim.pos)
        r = self.radii()
        D = float(self.hl.max()) if n else 0.0
        dim = np.clip(1 - 0.82 * (D - self.hl), 0.0, 1.0)
        fade = np.ones(n)
        for k, t in self.dying.items():
            fade[self.index[k]] = 1 - min(1.0, (now - t) / FADE)

        # --- edges ---------------------------------------------------------------------
        base_w = dpr * float(np.clip(self.zoom, 0.6, 1.2))
        if len(self._e):
            a, b = self._e[:, 0], self._e[:, 1]
            ew = np.maximum(self.aw[a], self.aw[b])
            grow = np.clip((now - self._e_born) / EDGE_GROW, 0, 1)
            glow = np.clip(1 - (now - self._e_born - EDGE_GROW) / (EDGE_GLOW - EDGE_GROW), 0, 1)
            alpha = (1 - 0.82 * D * (1 - ew)) * np.minimum(fade[a], fade[b])
            mix = np.clip(ew * min(1.0, 0.45 + D), 0, 1)
            rgb = edge + (accent - edge) * mix[:, None]
            static = (grow >= 1) & (glow <= 0)
            seg = np.hstack([xy[a], xy[b]])
            q = np.round(np.column_stack([rgb, alpha * 255]) / 4) * 4  # quantise -> few paint batches
            width = np.round(base_w * (1 + 0.5 * mix) * 4) / 4
            f.edges = (seg[static], q[static], width[static])
            for j in np.flatnonzero(~static):
                p0, p1 = (xy[a[j]], xy[b[j]]) if self._e_src_first[j] else (xy[b[j]], xy[a[j]])
                g = _ease_out(float(grow[j]))
                tip = p0 + (p1 - p0) * g
                col = edge + (accent - edge) * max(float(mix[j]), float(glow[j]))
                f.strokes.append((*p0, *tip, (*col, 255 * max(float(alpha[j]), float(glow[j]))),
                                  base_w * (1 + 0.8 * float(glow[j])), float(glow[j])))
                if g < 1:
                    f.dots.append((*tip, 2.6 * dpr, (*th.accent, 255.0), 1.0))
        for e in self.dead_edges:
            if e.a not in self.index or e.b not in self.index:
                continue
            p_src = xy[self.index[e.src]]
            p_dst = xy[self.index[e.b if e.src == e.a else e.a]]
            u = min(1.0, (now - e.died) / FADE)
            tip = p_dst + (p_src - p_dst) * _ease_out(u)
            col = edge + (accent - edge) * max(e.weight, 0.5 * (1 - u))
            f.strokes.append((*p_src, *tip, (*col, 255 * (1 - u)), base_w, 0.0))

        # --- nodes ---------------------------------------------------------------------
        base = self.group_rgb if self.color_groups else np.where(
            np.array([k.startswith(UNRESOLVED) for k in self.keys])[:, None],
            self.group_rgb, np.array(th.graph_node, float))
        lift = np.clip(self.hl - self.aw * D, 0, 1)[:, None] / max(D, 1e-6)
        rgb = base + (white - base) * 0.45 * lift * D
        rgb = rgb + (accent - rgb) * self.aw[:, None]
        active = self.index.get(self.active) if self.active else None
        if active is not None:
            rgb[active] = accent
        f.nodes_xy, f.nodes_r = xy, r
        f.nodes_rgba = np.column_stack([rgb, 255 * dim * fade])
        f.order = np.argsort(self.hl + self.aw * 0.5, kind="stable")

        # --- rings, ripples, peek ------------------------------------------------------
        if active is not None:
            f.rings.append((*xy[active], r[active] + 3.2 * dpr, 1.4 * dpr, (*th.accent, 230.0), 0.0))
        for rp in self.ripples:
            u = (now - rp.t0) / RIPPLE
            i = self.index.get(rp.key)
            if u < 0 or i is None:  # not started, or its node is gone (removed since the last update)
                continue
            rr = r[i] + (4 + 30 * _ease_out(u)) * dpr
            f.rings.append((*xy[i], rr, (2.2 - 1.4 * u) * dpr, (*rp.rgb, 255 * rp.strength * (1 - u) ** 1.6), 0.0))
        peek = self.index.get(self.peek) if self.peek else None
        if peek is not None:
            pulse = 0.5 + 0.5 * math.cos((now - self.peek_since) * 5.0)
            appear = _ease_out(min(1.0, (now - self.peek_since) / 0.25))
            f.rings.append((*xy[peek], r[peek] + (5 + 2 * pulse) * dpr, 1.6 * dpr,
                            (*th.graph_highlight, 255 * appear * (0.55 + 0.45 * pulse)), 3.0 * dpr))
            if active is not None and active != peek:
                f.strokes.append((*xy[active], *xy[peek], (*th.accent, 200 * appear), base_w * 1.8, appear))

        # --- labels --------------------------------------------------------------------
        label_nodes: list[tuple[int, float]] = []  # node and priority of each label (inf: never hidden)
        if self.show_labels:
            zoom_a = 0.8 * float(np.clip((self.zoom - 1.3) / 0.7, 0, 1))  # labels fade in when zoomed
            font_px = 11 * dpr * float(np.clip(self.zoom**0.5, 0.85, 1.5))
            new_glow = np.clip(1 - (now - self.born - NODE_POP) / EDGE_GLOW, 0, 1)
            emph = np.clip(self.hl / max(D, 1e-6), 0, 1) * (D > 0.01)
            la = zoom_a + (1 - zoom_a) * np.maximum(emph, new_glow)
            la = la * np.where(emph > 0, 1.0, dim) * fade
            if peek is not None:
                la[peek] = 1.0
            for i in f.order.tolist():
                if la[i] < 0.02:
                    continue
                x, y = xy[i]
                if x < -400 or x > self.w + 400 or y < -50 or y > self.h + 50:
                    continue
                big = i in (focus, peek)
                size = font_px * (1.2 if big else 1.0)
                col = th.graph_label_focus if big else th.graph_label
                if self.keys[i].startswith(UNRESOLVED) and not big:
                    col = tuple(c * 0.75 for c in th.graph_label)
                f.labels.append((self.names[i], x, y + r[i] + size * 1.1, size, (*col, 255 * float(la[i]))))
                # The open note, hover and peek always show; then the most visible, then the most lit.
                label_nodes.append((i, math.inf if big else float(la[i]) + 0.25 * float(self.hl[i] + self.aw[i])))
        self._place_labels(f, label_nodes)
        return self.renderer.render(self.w, self.h, dpr, f)

    def _place_labels(self, f: Frame, nodes: list[tuple[int, float]]) -> None:
        """Keep labels inside the view, and fade out each label that collides with a more
        important one."""
        pad, gap = 4 * self.dpr, 2 * self.dpr
        # The title and HUD come first: a label doesn't cover them.
        placed: list[tuple[float, float, float, float]] = [
            (x - gap, y - px * 0.8, x + self.renderer.text_width(s, px) + gap, y + px * 0.25)
            for s, x, y, px, _ in self.renderer.hud_layout(f, self.w, self.h, self.dpr)
        ]
        self.occluded = set()
        labels = list(f.labels)
        for k in sorted(range(len(labels)), key=lambda k: -nodes[k][1]):
            node, priority = nodes[k]
            text, cx, y, px, col = labels[k]
            half = self.renderer.text_width(text, px) / 2
            if 0 <= cx <= self.w and 2 * (half + pad) <= self.w:
                cx = min(max(cx, half + pad), self.w - half - pad)  # a node near the edge keeps its label
            rect = (cx - half - gap, y - px * 0.8, cx + half + gap, y + px * 0.25)
            hit = any(p[0] < rect[2] and rect[0] < p[2] and p[1] < rect[3] and rect[1] < p[3] for p in placed)
            if hit and priority != math.inf:
                self.occluded.add(self.keys[node])
            else:
                placed.append(rect)
            vis = 1.0 if priority == math.inf else float(self.label_vis[node])
            labels[k] = (text, cx, y, px, (*col[:3], col[3] * vis))
        f.labels = [lab for lab in labels if lab[4][3] >= 0.02 * 255]
