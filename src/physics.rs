//! Force-directed layout, modelled on d3-force (which is what Obsidian's graph view uses).
//!
//! Forces: link springs, many-body repulsion (brute force O(N^2), fine up to a few thousand
//! nodes), collision (dots never overlap, whatever their size), and a weak pull towards the
//! origin that keeps orphans orbiting the main cluster.

use std::collections::HashMap;

pub type Vec2 = [f64; 2];

/// From this many nodes on, repulsion is approximated with a Barnes-Hut quadtree (as d3-force
/// does), O(n log n) instead of O(n²). Smaller graphs keep the exact sum.
const BARNES_HUT_FROM: usize = 600;
/// A cell counts as one far-away mass when its size / distance is below this (d3's theta).
const THETA: f64 = 0.9;
/// How much of an overlap between two dots is undone per step (d3's forceCollide strength).
const COLLIDE: f64 = 0.7;

/// A quadtree over node positions: each cell knows how many nodes it holds and their centre.
struct QuadTree {
    cells: Vec<Cell>,
}

struct Cell {
    /// left, top and side length
    x: f64,
    y: f64,
    size: f64,
    count: f64,
    cx: f64,
    cy: f64,
    /// child cells (0: none), or the node in a leaf
    children: [u32; 4],
    node: Option<usize>,
}

impl QuadTree {
    fn new(pos: &[Vec2]) -> QuadTree {
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in pos.iter().filter(|p| p[0].is_finite() && p[1].is_finite()) {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1.0) * 1.0001;
        let root = Cell { x: lo[0], y: lo[1], size, count: 0.0, cx: 0.0, cy: 0.0, children: [0; 4], node: None };
        let mut t = QuadTree { cells: vec![root] };
        for (i, p) in pos.iter().enumerate() {
            if p[0].is_finite() && p[1].is_finite() {
                t.insert(0, i, *p, pos, 0);
            }
        }
        t
    }

    fn quadrant(c: &Cell, p: Vec2) -> usize {
        let half = c.size / 2.0;
        (p[0] >= c.x + half) as usize + 2 * (p[1] >= c.y + half) as usize
    }

    fn child(&mut self, cell: usize, q: usize) -> usize {
        if self.cells[cell].children[q] == 0 {
            let c = &self.cells[cell];
            let half = c.size / 2.0;
            let (x, y) = (c.x + half * (q % 2) as f64, c.y + half * (q / 2) as f64);
            self.cells.push(Cell { x, y, size: half, count: 0.0, cx: 0.0, cy: 0.0, children: [0; 4], node: None });
            let id = (self.cells.len() - 1) as u32;
            self.cells[cell].children[q] = id;
        }
        self.cells[cell].children[q] as usize
    }

    fn insert(&mut self, cell: usize, i: usize, p: Vec2, pos: &[Vec2], depth: u32) {
        let c = &mut self.cells[cell];
        c.cx = (c.cx * c.count + p[0]) / (c.count + 1.0);
        c.cy = (c.cy * c.count + p[1]) / (c.count + 1.0);
        c.count += 1.0;
        let leaf = c.children == [0; 4];
        if leaf && c.count == 1.0 {
            c.node = Some(i);
            return;
        }
        // Nodes at (nearly) the same spot stay together in one leaf rather than splitting forever.
        if depth >= 48 {
            return;
        }
        if let Some(other) = c.node.take() {
            let q = Self::quadrant(&self.cells[cell], pos[other]);
            let ch = self.child(cell, q);
            self.insert(ch, other, pos[other], pos, depth + 1);
        }
        let q = Self::quadrant(&self.cells[cell], p);
        let ch = self.child(cell, q);
        self.insert(ch, i, p, pos, depth + 1);
    }

    /// The repulsion on node `i` (velocity change), d3-style: `strength / d²` per node.
    fn force(&self, pos: &[Vec2], i: usize, strength: f64, max2: f64) -> Vec2 {
        let [xi, yi] = pos[i];
        let mut f = [0.0, 0.0];
        let mut stack = vec![0usize];
        while let Some(id) = stack.pop() {
            let c = &self.cells[id];
            if c.count == 0.0 {
                continue;
            }
            let (dx, dy) = (c.cx - xi, c.cy - yi);
            let d2 = dx * dx + dy * dy;
            let leaf = c.children == [0; 4];
            if !leaf && c.size * c.size / THETA / THETA < d2 {
                // far enough: the whole cell as one mass at its centre
                if d2 < max2 {
                    let w = strength * c.count / d2.max(1.0);
                    f[0] += w * dx;
                    f[1] += w * dy;
                }
                continue;
            }
            if leaf {
                if c.node == Some(i) {
                    continue;
                }
                // A leaf: its node(s), less this one when it is among them.
                let (count, cx, cy) = if c.node.is_none() && (xi - c.cx).abs() < 1e-9 && (yi - c.cy).abs() < 1e-9 {
                    (c.count - 1.0, c.cx, c.cy) // a crowded leaf this node is in
                } else {
                    (c.count, c.cx, c.cy)
                };
                let (dx, dy) = (cx - xi, cy - yi);
                let d2 = (dx * dx + dy * dy).max(1.0);
                if count > 0.0 && d2 <= max2 {
                    let w = strength * count / d2;
                    f[0] += w * dx;
                    f[1] += w * dy;
                }
                continue;
            }
            stack.extend(c.children.iter().filter(|&&ch| ch != 0).map(|&ch| ch as usize));
        }
        f
    }
}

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
    /// each node's radius in world units, which other nodes keep clear of (none: no collision)
    pub radii: Vec<f64>,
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
            radii: vec![],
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

        // Many-body repulsion, from the positions at the start of the step.
        let strength = self.charge * a;
        if self.n >= BARNES_HUT_FROM {
            let tree = QuadTree::new(pos);
            for (i, v) in vel.iter_mut().enumerate() {
                let [fx, fy] = tree.force(pos, i, strength, self.distance_max2);
                v[0] += fx;
                v[1] += fy;
            }
        } else {
            // Exact: each pair pushes both nodes equally and oppositely, so it is computed once.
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
        }

        collide(pos, vel, &self.radii);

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

/// Push apart every two nodes closer than their radii add up to, as d3's forceCollide does: from
/// where they are about to be, the smaller one moving more. Neighbours are found through a grid of
/// cells as wide as the biggest pair, so this stays linear in the number of nodes.
fn collide(pos: &[Vec2], vel: &mut [Vec2], r: &[f64]) {
    if r.len() != pos.len() {
        return;
    }
    let cell = 2.0 * r.iter().copied().fold(0.0, f64::max);
    if !(cell > 0.0 && cell.is_finite()) {
        return;
    }
    let next: Vec<Vec2> = pos.iter().zip(vel.iter()).map(|(p, v)| [p[0] + v[0], p[1] + v[1]]).collect();
    let at = |p: Vec2| ((p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in next.iter().enumerate().filter(|(_, p)| p[0].is_finite() && p[1].is_finite()) {
        grid.entry(at(*p)).or_default().push(i);
    }
    for (&(cx, cy), here) in &grid {
        for gx in cx - 1..=cx + 1 {
            for gy in cy - 1..=cy + 1 {
                let Some(there) = grid.get(&(gx, gy)) else { continue };
                for &i in here {
                    for &j in there.iter().filter(|&&j| j > i) {
                        let reach = r[i] + r[j];
                        let (mut dx, mut dy) = (next[i][0] - next[j][0], next[i][1] - next[j][1]);
                        let mut d2 = dx * dx + dy * dy;
                        if d2 >= reach * reach {
                            continue;
                        }
                        if d2 < 1e-12 {
                            // on the same spot: part them along a direction that depends on the pair
                            let angle = (i * 31 + j) as f64;
                            (dx, dy, d2) = (angle.cos() * 1e-6, angle.sin() * 1e-6, 1e-12);
                        }
                        let d = d2.sqrt();
                        let push = (reach - d) / d * COLLIDE;
                        let (ri2, rj2) = (r[i] * r[i], r[j] * r[j]);
                        let wi = rj2 / (ri2 + rj2).max(1e-12);
                        vel[i][0] += dx * push * wi;
                        vel[i][1] += dy * push * wi;
                        vel[j][0] -= dx * push * (1.0 - wi);
                        vel[j][1] -= dy * push * (1.0 - wi);
                    }
                }
            }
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
    fn barnes_hut_matches_the_exact_sum_closely() {
        let mut rng = crate::pyrandom::PyRandom::new(3);
        let pos: Vec<Vec2> = (0..800).map(|_| [rng.uniform(-400.0, 400.0), rng.uniform(-300.0, 300.0)]).collect();
        let tree = QuadTree::new(&pos);
        let max2 = 450.0f64 * 450.0;
        let (mut err, mut norm) = (0.0, 0.0);
        for i in (0..pos.len()).step_by(37) {
            let mut exact = [0.0, 0.0];
            for (j, p) in pos.iter().enumerate() {
                if j == i {
                    continue;
                }
                let (dx, dy) = (p[0] - pos[i][0], p[1] - pos[i][1]);
                let d2 = (dx * dx + dy * dy).max(1.0);
                if d2 <= max2 {
                    exact[0] += -110.0 / d2 * dx; // as in step(): a negative charge pushes apart
                    exact[1] += -110.0 / d2 * dy;
                }
            }
            let approx = tree.force(&pos, i, -110.0, max2);
            err += (approx[0] - exact[0]).hypot(approx[1] - exact[1]);
            norm += exact[0].hypot(exact[1]);
        }
        // d3's theta trades accuracy for speed; on scattered points the pushes mostly cancel, so
        // the small net force carries most of the error. The layout looks the same.
        assert!(err / norm < 0.2, "relative error {}", err / norm);
    }

    #[test]
    fn a_large_graph_settles_and_stays_finite() {
        let edges: Vec<(usize, usize)> = (1..1500).map(|i| (i, i / 3)).collect();
        let mut sim = Simulation::new(1500, &edges);
        for _ in 0..300 {
            sim.step();
        }
        assert!(sim.pos.iter().all(|p| p[0].is_finite() && p[1].is_finite()));
        // Repulsion keeps the nodes apart: the closest pairs are not on top of each other.
        let mut close = 0;
        for i in (0..1500).step_by(10) {
            let nearest = (0..1500)
                .filter(|&j| j != i)
                .map(|j| (sim.pos[i][0] - sim.pos[j][0]).hypot(sim.pos[i][1] - sim.pos[j][1]))
                .fold(f64::INFINITY, f64::min);
            close += (nearest < 2.0) as usize;
        }
        assert!(close < 5, "{close} of 150 nodes sit on another one: the layout collapsed");
        let mut same = Simulation::new(3, &[]);
        same.pos = vec![[1.0, 1.0]; 3]; // all on one spot must not blow up the tree
        same.step();
    }

    #[test]
    fn big_dots_push_each_other_clear() {
        // A star of 40 leaves around a hub: their springs pull them in tighter than these dots allow.
        let edges: Vec<(usize, usize)> = (1..41).map(|i| (0, i)).collect();
        let mut sim = Simulation::new(41, &edges);
        sim.radii = (0..41).map(|i| if i == 0 { 30.0 } else { 14.0 }).collect();
        for _ in 0..600 {
            sim.step();
        }
        for i in 0..41 {
            for j in i + 1..41 {
                let d = (sim.pos[i][0] - sim.pos[j][0]).hypot(sim.pos[i][1] - sim.pos[j][1]);
                let reach = sim.radii[i] + sim.radii[j];
                assert!(d > reach * 0.95, "nodes {i} and {j} overlap: {d:.1} apart, radii add up to {reach}");
            }
        }
        // Without radii the same graph packs the leaves tighter than that.
        let mut packed = Simulation::new(41, &edges);
        for _ in 0..600 {
            packed.step();
        }
        let closest = (1..41)
            .flat_map(|i| (i + 1..41).map(move |j| (i, j)))
            .map(|(i, j)| (packed.pos[i][0] - packed.pos[j][0]).hypot(packed.pos[i][1] - packed.pos[j][1]))
            .fold(f64::INFINITY, f64::min);
        assert!(closest < 28.0, "{closest}");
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
