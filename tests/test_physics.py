"""The force simulation."""

import numpy as np

from lethyn import physics
from lethyn.physics import Simulation


def reference_step(sim: Simulation) -> np.ndarray:
    """The positions after one step, with repulsion summed directly over all pairs."""
    sim.alpha += (sim.alpha_target - sim.alpha) * sim.alpha_decay
    a, pos, vel = sim.alpha, sim.pos.copy(), sim.vel.copy()
    if len(sim.src):
        d = (pos[sim.dst] + vel[sim.dst]) - (pos[sim.src] + vel[sim.src])
        length = np.maximum(np.hypot(d[:, 0], d[:, 1]), 1e-6)
        d *= ((length - sim.link_distance) / length * a * sim.link_strength)[:, None]
        np.add.at(vel, sim.dst, -d * sim.bias)
        np.add.at(vel, sim.src, d * (1 - sim.bias))
    start = pos.copy()
    for i in range(len(pos)):
        for j in range(len(pos)):
            diff = start[j] - start[i]
            d2 = max(diff @ diff, 1.0)
            if i != j and d2 <= sim.distance_max2:
                vel[i] += sim.charge * a / d2 * diff
    vel -= pos * (sim.gravity * a)
    vel *= 1 - sim.velocity_decay
    return pos + vel


def test_blocked_repulsion_is_the_exact_pairwise_sum(monkeypatch):
    rng = np.random.default_rng(1)
    edges = np.array([(i, i // 2) for i in range(1, 60)])
    sim = Simulation(60, edges)
    sim.pos = rng.uniform(-500, 500, (60, 2))
    sim.pos[5] = sim.pos[6]  # two nodes on one spot: d² is clamped, nothing blows up
    twin = Simulation(60, edges)
    twin.pos, twin.vel = sim.pos.copy(), sim.vel.copy()
    monkeypatch.setattr(physics, "REPULSION_BLOCK", 7 * 60)  # blocks of 7 rows: crosses boundaries
    expected = reference_step(twin)
    sim.step()
    assert np.allclose(sim.pos, expected, atol=1e-9)


def test_a_large_graph_settles_and_stays_finite():
    edges = np.array([(i, i // 3) for i in range(1, 1500)])
    sim = Simulation(1500, edges)
    for _ in range(100):
        sim.step()
    assert np.isfinite(sim.pos).all()
