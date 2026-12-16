//! Force-directed layout, modelled on d3-force (which is what Obsidian's graph view uses).
//!
//! Forces: link springs, many-body repulsion (brute force O(N^2), fine up to a few thousand
//! nodes), and a weak pull towards the origin that keeps orphans orbiting the main cluster.

use std::collections::HashMap;

pub type Vec2 = [f64; 2];

pub struct Simulation {
    pub n: usize,
    pub link_distance: f64,
    pub charge: f64,
    pub gravity: f64,
    pub distance_max2: f64,
    pub velocity_decay: f64,

    pub alpha: f64,
    pub alpha_min: f64,
    pub alpha_decay: f64,
    pub alpha_target: f64,

    pub pos: Vec<Vec2>,
    pub vel: Vec<Vec2>,
    pub fixed: HashMap<usize, Vec2>,
    src: Vec<usize>,
    dst: Vec<usize>,
    bias: Vec<f64>,
    link_strength: Vec<f64>,
}

impl Simulation {
    pub fn new(n: usize, edges: &[(usize, usize)]) -> Simulation {
        let alpha_min: f64 = 0.001;
        // d3's phyllotaxis initial placement: deterministic, no overlaps.
        let pos = (0..n)
            .map(|i| {
                let i = i as f64;
                let radius = 10.0 * (0.5 + i).sqrt();
                let angle = i * std::f64::consts::PI * (3.0 - 5f64.sqrt());
                [radius * angle.cos(), radius * angle.sin()]
            })
            .collect();
        let mut sim = Simulation {
            n,
            link_distance: 40.0,
            charge: -110.0,
            gravity: 0.05,
            distance_max2: 450.0 * 450.0,
            velocity_decay: 0.4,
            alpha: 1.0,
            alpha_min,
            alpha_decay: 1.0 - alpha_min.powf(1.0 / 300.0),
            alpha_target: 0.0,
            pos,
            vel: vec![[0.0; 2]; n],
            fixed: HashMap::new(),
            src: vec![],
            dst: vec![],
            bias: vec![],
            link_strength: vec![],
        };
        sim.set_edges(edges);
        sim
    }

    pub fn active(&self) -> bool {
        self.alpha >= self.alpha_min || self.alpha_target >= self.alpha_min
    }

    pub fn reheat(&mut self, alpha: f64) {
        self.alpha = self.alpha.max(alpha);
    }

    pub fn fix(&mut self, i: usize, x: f64, y: f64) {
        self.fixed.insert(i, [x, y]);
        self.pos[i] = [x, y];
        self.vel[i] = [0.0; 2];
    }

    pub fn unfix(&mut self, i: usize) {
        self.fixed.remove(&i);
    }

    pub fn set_edges(&mut self, edges: &[(usize, usize)]) {
        let mut deg = vec![0.0f64; self.n];
        for &(a, b) in edges {
            deg[a] += 1.0;
            deg[b] += 1.0;
        }
        self.src = edges.iter().map(|e| e.0).collect();
        self.dst = edges.iter().map(|e| e.1).collect();
        self.bias = edges.iter().map(|&(a, b)| deg[a] / (deg[a] + deg[b])).collect();
        self.link_strength = edges.iter().map(|&(a, b)| 1.0 / deg[a].min(deg[b])).collect();
    }

    /// Append nodes at the given positions (they start at rest). Call set_edges after.
    pub fn add_nodes(&mut self, positions: &[Vec2]) {
        self.pos.extend_from_slice(positions);
        self.vel.extend(std::iter::repeat_n([0.0; 2], positions.len()));
        self.n = self.pos.len();
    }

    /// Drop every node whose index is not in `keep` (sorted). Call set_edges after.
    pub fn keep_nodes(&mut self, keep: &[usize]) {
        let remap: HashMap<usize, usize> = keep.iter().enumerate().map(|(new, &old)| (old, new)).collect();
        self.pos = keep.iter().map(|&i| self.pos[i]).collect();
        self.vel = keep.iter().map(|&i| self.vel[i]).collect();
        self.n = self.pos.len();
        self.fixed = self.fixed.iter().filter_map(|(i, xy)| remap.get(i).map(|&j| (j, *xy))).collect();
    }

    pub fn step(&mut self) {
        self.alpha += (self.alpha_target - self.alpha) * self.alpha_decay;
        let a = self.alpha;
        let (pos, vel) = (&mut self.pos, &mut self.vel);

        // Link springs: every pull is computed from the velocities before any is applied.
        let pulls: Vec<Vec2> = (0..self.src.len())
            .map(|e| {
                let (s, d) = (self.src[e], self.dst[e]);
                let dx = (pos[d][0] + vel[d][0]) - (pos[s][0] + vel[s][0]);
                let dy = (pos[d][1] + vel[d][1]) - (pos[s][1] + vel[s][1]);
                let length = dx.hypot(dy).max(1e-6);
                let k = (length - self.link_distance) / length * a * self.link_strength[e];
                [dx * k, dy * k]
            })
            .collect();
        for (e, p) in pulls.iter().enumerate() {
            let d = self.dst[e];
            vel[d][0] -= p[0] * self.bias[e];
            vel[d][1] -= p[1] * self.bias[e];
        }
        for (e, p) in pulls.iter().enumerate() {
            let s = self.src[e];
            vel[s][0] += p[0] * (1.0 - self.bias[e]);
            vel[s][1] += p[1] * (1.0 - self.bias[e]);
        }

        // Many-body repulsion, from the positions at the start of the step. Each pair pushes
        // both nodes equally and oppositely, so it is computed once.
        let strength = self.charge * a;
        for i in 0..self.n {
            let [xi, yi] = pos[i];
            let (mut fx, mut fy) = (0.0, 0.0);
            for j in i + 1..self.n {
                let (dx, dy) = (pos[j][0] - xi, pos[j][1] - yi);
                let d2 = (dx * dx + dy * dy).max(1.0);
                if d2 > self.distance_max2 {
                    continue;
                }
                let w = strength / d2;
                fx += w * dx;
                fy += w * dy;
                vel[j][0] -= w * dx;
                vel[j][1] -= w * dy;
            }
            vel[i][0] += fx;
            vel[i][1] += fy;
        }

        // Gravity towards the origin (forceX/forceY).
        let g = self.gravity * a;
        let keep = 1.0 - self.velocity_decay;
        for i in 0..self.n {
            for k in 0..2 {
                vel[i][k] = (vel[i][k] - pos[i][k] * g) * keep;
                pos[i][k] += vel[i][k];
            }
        }
        for (&i, &xy) in &self.fixed {
            pos[i] = xy;
            vel[i] = [0.0; 2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_nodes_settle_near_the_link_distance() {
        let mut sim = Simulation::new(2, &[(0, 1)]);
        for _ in 0..600 {
            sim.step();
        }
        let d = (sim.pos[0][0] - sim.pos[1][0]).hypot(sim.pos[0][1] - sim.pos[1][1]);
        assert!((30.0..80.0).contains(&d), "{d}");
        assert!(!sim.active());
    }

    #[test]
    fn fixed_nodes_stay_put_and_compaction_remaps_them() {
        let mut sim = Simulation::new(3, &[(0, 1), (1, 2)]);
        sim.fix(2, 5.0, 6.0);
        sim.step();
        assert_eq!(sim.pos[2], [5.0, 6.0]);
        sim.keep_nodes(&[0, 2]);
        assert_eq!(sim.fixed.get(&1), Some(&[5.0, 6.0]));
    }
}
