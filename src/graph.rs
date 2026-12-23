//! Live graph view: a d3-style layout of the vault that animates as links come and go.
//!
//! The view is fed the vault's node/edge sets through `sync()`, diffs them against what it
//! shows, and animates the difference: new notes pop in next to the note that links to them,
//! new links grow out of their source, removed ones retract and fade, and an unresolved link
//! target that becomes a real note morphs in place. Hover, the active note and "peeked" links
//! (the link under the editor cursor) are highlighted with crossfading weights.

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::kitty::Mouse;
use crate::physics::{Simulation, Vec2};
use crate::plural;
use crate::pyrandom::PyRandom;
use crate::render::{Frame, Renderer, Rgba, rgb_f};
use crate::theme::Theme;
use crate::vault::{Edges, UNRESOLVED};

/// s, scale-in of a new node
pub const NODE_POP: f64 = 0.6;
/// s, a new link growing from its source
pub const EDGE_GROW: f64 = 0.45;
/// s, accent glow on a new link
pub const EDGE_GLOW: f64 = 1.8;
/// s, removed nodes and links
pub const FADE: f64 = 0.4;
pub const RIPPLE: f64 = 1.0;
/// how strongly the open note's neighbourhood is highlighted (hover = 1)
pub const ACTIVE_STRENGTH: f64 = 0.5;

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_out_back(t: f64) -> f64 {
    let c = 1.9;
    1.0 + (c + 1.0) * (t - 1.0).powi(3) + c * (t - 1.0).powi(2)
}

/// Exponential ease of `cur` toward `target` in place. Returns true while still moving.
fn approach(cur: &mut [f64], target: &[f64], dt: f64, rate: f64) -> bool {
    let k = 1.0 - (-dt * rate).exp();
    let mut moving = false;
    for (c, &t) in cur.iter_mut().zip(target) {
        *c += (t - *c) * k;
        if (t - *c).abs() < 0.004 {
            *c = t;
        } else {
            moving = true;
        }
    }
    moving
}

fn mix3(a: [f64; 3], b: [f64; 3], u: f64) -> [f64; 3] {
    [a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u]
}

fn rgba(c: [f64; 3], a: f64) -> Rgba {
    [c[0], c[1], c[2], a]
}

pub fn is_unresolved(key: &str) -> bool {
    key.starts_with(UNRESOLVED)
}

fn group_of(key: &str) -> String {
    match key.split_once('/') {
        Some((g, _)) if !is_unresolved(key) => g.to_string(),
        _ => String::new(),
    }
}

#[derive(Clone, Debug)]
pub struct Edge {
    /// note the link is written in (animations grow from here)
    pub src: String,
    pub born: f64,
    /// glows in the accent colour after growing in (not in a calm time-lapse)
    pub glow: bool,
}

#[derive(Clone, Debug)]
pub struct DeadEdge {
    pub a: String,
    pub b: String,
    pub src: String,
    pub died: f64,
    /// highlight weight when it died, so it fades from what it looked like
    pub weight: f64,
}

#[derive(Clone, Debug)]
struct Ripple {
    key: String,
    t0: f64,
    rgb: [f64; 3],
    strength: f64,
}

#[derive(Clone, Copy, Debug)]
pub enum Drag {
    Node { i: usize, start: (f64, f64), moved: bool },
    Pan { start: (f64, f64), cam0: Vec2 },
}

/// Terminal-agnostic view state. Feed it events, call update(dt), then render().
pub struct GraphView {
    theme: Arc<Theme>,
    rng: PyRandom,
    renderer: Renderer,
    pub sim: Simulation,
    pub keys: Vec<String>,
    pub names: Vec<String>,
    groups: Vec<String>,
    pub index: HashMap<String, usize>,
    born: Vec<f64>,
    pub edges: IndexMap<(String, String), Edge>,
    pub dead_edges: Vec<DeadEdge>,
    pub dying: IndexMap<String, f64>,
    ripples: Vec<Ripple>,
    edges_dirty: bool,
    e: Vec<(usize, usize)>,
    e_born: Vec<f64>,
    e_glow: Vec<bool>,
    e_src_first: Vec<bool>,
    nbrs: Vec<Vec<usize>>,
    // per-node animated state
    /// world radius, eased toward the degree-based target
    radius_w: Vec<f64>,
    /// neighbourhood highlight
    hl: Vec<f64>,
    /// "this is the focused node" weight
    aw: Vec<f64>,
    /// label visibility, eased: labels hidden behind a more important one fade out
    label_vis: Vec<f64>,
    /// nodes whose label was hidden behind another label in the last frame
    occluded: HashSet<String>,
    group_rgb: Vec<[f64; 3]>,
    /// folder -> colour slot, stable for the session
    palette: HashMap<String, usize>,

    pub now: f64,
    pub w: u32,
    pub h: u32,
    pub dpr: f64,
    center: Vec2,
    pub cam: Vec2,
    /// logical px per world unit
    pub zoom: f64,
    /// eased camera target (reveal)
    cam_goal: Option<Vec2>,
    /// follow the layout until the user takes over the camera
    pub auto_fit: bool,
    pub hover: Option<usize>,
    /// note open in the editor
    pub active: Option<String>,
    active_since: f64,
    /// link under the editor cursor
    pub peek: Option<String>,
    peek_since: f64,
    pub drag: Option<Drag>,
    /// keyboard focus is on the graph pane
    pub focused: bool,
    pub show_labels: bool,
    pub color_groups: bool,
    /// the dots, times their usual size (the `graph.dot_size` setting)
    pub dot_size: f64,
    pub fps: f64,
    /// something changed outside update(); the app should animate again
    pub wake: bool,
    /// new notes and links come in without ripples or glow (a time-lapse, like Obsidian's)
    pub calm: bool,
}

impl GraphView {
    pub fn new(width: u32, height: u32, dpr: f64, theme: Arc<Theme>) -> GraphView {
        let mut g = GraphView {
            renderer: Renderer::new(theme.clone()),
            theme,
            rng: PyRandom::new(0),
            sim: Simulation::new(0, &[]),
            keys: vec![],
            names: vec![],
            groups: vec![],
            index: HashMap::new(),
            born: vec![],
            edges: IndexMap::new(),
            dead_edges: vec![],
            dying: IndexMap::new(),
            ripples: vec![],
            edges_dirty: true,
            e: vec![],
            e_born: vec![],
            e_glow: vec![],
            e_src_first: vec![],
            nbrs: vec![],
            radius_w: vec![],
            hl: vec![],
            aw: vec![],
            label_vis: vec![],
            occluded: HashSet::new(),
            group_rgb: vec![],
            palette: HashMap::new(),
            now: 0.0,
            w: 1,
            h: 1,
            dpr: 1.0,
            center: [0.0; 2],
            cam: [0.0; 2],
            zoom: 1.0,
            cam_goal: None,
            auto_fit: true,
            hover: None,
            active: None,
            active_since: -1e9,
            peek: None,
            peek_since: 0.0,
            drag: None,
            focused: false,
            show_labels: true,
            color_groups: true,
            dot_size: 1.0,
            fps: 0.0,
            wake: true,
            calm: false,
        };
        g.resize(width, height, dpr);
        g
    }

    /// Empty the graph, to grow it again (a time-lapse): the view settings, the open note and
    /// the folder colours stay.
    pub fn restart(&mut self) {
        let mut g = GraphView::new(self.w, self.h, self.dpr, self.theme.clone());
        (g.show_labels, g.color_groups, g.focused) = (self.show_labels, self.color_groups, self.focused);
        (g.active, g.now) = (self.active.take(), self.now);
        g.palette = std::mem::take(&mut self.palette);
        *self = g;
    }

    #[cfg(test)]
    pub fn set_theme(&mut self, theme: Arc<Theme>) {
        self.renderer.set_theme(theme.clone());
        self.theme = theme;
        self.group_rgb = (0..self.n()).map(|i| self.group_color(i)).collect();
    }

    // --- model -----------------------------------------------------------------------------
    pub fn n(&self) -> usize {
        self.keys.len()
    }

    /// Show exactly `nodes` (key -> name) and directed `edges`, animating the difference.
    /// `origin` is the note being edited; new nodes without other placed neighbours spawn there.
    /// Returns true if anything changed.
    pub fn sync(&mut self, nodes: &IndexMap<String, String>, edges: &Edges, origin: Option<&str>) -> bool {
        let first = self.n() == 0;
        let now = if first { -1e9 } else { self.now };
        let mut changed = false;
        let accent = rgb_f(self.theme.accent);

        // An unresolved target that became a real note keeps its node (and its position).
        for (key, name) in nodes {
            if self.index.contains_key(key) || is_unresolved(key) {
                continue;
            }
            for ghost in [format!("{UNRESOLVED}{}", name.to_lowercase()), format!("{UNRESOLVED}{}", key.to_lowercase())]
            {
                if self.index.contains_key(&ghost) && !nodes.contains_key(&ghost) {
                    self.rename(&ghost, key);
                    self.ripples.push(Ripple { key: key.clone(), t0: self.now, rgb: accent, strength: 1.0 });
                    changed = true;
                    break;
                }
            }
        }

        let mut want: IndexMap<(String, String), String> = IndexMap::new();
        for (s, d) in edges {
            let kk = if s < d { (s.clone(), d.clone()) } else { (d.clone(), s.clone()) };
            want.entry(kk).or_insert_with(|| s.clone());
        }

        let new_keys: Vec<String> = nodes.keys().filter(|k| !self.index.contains_key(*k)).cloned().collect();
        if !new_keys.is_empty() {
            self.add_nodes(&new_keys, nodes, &want, origin, now);
            changed = true;
        }
        for (key, name) in nodes {
            let i = self.index[key];
            self.names[i] = name.clone();
            if self.dying.shift_remove(key).is_some() {
                changed = true;
            }
        }
        for key in &self.keys {
            if !nodes.contains_key(key) && !self.dying.contains_key(key) {
                self.dying.insert(key.clone(), self.now);
                changed = true;
            }
        }

        let gone: Vec<(String, String)> = self.edges.keys().filter(|kk| !want.contains_key(*kk)).cloned().collect();
        for kk in gone {
            let e = self.edges.shift_remove(&kk).unwrap();
            let (ia, ib) = (self.index[&kk.0], self.index[&kk.1]);
            let weight = self.aw[ia].max(self.aw[ib]);
            self.dead_edges.push(DeadEdge { a: kk.0, b: kk.1, src: e.src, died: self.now, weight });
            changed = true;
        }
        for (kk, src) in want {
            if self.edges.contains_key(&kk) {
                continue;
            }
            if !first && !self.calm {
                let dst = if src == kk.0 { kk.1.clone() } else { kk.0.clone() };
                self.ripples.push(Ripple { key: dst, t0: now + EDGE_GROW * 0.8, rgb: accent, strength: 0.8 });
            }
            self.edges.insert(kk, Edge { src, born: now, glow: !self.calm });
            changed = true;
        }

        if changed {
            self.wake = true;
            self.edges_dirty = true;
            if !first {
                self.sim.reheat(0.3);
            }
        }
        changed
    }

    /// Blur the graph (behind the cheatsheet); 0 for sharp.
    pub fn set_blur(&mut self, sigma: f64) {
        self.renderer.blur = sigma;
        self.wake = true;
    }

    /// A note was renamed: its node keeps its place and links (no fade out and in).
    pub fn rename_key(&mut self, old: &str, new: &str) {
        if self.index.contains_key(old) && !self.index.contains_key(new) {
            self.rename(old, new);
            if self.active.as_deref() == Some(old) {
                self.active = Some(new.to_string());
            }
            self.edges_dirty = true;
            self.wake = true;
        }
    }

    fn rename(&mut self, old: &str, new: &str) {
        let i = self.index.remove(old).unwrap();
        self.keys[i] = new.to_string();
        self.index.insert(new.to_string(), i);
        self.groups[i] = group_of(new);
        self.group_rgb[i] = self.group_color(i);
        self.dying.shift_remove(old);
        let touched: Vec<(String, String)> = self.edges.keys().filter(|(a, b)| a == old || b == old).cloned().collect();
        for kk in touched {
            let e = self.edges.shift_remove(&kk).unwrap();
            let swap = |k: &String| if k == old { new.to_string() } else { k.clone() };
            let (a, b) = (swap(&kk.0), swap(&kk.1));
            let key = if a < b { (a, b) } else { (b, a) };
            self.edges.insert(key, Edge { src: swap(&e.src), born: e.born, glow: e.glow });
        }
    }

    fn add_nodes(
        &mut self,
        keys: &[String],
        nodes: &IndexMap<String, String>,
        want: &IndexMap<(String, String), String>,
        origin: Option<&str>,
        now: f64,
    ) {
        let start = self.n();
        let mut groups: Vec<String> = keys.iter().map(|k| group_of(k)).filter(|g| !g.is_empty()).collect();
        groups.sort();
        groups.dedup();
        for g in groups {
            let slot = self.palette.len();
            self.palette.entry(g).or_insert(slot);
        }
        if self.n() == 0 {
            // d3's phyllotaxis initial placement: deterministic, no overlaps
            self.sim = Simulation::new(keys.len(), &[]);
        } else {
            let mut placed_nbr: HashMap<&str, &str> = HashMap::new();
            for (a, b) in want.keys() {
                if self.index.contains_key(a) && !self.index.contains_key(b) {
                    placed_nbr.entry(b).or_insert(a);
                } else if self.index.contains_key(b) && !self.index.contains_key(a) {
                    placed_nbr.entry(a).or_insert(b);
                }
            }
            let n = self.sim.pos.len() as f64;
            let mean = self.sim.pos.iter().fold([0.0, 0.0], |m, p| [m[0] + p[0] / n, m[1] + p[1] / n]);
            let mut pos = Vec::with_capacity(keys.len());
            for key in keys {
                let anchor =
                    placed_nbr.get(key.as_str()).copied().or_else(|| origin.filter(|o| self.index.contains_key(*o)));
                let angle = self.rng.uniform(0.0, 2.0 * PI);
                let (base, dist) = match anchor {
                    Some(a) => (self.sim.pos[self.index[a]], 14.0),
                    None => (mean, 60.0 + self.rng.uniform(0.0, 80.0)),
                };
                pos.push([base[0] + dist * angle.cos(), base[1] + dist * angle.sin()]);
            }
            self.sim.add_nodes(&pos);
        }
        for key in keys {
            self.index.insert(key.clone(), self.keys.len());
            self.keys.push(key.clone());
            self.names.push(nodes[key].clone());
            self.groups.push(group_of(key));
        }
        let k = keys.len();
        self.born.extend(std::iter::repeat_n(now, k));
        self.radius_w.extend(std::iter::repeat_n(2.0, k));
        self.hl.extend(std::iter::repeat_n(0.0, k));
        self.aw.extend(std::iter::repeat_n(0.0, k));
        self.label_vis.extend(std::iter::repeat_n(1.0, k));
        for i in start..self.n() {
            let c = self.group_color(i);
            self.group_rgb.push(c);
        }
        if now > -1e8 && !self.calm {
            let accent = rgb_f(self.theme.accent);
            for key in keys {
                self.ripples.push(Ripple { key: key.clone(), t0: now, rgb: accent, strength: 0.7 });
            }
        }
    }

    fn group_color(&mut self, i: usize) -> [f64; 3] {
        let t = &self.theme;
        if is_unresolved(&self.keys[i]) {
            return mix3(rgb_f(t.graph_node), rgb_f(t.background), 0.45);
        }
        let g = &self.groups[i];
        if g.is_empty() || t.folder_colors.is_empty() {
            return rgb_f(t.graph_node);
        }
        let slot = self.palette.len();
        let slot = *self.palette.entry(g.clone()).or_insert(slot);
        rgb_f(self.theme.folder_colors[slot % self.theme.folder_colors.len()])
    }

    fn rebuild_edges(&mut self) {
        self.e.clear();
        self.e_born.clear();
        self.e_glow.clear();
        self.e_src_first.clear();
        for ((a, b), e) in &self.edges {
            self.e.push((self.index[a], self.index[b]));
            self.e_born.push(e.born);
            self.e_glow.push(e.glow);
            self.e_src_first.push(&e.src == a);
        }
        self.nbrs = vec![vec![]; self.n()];
        for &(a, b) in &self.e {
            self.nbrs[a].push(b);
            self.nbrs[b].push(a);
        }
        self.sim.set_edges(&self.e);
        self.edges_dirty = false;
    }

    fn compact(&mut self) {
        let gone: Vec<String> =
            self.dying.iter().filter(|(_, t)| self.now - **t > FADE).map(|(k, _)| k.clone()).collect();
        if gone.is_empty() {
            return;
        }
        let keep: Vec<usize> = (0..self.n()).filter(|&i| !gone.contains(&self.keys[i])).collect();
        let hover_key = self.hover.map(|i| self.keys[i].clone());
        if let Some(Drag::Node { i, .. }) = self.drag
            && gone.contains(&self.keys[i])
        {
            self.drag = None;
        }
        let drag_key = match self.drag {
            Some(Drag::Node { i, .. }) => Some(self.keys[i].clone()),
            _ => None,
        };
        self.sim.keep_nodes(&keep);
        fn pick<T: Clone>(v: &[T], keep: &[usize]) -> Vec<T> {
            keep.iter().map(|&i| v[i].clone()).collect()
        }
        self.keys = pick(&self.keys, &keep);
        self.names = pick(&self.names, &keep);
        self.groups = pick(&self.groups, &keep);
        self.born = pick(&self.born, &keep);
        self.radius_w = pick(&self.radius_w, &keep);
        self.hl = pick(&self.hl, &keep);
        self.aw = pick(&self.aw, &keep);
        self.label_vis = pick(&self.label_vis, &keep);
        self.group_rgb = pick(&self.group_rgb, &keep);
        self.index = self.keys.iter().enumerate().map(|(i, k)| (k.clone(), i)).collect();
        for k in &gone {
            self.dying.shift_remove(k);
        }
        self.hover = hover_key.and_then(|k| self.index.get(&k).copied());
        if let (Some(Drag::Node { start, moved, .. }), Some(k)) = (self.drag, drag_key) {
            self.drag = Some(Drag::Node { i: self.index[&k], start, moved });
        }
        self.edges_dirty = true;
    }

    // --- editor coupling -------------------------------------------------------------------
    pub fn set_active(&mut self, key: Option<&str>) {
        if key == self.active.as_deref() {
            return;
        }
        self.active = key.map(String::from);
        self.active_since = self.now;
        self.wake = true;
        if let Some(key) = key
            && self.index.contains_key(key)
        {
            let accent = rgb_f(self.theme.accent);
            self.ripples.push(Ripple { key: key.to_string(), t0: self.now, rgb: accent, strength: 1.0 });
            self.reveal(key);
        }
    }

    pub fn set_peek(&mut self, key: Option<String>) {
        if key != self.peek {
            self.peek = key;
            self.peek_since = self.now;
            self.wake = true;
        }
    }

    /// Pan so the node is comfortably on screen (when the user controls the camera).
    pub fn reveal(&mut self, key: &str) {
        let Some(&i) = self.index.get(key) else { return };
        if self.auto_fit {
            return;
        }
        let [x, y] = self.to_screen(self.sim.pos[i]);
        let (w, h) = (self.w as f64, self.h as f64);
        let (mx, my) = (w * 0.15, h * 0.15);
        if !(mx < x && x < w - mx && my < y && y < h - my) {
            self.cam_goal = Some(self.sim.pos[i]);
        }
    }

    // --- geometry --------------------------------------------------------------------------
    pub fn resize(&mut self, width: u32, height: u32, dpr: f64) {
        (self.w, self.h, self.dpr) = (width.max(1), height.max(1), dpr);
        self.wake = true;
        self.center = [self.w as f64 / 2.0, self.h as f64 / 2.0];
    }

    pub fn scale(&self) -> f64 {
        self.zoom * self.dpr
    }

    pub fn to_screen(&self, p: Vec2) -> Vec2 {
        let s = self.scale();
        [(p[0] - self.cam[0]) * s + self.center[0], (p[1] - self.cam[1]) * s + self.center[1]]
    }

    pub fn to_world(&self, x: f64, y: f64) -> Vec2 {
        let s = self.scale();
        [(x - self.center[0]) / s + self.cam[0], (y - self.center[1]) / s + self.cam[1]]
    }

    fn fades(&self, eased: bool) -> Vec<f64> {
        let mut fade = vec![1.0; self.n()];
        for (k, t) in &self.dying {
            let u = ((self.now - t) / FADE).min(1.0);
            fade[self.index[k]] = 1.0 - if eased { ease_out(u) } else { u };
        }
        fade
    }

    pub fn radii(&self) -> Vec<f64> {
        let fade = self.fades(true);
        (0..self.n())
            .map(|i| {
                let pop = ((self.now - self.born[i]) / NODE_POP).clamp(0.0, 1.0);
                let grow = if pop < 1.0 { ease_out_back(pop) } else { 1.0 };
                (self.radius_w[i] * self.scale()).max(1.6 * self.dpr) * self.dot_size * grow * fade[i]
            })
            .collect()
    }

    pub fn node_at(&self, x: f64, y: f64) -> Option<usize> {
        let r = self.radii();
        let mut best: Option<(f64, usize)> = None;
        for (i, ri) in r.iter().enumerate() {
            if self.dying.contains_key(&self.keys[i]) {
                continue;
            }
            let [sx, sy] = self.to_screen(self.sim.pos[i]);
            let d = (sx - x).hypot(sy - y);
            if d <= ri + 4.0 * self.dpr && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.map(|(_, i)| i)
    }

    pub fn fit_target(&self) -> (Vec2, f64) {
        if self.n() == 0 {
            return ([0.0; 2], 1.0);
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &self.sim.pos {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let span = [(hi[0] - lo[0]).max(1.0), (hi[1] - lo[1]).max(1.0)];
        let (w, h, dpr) = (self.w as f64, self.h as f64, self.dpr);
        // Keep clear of the title (top) and the HUD plus the lowest node's label (bottom), and
        // leave room at the sides for labels; on a large graph the proportional margin rules.
        // (capped, so a small view still has room for the graph)
        let (top, bottom, side) = ((34.0 * dpr).min(h * 0.12), (56.0 * dpr).min(h * 0.2), (28.0 * dpr).min(w * 0.1));
        let fit = ((w - 2.0 * side).max(1.0) / span[0]).min((h - top - bottom).max(1.0) / span[1]);
        let scale = fit.min((w / span[0]).min(h / span[1]) * 0.86).min(3.0 * dpr);
        // centre the nodes in the band between title and HUD
        let shift = (bottom - top) / 2.0 / scale;
        ([(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0 + shift], scale / dpr)
    }

    pub fn zoom_at(&mut self, x: f64, y: f64, factor: f64) {
        let before = self.to_world(x, y);
        self.zoom = (self.zoom * factor).clamp(0.05, 10.0);
        let after = self.to_world(x, y);
        self.cam = [self.cam[0] + before[0] - after[0], self.cam[1] + before[1] - after[1]];
    }

    fn take_camera(&mut self) {
        self.auto_fit = false;
        self.cam_goal = None;
    }

    // --- input -----------------------------------------------------------------------------
    /// Returns (needs redraw, key of a note that was clicked).
    pub fn on_mouse(&mut self, m: Mouse) -> (bool, Option<String>) {
        let (x, y) = (m.x as f64, m.y as f64);
        if m.wheel != 0 {
            self.take_camera();
            self.zoom_at(x, y, if m.wheel > 0 { 1.15 } else { 1.0 / 1.15 });
            return (true, None);
        }
        if m.motion {
            match self.drag {
                Some(Drag::Node { i, start: (x0, y0), moved }) => {
                    if moved || (x - x0).hypot(y - y0) > 4.0 * self.dpr {
                        self.drag = Some(Drag::Node { i, start: (x0, y0), moved: true });
                        self.sim.alpha_target = 0.3;
                        let [wx, wy] = self.to_world(x, y);
                        self.sim.fix(i, wx, wy);
                    }
                    return (true, None);
                }
                Some(Drag::Pan { start: (x0, y0), cam0 }) => {
                    let s = self.scale();
                    self.cam = [cam0[0] - (x - x0) / s, cam0[1] - (y - y0) / s];
                    return (true, None);
                }
                None => {
                    let hover = self.node_at(x, y);
                    let changed = hover != self.hover;
                    self.hover = hover;
                    return (changed, None);
                }
            }
        }
        if m.press && m.button == 0 {
            match self.node_at(x, y) {
                Some(i) => {
                    self.drag = Some(Drag::Node { i, start: (x, y), moved: false });
                    self.hover = Some(i);
                }
                None => {
                    self.take_camera();
                    self.drag = Some(Drag::Pan { start: (x, y), cam0: self.cam });
                }
            }
            return (true, None);
        }
        if !m.press
            && let Some(drag) = self.drag
        {
            let mut clicked = None;
            if let Drag::Node { i, moved, .. } = drag {
                if moved {
                    self.take_camera();
                    self.sim.unfix(i);
                    self.sim.alpha_target = 0.0;
                } else {
                    clicked = Some(self.keys[i].clone());
                }
                self.hover = self.node_at(x, y);
            }
            self.drag = None;
            return (true, clicked);
        }
        (false, None)
    }

    pub fn on_key(&mut self, key: &str) -> bool {
        match key {
            "f" => {
                self.auto_fit = true;
                self.cam_goal = None;
            }
            "l" => self.show_labels = !self.show_labels,
            "c" => self.color_groups = !self.color_groups,
            "r" => self.sim.reheat(0.8),
            "+" | "=" | "-" => {
                self.take_camera();
                let [cx, cy] = self.center;
                self.zoom_at(cx, cy, if key == "-" { 1.0 / 1.25 } else { 1.25 });
            }
            "up" | "down" | "left" | "right" => {
                self.take_camera();
                let step = 60.0 / self.zoom;
                let (dx, dy) = match key {
                    "up" => (0.0, -1.0),
                    "down" => (0.0, 1.0),
                    "left" => (-1.0, 0.0),
                    _ => (1.0, 0.0),
                };
                self.cam = [self.cam[0] + dx * step, self.cam[1] + dy * step];
            }
            _ => return false,
        }
        true
    }

    // --- animation -------------------------------------------------------------------------
    /// Advance physics and animations by dt seconds. Returns true while anything moves.
    pub fn update(&mut self, dt: f64) -> bool {
        self.now += dt;
        self.wake = false;
        let mut moving = false;
        self.compact();
        if self.edges_dirty {
            self.rebuild_edges();
        }
        if self.n() > 0 && self.sim.active() {
            // The dots keep clear of each other at the size they are drawn, with a small gap that grows with them.
            self.sim.radii = self.radius_w.iter().map(|r| (r + 0.75) * self.dot_size).collect();
            self.sim.step();
            moving = true;
        }

        let k = 1.0 - (-dt * 5.0).exp();
        if self.auto_fit {
            let (c, z) = self.fit_target();
            self.cam = [self.cam[0] + (c[0] - self.cam[0]) * k, self.cam[1] + (c[1] - self.cam[1]) * k];
            self.zoom *= (z / self.zoom).powf(k);
            let off = (c[0] - self.cam[0]).abs().max((c[1] - self.cam[1]).abs());
            if off * self.scale() > 0.5 || (z / self.zoom).ln().abs() > 0.003 {
                moving = true;
            }
        } else if let Some(goal) = self.cam_goal {
            self.cam = [self.cam[0] + (goal[0] - self.cam[0]) * k, self.cam[1] + (goal[1] - self.cam[1]) * k];
            let off = (goal[0] - self.cam[0]).abs().max((goal[1] - self.cam[1]).abs());
            if off * self.scale() < 0.5 {
                self.cam_goal = None;
            }
            moving = true;
        }

        let target: Vec<f64> = self.nbrs.iter().map(|nb| 2.0 + 1.6 * (nb.len() as f64).sqrt()).collect();
        moving |= approach(&mut self.radius_w, &target, dt, 8.0);

        let (focus, strength) = self.focus();
        let (mut hl_t, mut aw_t) = (vec![0.0; self.n()], vec![0.0; self.n()]);
        if let Some(f) = focus {
            aw_t[f] = 1.0;
            hl_t[f] = strength;
            for &j in &self.nbrs[f] {
                hl_t[j] = strength;
            }
        }
        moving |= approach(&mut self.hl, &hl_t, dt, 12.0);
        moving |= approach(&mut self.aw, &aw_t, dt, 12.0);
        let vis_t: Vec<f64> = self.keys.iter().map(|k| if self.occluded.contains(k) { 0.0 } else { 1.0 }).collect();
        moving |= approach(&mut self.label_vis, &vis_t, dt, 10.0);

        let (now, index) = (self.now, &self.index);
        self.ripples.retain(|r| now - r.t0 < RIPPLE && index.contains_key(&r.key));
        self.dead_edges.retain(|e| now - e.died < FADE);
        let newest = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if !self.ripples.is_empty()
            || !self.dead_edges.is_empty()
            || !self.dying.is_empty()
            || self.peek.as_ref().is_some_and(|p| self.index.contains_key(p))
            || now - newest(&self.born) < NODE_POP
            || now - newest(&self.e_born) < EDGE_GLOW
            || now - self.active_since < RIPPLE
        {
            moving = true;
        }
        moving
    }

    pub fn focus(&self) -> (Option<usize>, f64) {
        if let Some(h) = self.hover {
            return (Some(h), 1.0);
        }
        match self.active.as_ref().and_then(|a| self.index.get(a)) {
            Some(&i) => (Some(i), ACTIVE_STRENGTH),
            None => (None, 0.0),
        }
    }

    // --- drawing ---------------------------------------------------------------------------
    /// The current frame as straight-alpha RGBA, self.w x self.h.
    pub fn render(&mut self) -> &[u8] {
        if self.edges_dirty {
            self.rebuild_edges(); // sync() since the last update(), e.g. an export right after typing a link
        }
        let (mut f, label_nodes) = self.frame();
        self.place_labels(&mut f, &label_nodes);
        self.renderer.render(self.w, self.h, self.dpr, &f)
    }

    /// Keep labels inside the view, and fade out each label that collides with a more
    /// important one (`nodes`: the node and priority of every label in `f`).
    fn place_labels(&mut self, f: &mut Frame, nodes: &[(usize, f64)]) {
        let (pad, gap, w) = (4.0 * self.dpr, 2.0 * self.dpr, self.w as f64);
        let mut order: Vec<usize> = (0..f.labels.len()).collect();
        order.sort_by(|&a, &b| nodes[b].1.total_cmp(&nodes[a].1));
        // The title and HUD come first: a label doesn't cover them.
        let (h, dpr) = (self.h as f64, self.dpr);
        let mut placed: Vec<[f64; 4]> = (self.renderer.hud_layout(f, w, h, dpr).into_iter())
            .map(|(text, x, y, px, _)| {
                [x - gap, y - px * 0.8, x + self.renderer.text_width(text, px) + gap, y + px * 0.25]
            })
            .collect();
        self.occluded.clear();
        for k in order {
            let (node, priority) = nodes[k];
            let (text, cx, y, px, col) = &mut f.labels[k];
            let half = self.renderer.text_width(text, *px) / 2.0;
            if (0.0..=w).contains(cx) && half * 2.0 + 2.0 * pad <= w {
                *cx = cx.clamp(half + pad, w - half - pad); // a node near the edge keeps its whole label
            }
            let rect = [*cx - half - gap, *y - *px * 0.8, *cx + half + gap, *y + *px * 0.25];
            let hit = placed.iter().any(|p| p[0] < rect[2] && rect[0] < p[2] && p[1] < rect[3] && rect[1] < p[3]);
            if hit && priority.is_finite() {
                self.occluded.insert(self.keys[node].clone());
            } else {
                placed.push(rect);
            }
            col[3] *= if priority.is_finite() { self.label_vis[node] } else { 1.0 };
        }
        f.labels.retain(|l| l.4[3] >= 0.02 * 255.0);
    }

    /// The frame, and for each label its node and priority (infinite: never hidden).
    fn frame(&self) -> (Frame, Vec<(usize, f64)>) {
        let (now, dpr, n) = (self.now, self.dpr, self.n());
        let th = &self.theme;
        let (accent, edge, white) = (rgb_f(th.accent), rgb_f(th.graph_edge), rgb_f(th.graph_highlight));
        let mut f = Frame {
            title: "Graph view".into(),
            title_rgb: if self.focused { th.accent } else { th.graph_hud },
            hud_left: format!(
                "{} · {}",
                plural(self.keys.iter().filter(|k| !is_unresolved(k)).count(), "note"),
                plural(self.edges.len(), "link")
            ),
            ..Frame::default()
        };
        let (focus, _) = self.focus();
        if let Some(i) = focus {
            f.hud_right = format!("{}  ·  {}", self.names[i], plural(self.nbrs.get(i).map_or(0, Vec::len), "link"));
        }
        let mut label_nodes = vec![];
        if n == 0 {
            return (f, label_nodes);
        }

        let xy: Vec<Vec2> = self.sim.pos.iter().map(|&p| self.to_screen(p)).collect();
        let r = self.radii();
        let d = self.hl.iter().copied().fold(0.0, f64::max);
        let dim: Vec<f64> = self.hl.iter().map(|h| (1.0 - 0.82 * (d - h)).clamp(0.0, 1.0)).collect();
        let fade = self.fades(false);

        // --- edges ---------------------------------------------------------------------
        let base_w = dpr * self.zoom.clamp(0.6, 1.2);
        for (j, &(a, b)) in self.e.iter().enumerate() {
            let ew = self.aw[a].max(self.aw[b]);
            let born = self.e_born[j];
            let grow = ((now - born) / EDGE_GROW).clamp(0.0, 1.0);
            let glow = if self.e_glow[j] {
                (1.0 - (now - born - EDGE_GROW) / (EDGE_GLOW - EDGE_GROW)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let alpha = (1.0 - 0.82 * d * (1.0 - ew)) * fade[a].min(fade[b]);
            let mix = (ew * (0.45 + d).min(1.0)).clamp(0.0, 1.0);
            if grow >= 1.0 && glow <= 0.0 {
                // Quantised, so the renderer can batch edges into few paints.
                let rgb = mix3(edge, accent, mix);
                let q = |v: f64| (v / 4.0).round_ties_even() * 4.0;
                let col = [q(rgb[0]), q(rgb[1]), q(rgb[2]), q(alpha * 255.0)];
                let width = (base_w * (1.0 + 0.5 * mix) * 4.0).round_ties_even() / 4.0;
                f.edges.push(([xy[a][0], xy[a][1], xy[b][0], xy[b][1]], col, width));
                continue;
            }
            let (p0, p1) = if self.e_src_first[j] { (xy[a], xy[b]) } else { (xy[b], xy[a]) };
            let g = ease_out(grow);
            let tip = [p0[0] + (p1[0] - p0[0]) * g, p0[1] + (p1[1] - p0[1]) * g];
            let col = mix3(edge, accent, mix.max(glow));
            f.strokes.push((
                [p0[0], p0[1], tip[0], tip[1]],
                rgba(col, 255.0 * alpha.max(glow)),
                base_w * (1.0 + 0.8 * glow),
                glow,
            ));
            if g < 1.0 && self.e_glow[j] {
                f.dots.push((tip[0], tip[1], 2.6 * dpr, rgba(accent, 255.0), 1.0));
            }
        }
        for e in &self.dead_edges {
            let (Some(_), Some(_)) = (self.index.get(&e.a), self.index.get(&e.b)) else { continue };
            let p_src = xy[self.index[&e.src]];
            let p_dst = xy[self.index[if e.src == e.a { &e.b } else { &e.a }]];
            let u = ((now - e.died) / FADE).min(1.0);
            let k = ease_out(u);
            let tip = [p_dst[0] + (p_src[0] - p_dst[0]) * k, p_dst[1] + (p_src[1] - p_dst[1]) * k];
            let col = mix3(edge, accent, e.weight.max(0.5 * (1.0 - u)));
            f.strokes.push(([p_src[0], p_src[1], tip[0], tip[1]], rgba(col, 255.0 * (1.0 - u)), base_w, 0.0));
        }

        // --- nodes ---------------------------------------------------------------------
        let active = self.active.as_ref().and_then(|a| self.index.get(a)).copied();
        let node_rgb = rgb_f(th.graph_node);
        for i in 0..n {
            let base = if self.color_groups || is_unresolved(&self.keys[i]) { self.group_rgb[i] } else { node_rgb };
            let lift = (self.hl[i] - self.aw[i] * d).clamp(0.0, 1.0) / d.max(1e-6);
            let rgb = mix3(base, white, 0.45 * lift * d);
            let rgb = if Some(i) == active { accent } else { mix3(rgb, accent, self.aw[i]) };
            f.nodes_rgba.push(rgba(rgb, 255.0 * dim[i] * fade[i]));
        }
        f.nodes_xy = xy.clone();
        f.nodes_r = r.clone();
        let weight: Vec<f64> = (0..n).map(|i| self.hl[i] + self.aw[i] * 0.5).collect();
        f.order = (0..n).collect();
        f.order.sort_by(|&a, &b| weight[a].total_cmp(&weight[b])); // stable

        // --- rings, ripples, peek ------------------------------------------------------
        if let Some(a) = active {
            f.rings.push((xy[a][0], xy[a][1], r[a] + 3.2 * dpr, 1.4 * dpr, rgba(accent, 230.0), 0.0));
        }
        for rp in &self.ripples {
            let u = (now - rp.t0) / RIPPLE;
            if u < 0.0 {
                continue;
            }
            let Some(&i) = self.index.get(&rp.key) else { continue };
            let rr = r[i] + (4.0 + 30.0 * ease_out(u)) * dpr;
            f.rings.push((
                xy[i][0],
                xy[i][1],
                rr,
                (2.2 - 1.4 * u) * dpr,
                rgba(rp.rgb, 255.0 * rp.strength * (1.0 - u).powf(1.6)),
                0.0,
            ));
        }
        let peek = self.peek.as_ref().and_then(|p| self.index.get(p)).copied();
        if let Some(p) = peek {
            let pulse = 0.5 + 0.5 * ((now - self.peek_since) * 5.0).cos();
            let appear = ease_out(((now - self.peek_since) / 0.25).min(1.0));
            f.rings.push((
                xy[p][0],
                xy[p][1],
                r[p] + (5.0 + 2.0 * pulse) * dpr,
                1.6 * dpr,
                rgba(white, 255.0 * appear * (0.55 + 0.45 * pulse)),
                3.0 * dpr,
            ));
            if let Some(a) = active
                && a != p
            {
                f.strokes.push((
                    [xy[a][0], xy[a][1], xy[p][0], xy[p][1]],
                    rgba(accent, 200.0 * appear),
                    base_w * 1.8,
                    appear,
                ));
            }
        }

        // --- labels --------------------------------------------------------------------
        if self.show_labels {
            let zoom_a = 0.8 * ((self.zoom - 1.3) / 0.7).clamp(0.0, 1.0); // labels fade in when zoomed
            let font_px = 11.0 * dpr * self.zoom.sqrt().clamp(0.85, 1.5);
            let (label, label_focus) = (rgb_f(th.graph_label), rgb_f(th.graph_label_focus));
            for &i in &f.order {
                let new_glow = (1.0 - (now - self.born[i] - NODE_POP) / EDGE_GLOW).clamp(0.0, 1.0);
                let emph = if d > 0.01 { (self.hl[i] / d.max(1e-6)).clamp(0.0, 1.0) } else { 0.0 };
                let mut la = zoom_a + (1.0 - zoom_a) * emph.max(new_glow);
                la *= if emph > 0.0 { 1.0 } else { dim[i] } * fade[i];
                if Some(i) == peek {
                    la = 1.0;
                }
                if la < 0.02 {
                    continue;
                }
                let [x, y] = xy[i];
                if x < -400.0 || x > self.w as f64 + 400.0 || y < -50.0 || y > self.h as f64 + 50.0 {
                    continue;
                }
                let big = Some(i) == focus || Some(i) == peek;
                let size = font_px * if big { 1.2 } else { 1.0 };
                let mut col = if big { label_focus } else { label };
                if is_unresolved(&self.keys[i]) && !big {
                    col = [label[0] * 0.75, label[1] * 0.75, label[2] * 0.75];
                }
                f.labels.push((self.names[i].clone(), x, y + r[i] + size * 1.1, size, rgba(col, 255.0 * la)));
                // The open note, hover and peek always show; then the most visible, then the most lit.
                label_nodes.push((i, if big { f64::INFINITY } else { la + 0.25 * (self.hl[i] + self.aw[i]) }));
            }
        }
        (f, label_nodes)
    }

    #[cfg(test)]
    fn placed_labels(&mut self) -> Vec<(String, f64, f64)> {
        let (mut f, nodes) = self.frame();
        self.place_labels(&mut f, &nodes);
        f.labels.into_iter().map(|(s, cx, _, _, c)| (s, cx, c[3])).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> GraphView {
        GraphView::new(400, 300, 1.0, Arc::new(Theme::default()))
    }

    fn nodes(keys: &[(&str, &str)]) -> IndexMap<String, String> {
        keys.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn edges(pairs: &[(&str, &str)]) -> Edges {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn settle(g: &mut GraphView, seconds: f64) {
        for _ in 0..(seconds * 60.0) as usize {
            g.update(1.0 / 60.0);
        }
    }

    fn dist(a: Vec2, b: Vec2) -> f64 {
        (a[0] - b[0]).hypot(a[1] - b[1])
    }

    #[test]
    fn dot_size_scales_the_dots_and_where_a_click_finds_them() {
        let mut g = view();
        g.sync(&nodes(&[("a", "a"), ("b", "b")]), &edges(&[("a", "b")]), None);
        settle(&mut g, 2.0);
        let usual = g.radii();
        g.dot_size = 4.0;
        for (u, big) in usual.iter().zip(g.radii()) {
            assert!((big - 4.0 * u).abs() < 1e-9, "{big} vs {u}");
        }
        // A click just past where the usual dot (and its 4 px of slack) ends, on the side away
        // from the other dot, finds the dot only when it is bigger.
        let (a, b) = (g.index["a"], g.index["b"]);
        let (pa, pb) = (g.to_screen(g.sim.pos[a]), g.to_screen(g.sim.pos[b]));
        let len = (pa[0] - pb[0]).hypot(pa[1] - pb[1]);
        let away = [(pa[0] - pb[0]) / len, (pa[1] - pb[1]) / len];
        let off = usual[a] + 4.5;
        let click = [pa[0] + away[0] * off, pa[1] + away[1] * off];
        assert_eq!(g.node_at(click[0], click[1]), Some(a));
        g.dot_size = 1.0;
        assert_eq!(g.node_at(click[0], click[1]), None);
    }

    #[test]
    fn sync_adds_animates_and_removes() {
        let mut g = view();
        g.sync(&nodes(&[("a", "a"), ("b", "b")]), &edges(&[("a", "b")]), None);
        settle(&mut g, 1.0);
        assert_eq!((g.n(), g.edges.len()), (2, 1));

        g.sync(&nodes(&[("a", "a"), ("b", "b"), ("?c", "c")]), &edges(&[("a", "b"), ("a", "?c")]), Some("a"));
        assert_eq!((g.n(), g.edges.len()), (3, 2));
        let new = g.index["?c"];
        assert!(dist(g.sim.pos[new], g.sim.pos[g.index["a"]]) < 20.0); // spawned next to its source
        assert!(g.update(1.0 / 60.0)); // animating
        g.render();

        g.sync(&nodes(&[("a", "a"), ("b", "b")]), &edges(&[("a", "b")]), None);
        assert!(g.dead_edges.len() == 1 && g.dying.contains_key("?c"));
        g.render();
        settle(&mut g, FADE + 0.2);
        assert!(g.n() == 2 && g.dying.is_empty() && g.dead_edges.is_empty());
        g.render();
    }

    #[test]
    fn unresolved_node_becomes_real_in_place() {
        let mut g = view();
        g.sync(&nodes(&[("a", "a"), ("?idea", "Idea")]), &edges(&[("a", "?idea")]), None);
        settle(&mut g, 1.0);
        let i = g.index["?idea"];
        let pos = g.sim.pos[i];
        g.sync(&nodes(&[("a", "a"), ("Notes/Idea", "Idea")]), &edges(&[("a", "Notes/Idea")]), None);
        assert_eq!(g.index["Notes/Idea"], i);
        assert!(dist(g.sim.pos[i], pos) < 1e-9);
        assert!(g.dying.is_empty() && g.dead_edges.is_empty()); // morphed, not removed and re-added
    }

    #[test]
    fn hover_and_compaction_keep_indices_consistent() {
        let mut g = view();
        let all = nodes(&[("a", "a"), ("b", "b"), ("c", "c"), ("d", "d")]);
        g.sync(&all, &edges(&[("a", "b"), ("c", "d")]), None);
        settle(&mut g, 1.0);
        g.hover = Some(g.index["d"]);
        g.set_active(Some("c"));
        g.sync(&nodes(&[("a", "a"), ("c", "c"), ("d", "d")]), &edges(&[("c", "d")]), None);
        settle(&mut g, FADE + 0.2);
        assert_eq!(g.keys, ["a", "c", "d"]);
        assert_eq!(g.hover, Some(g.index["d"]));
        assert_eq!(g.focus(), (Some(g.index["d"]), 1.0));
    }

    #[test]
    fn click_opens_and_drag_does_not() {
        let mut g = view();
        g.sync(&nodes(&[("a", "a")]), &Edges::new(), None);
        settle(&mut g, 2.0);
        let [x, y] = g.to_screen(g.sim.pos[0]);
        let (x, y) = (x as i32, y as i32);
        g.on_mouse(Mouse::new(x, y, 0, true, false, 0));
        assert_eq!(g.on_mouse(Mouse::new(x, y, 0, false, false, 0)).1.as_deref(), Some("a"));
        g.on_mouse(Mouse::new(x, y, 0, true, false, 0));
        g.on_mouse(Mouse::new(x + 30, y, 0, true, true, 0));
        assert_eq!(g.on_mouse(Mouse::new(x + 30, y, 0, false, false, 0)).1, None);
    }

    #[test]
    fn keyboard_camera() {
        let mut g = view();
        g.sync(&nodes(&[("a", "a"), ("b", "b")]), &edges(&[("a", "b")]), None);
        settle(&mut g, 0.5);
        let (z, cam) = (g.zoom, g.cam);
        assert!(g.on_key("+") && g.zoom > z && !g.auto_fit);
        assert!(g.on_key("-") && g.on_key("right") && g.cam[0] > cam[0]);
        assert!(g.on_key("l") && !g.show_labels);
        assert!(g.on_key("c") && !g.color_groups);
        assert!(g.on_key("r") && g.sim.alpha >= 0.8);
        assert!(g.on_key("f") && g.auto_fit);
        assert!(!g.on_key("x"));
        g.render();
        assert!(g.cam.iter().all(|c| c.is_finite()));
    }

    #[test]
    fn colliding_labels_fade_the_less_important_one() {
        let mut g = view();
        g.sync(&nodes(&[("a", "First long label"), ("b", "Second long label")]), &Edges::new(), None);
        settle(&mut g, 0.5);
        (g.auto_fit, g.zoom, g.cam) = (false, 3.0, [0.0, 0.0]); // zoomed in: every label shows
        g.sim.fix(0, 0.0, 0.0);
        g.sim.fix(1, 1.0, 1.0); // on top of each other
        g.update(1.0 / 60.0);
        g.render();
        assert_eq!(g.occluded.len(), 1);
        for _ in 0..60 {
            g.update(1.0 / 60.0);
            g.render();
        }
        let labels = g.placed_labels();
        assert_eq!(labels.len(), 1, "{labels:?}"); // the hidden one faded out completely
        g.sim.fix(1, 0.0, 60.0); // moved apart: it comes back
        for _ in 0..60 {
            g.update(1.0 / 60.0);
            g.render();
        }
        assert_eq!(g.placed_labels().len(), 2);
    }

    #[test]
    fn labels_stay_inside_the_view() {
        let mut g = view();
        g.sync(&nodes(&[("a", "A label much wider than its node")]), &Edges::new(), None);
        settle(&mut g, 0.5);
        (g.auto_fit, g.zoom) = (false, 3.0);
        let [x, _] = g.to_screen(g.sim.pos[0]);
        g.cam[0] -= (g.w as f64 - 3.0 - x) / g.scale(); // the node 3 px from the right edge
        let (_, cx, _) = g.placed_labels().remove(0);
        let half = g.renderer.text_width("A label much wider than its node", 11.0 * 1.5) / 2.0;
        assert!(cx + half <= g.w as f64, "label runs off the right edge: {cx} + {half}");
    }

    #[test]
    fn transparent_graph_is_straight_alpha() {
        let mut g = GraphView::new(200, 150, 1.0, Arc::new(Theme::default()));
        g.sync(&nodes(&[("a", "A"), ("b", "B")]), &edges(&[("a", "b")]), None);
        settle(&mut g, 2.0);
        let opaque = g.render().to_vec();
        assert!(opaque.chunks(4).all(|p| p[3] == 255));

        g.set_theme(Arc::new(Theme { transparent: true, ..Theme::default() }));
        let rgba = g.render().to_vec();
        assert_eq!(rgba[3], 0);
        assert!(rgba.chunks(4).any(|p| p[3] == 255));
        // Straight alpha: an anti-aliased node edge keeps its colour instead of being darkened.
        let max_rgb = |pred: &dyn Fn(u8) -> bool| {
            rgba.chunks(4).filter(|p| pred(p[3])).map(|p| p[0].max(p[1]).max(p[2])).max().unwrap_or(0)
        };
        let edge = max_rgb(&|a| a > 30 && a < 200);
        let solid = max_rgb(&|a| a == 255);
        assert!(edge as f64 >= 0.8 * solid as f64, "{edge} vs {solid}");
    }
}
