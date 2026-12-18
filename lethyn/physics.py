"""Force-directed layout, modelled on d3-force (which is what Obsidian's graph view uses).

Forces: link springs, many-body repulsion (brute force O(N^2), fine up to ~1-2k nodes),
and a weak pull towards the origin that keeps orphans orbiting the main cluster.
"""

from __future__ import annotations

import numpy as np

REPULSION_BLOCK = 1 << 21  # entries of the distance matrix computed at once (16 MB of doubles)


class Simulation:
    def __init__(
        self,
        n: int,
        edges: np.ndarray,
        *,
        link_distance: float = 40.0,
        charge: float = -110.0,
        gravity: float = 0.05,
        distance_max: float = 450.0,
        velocity_decay: float = 0.4,
    ) -> None:
        self.n = n
        self.link_distance = link_distance
        self.charge = charge
        self.gravity = gravity
        self.distance_max2 = distance_max**2
        self.velocity_decay = velocity_decay

        self.alpha = 1.0
        self.alpha_min = 0.001
        self.alpha_decay = 1 - self.alpha_min ** (1 / 300)
        self.alpha_target = 0.0

        # d3's phyllotaxis initial placement: deterministic, no overlaps.
        i = np.arange(n, dtype=float)
        radius = 10 * np.sqrt(0.5 + i)
        angle = i * np.pi * (3 - np.sqrt(5))
        self.pos = np.column_stack([radius * np.cos(angle), radius * np.sin(angle)])
        self.vel = np.zeros((n, 2))

        self.fixed: dict[int, tuple[float, float]] = {}
        self.set_edges(edges)

    @property
    def active(self) -> bool:
        return self.alpha >= self.alpha_min or self.alpha_target >= self.alpha_min

    def reheat(self, alpha: float = 0.5) -> None:
        self.alpha = max(self.alpha, alpha)

    def fix(self, i: int, x: float, y: float) -> None:
        self.fixed[i] = (x, y)
        self.pos[i] = (x, y)
        self.vel[i] = 0

    def unfix(self, i: int) -> None:
        self.fixed.pop(i, None)

    def set_edges(self, edges: np.ndarray) -> None:
        edges = np.asarray(edges, dtype=np.intp).reshape(-1, 2)
        self.src, self.dst = edges[:, 0], edges[:, 1]
        deg = np.bincount(edges.ravel(), minlength=self.n).astype(float)
        if len(edges):
            self.bias = (deg[self.src] / (deg[self.src] + deg[self.dst]))[:, None]
            self.link_strength = 1 / np.minimum(deg[self.src], deg[self.dst])

    def add_nodes(self, positions: np.ndarray) -> None:
        """Append nodes at the given positions (they start at rest). Call set_edges after."""
        positions = np.asarray(positions, dtype=float).reshape(-1, 2)
        self.pos = np.vstack([self.pos, positions])
        self.vel = np.vstack([self.vel, np.zeros_like(positions)])
        self.n = len(self.pos)

    def keep_nodes(self, keep: np.ndarray) -> None:
        """Drop every node whose index is not in `keep` (sorted). Call set_edges after."""
        remap = {int(old): new for new, old in enumerate(keep)}
        self.pos, self.vel = self.pos[keep], self.vel[keep]
        self.n = len(self.pos)
        self.fixed = {remap[i]: xy for i, xy in self.fixed.items() if i in remap}

    def step(self) -> None:
        self.alpha += (self.alpha_target - self.alpha) * self.alpha_decay
        a = self.alpha
        pos, vel = self.pos, self.vel

        # Link springs.
        if len(self.src):
            d = (pos[self.dst] + vel[self.dst]) - (pos[self.src] + vel[self.src])
            length = np.maximum(np.hypot(d[:, 0], d[:, 1]), 1e-6)
            d *= ((length - self.link_distance) / length * a * self.link_strength)[:, None]
            np.add.at(vel, self.dst, -d * self.bias)
            np.add.at(vel, self.src, d * (1 - self.bias))

        # Many-body repulsion: vel[i] += sum_j w[i, j] * (pos[j] - pos[i]), with w = charge / d²,
        # from the positions at the start of the step. Written as matrix products (d² from the dot
        # products, the sum as w @ pos - sum(w) * pos[i]) and done in blocks of rows, so memory
        # stays small however many notes there are.
        n = len(pos)
        start = pos.copy()
        sq = np.einsum("ij,ij->i", start, start)
        block = max(1, REPULSION_BLOCK // max(n, 1))
        for lo in range(0, n, block):
            hi = min(n, lo + block)
            p = start[lo:hi]
            d2 = sq[lo:hi, None] + sq[None, :] - 2.0 * (p @ start.T)
            np.maximum(d2, 1.0, out=d2)
            w = (self.charge * a) / d2
            w[d2 > self.distance_max2] = 0.0
            w[np.arange(hi - lo), np.arange(lo, hi)] = 0.0  # no node pushes itself
            vel[lo:hi] += w @ start - w.sum(1)[:, None] * p

        # Gravity towards the origin (forceX/forceY).
        vel -= pos * (self.gravity * a)

        vel *= 1 - self.velocity_decay
        pos += vel
        for i, xy in self.fixed.items():
            pos[i] = xy
            vel[i] = 0
