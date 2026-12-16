//! Mock vault: a fake Obsidian-like note graph (films, people, books, notes, daily notes, orphans).

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::pyrandom::PyRandom;

pub struct Graph {
    pub names: Vec<String>,
    pub kinds: Vec<&'static str>,
    /// undirected, unique, a < b, sorted
    pub edges: Vec<(usize, usize)>,
}

#[derive(Default)]
struct Builder {
    index: HashMap<String, usize>,
    names: Vec<String>,
    kinds: Vec<&'static str>,
    edges: BTreeSet<(usize, usize)>,
    /// insertion order of `edges`, which the stress-test notes sample from
    edge_order: Vec<(usize, usize)>,
}

impl Builder {
    fn node(&mut self, name: &str, kind: &'static str) -> usize {
        if let Some(&i) = self.index.get(name) {
            return i;
        }
        let i = self.names.len();
        self.index.insert(name.to_string(), i);
        self.names.push(name.to_string());
        self.kinds.push(kind);
        i
    }

    fn link(&mut self, a: usize, b: usize) {
        if a != b && self.edges.insert((a.min(b), a.max(b))) {
            self.edge_order.push((a.min(b), a.max(b)));
        }
    }
}

const ADJ: &[&str] = &[
    "Hollow", "Silent", "Crimson", "Northern", "Paper", "Glass", "Quiet", "Burning", "Distant", "Salt", "Iron",
    "Velvet", "Winter", "Lost", "Last", "Bright", "Sunken", "Pale", "Wild", "Little",
];
const NOUN: &[&str] = &[
    "Orchard",
    "Harbor",
    "Lantern",
    "Garden",
    "Archive",
    "Meridian",
    "Tide",
    "Cathedral",
    "Mirror",
    "Signal",
    "Lighthouse",
    "Forest",
    "Engine",
    "Atlas",
    "Hour",
    "Kingdom",
    "River",
    "Station",
    "Choir",
    "Window",
];
const FIRST: &[&str] = &[
    "Mara", "Elias", "Ines", "Tobin", "Sana", "Oskar", "Leni", "Rafe", "Ada", "Jonas", "Noor", "Felix", "Ivy",
    "Matteo", "Hana", "Bruno", "Clea", "Dario", "Esme", "Kai",
];
const LAST: &[&str] = &[
    "Vale",
    "Okafor",
    "Lindqvist",
    "Moreau",
    "Castell",
    "Brandt",
    "Ishikawa",
    "Novak",
    "Reyes",
    "Hartley",
    "Quinn",
    "Duval",
    "Sorensen",
    "Albescu",
    "Petrov",
    "Whitlock",
];
const FILM_GENRES: &[&str] = &[
    "Folk horror",
    "Psychological horror",
    "Gothic horror",
    "Slow burn",
    "Locked room mystery",
    "Neo-noir",
    "Coming of age",
];
const BOOK_GENRES: &[&str] =
    &["Psychological thriller", "Unreliable narrator", "Commuter fiction", "Domestic suspense"];
const STUDIOS: &[&str] = &["Lowlight Pictures", "Studio Nine"];
const NOTES: &[&str] = &[
    "Hierarchy is a promise about what matters",
    "Affordances hint at what is possible",
    "Heuristics are guardrails, not laws",
    "Accessibility is a baseline",
    "Links are relationships, folders are boxes",
    "Research beats guessing",
    "Designers should build their own tools",
    "Local models keep notes private",
    "Atomic notes are overrated",
    "Linking is the whole point",
    "Daily notes as an inbox",
    "Tool hopping is procrastination",
    "The collector's trap",
    "Write to think",
];
const TAGS: &[&str] = &["#ux", "#pkm", "#tools"];
const PROJECTS: &[&str] = &["Garden redesign", "Vault cleanup", "Reading challenge", "Home server", "Film log"];
const ORPHAN_MISC: &[&str] = &[
    "Inbox",
    "Shelf A",
    "Untitled",
    "Untitled 1",
    "Pasted image 20250112",
    "Clipping 2024-10-14",
    "Grocery list",
    "Wifi password",
    "Recommended by friend",
    "Isolated location",
];

fn unique(
    rng: &mut PyRandom,
    make: impl Fn(&mut PyRandom) -> String,
    count: usize,
    taken: &mut HashSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    while out.len() < count {
        let s = make(rng);
        if taken.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

/// Build a themed fake vault. `extra` adds random notes (preferential attachment) for stress tests.
pub fn mock_vault(seed: u32, extra: usize) -> Graph {
    let mut rng = PyRandom::new(seed);
    let mut b = Builder::default();
    let mut taken = HashSet::new();

    let hub = b.node("by-area", "hub");
    let area_names = ["Movies", "Books", "Notes", "People", "Projects", "Journal"];
    let areas: HashMap<&str, usize> = area_names.iter().map(|&k| (k, b.node(k, "area"))).collect();
    for k in area_names {
        b.link(hub, areas[k]);
    }

    let people = unique(&mut rng, |r| format!("{} {}", r.choice(FIRST), r.choice(LAST)), 30, &mut taken);
    let (directors, actors, authors) = (&people[..6], &people[6..24], &people[24..]);

    let mut films = vec![];
    let genres: Vec<usize> = FILM_GENRES.iter().map(|g| b.node(g, "genre")).collect();
    let studios: Vec<usize> = STUDIOS.iter().map(|s| b.node(s, "genre")).collect();
    let titles = unique(&mut rng, |r| format!("The {} {}", r.choice(ADJ), r.choice(NOUN)), 18, &mut taken);
    for title in &titles {
        let f = b.node(title, "film");
        films.push(f);
        b.link(f, areas["Movies"]);
        let d = rng.choice(directors).clone();
        let d = b.node(&d, "person");
        b.link(f, d);
        let k = rng.randint(2, 4);
        for a in rng.sample(actors, k) {
            let a = b.node(&a, "person");
            b.link(f, a);
        }
        let k = rng.randint(1, 2);
        for g in rng.sample(&genres, k) {
            b.link(f, g);
        }
        if rng.random() < 0.5 {
            let s = *rng.choice(&studios);
            b.link(f, s);
        }
        if rng.random() < 0.25 {
            b.link(f, hub);
        }
    }
    for p in directors.iter().chain(actors) {
        if let Some(&i) = b.index.get(p)
            && rng.random() < 0.25
        {
            b.link(i, areas["People"]);
        }
    }

    let mut books = vec![];
    let bgenres: Vec<usize> = BOOK_GENRES.iter().map(|g| b.node(g, "genre")).collect();
    let prefixes = ["A", "Into the", "Under the", "After the"];
    let titles =
        unique(&mut rng, |r| format!("{} {} {}", r.choice(&prefixes), r.choice(ADJ), r.choice(NOUN)), 9, &mut taken);
    for title in &titles {
        let k = b.node(title, "book");
        books.push(k);
        b.link(k, areas["Books"]);
        let a = rng.choice(authors).clone();
        let a = b.node(&a, "person");
        b.link(k, a);
        let n = rng.randint(1, 2);
        for g in rng.sample(&bgenres, n) {
            b.link(k, g);
        }
    }

    let notes: Vec<usize> = NOTES.iter().map(|t| b.node(t, "note")).collect();
    let tags: Vec<usize> = TAGS.iter().map(|t| b.node(t, "tag")).collect();
    for &n in &notes {
        b.link(n, areas["Notes"]);
        let t = *rng.choice(&tags);
        b.link(n, t);
        let k = rng.randint(1, 3);
        for m in rng.sample(&notes, k) {
            b.link(n, m);
        }
    }

    let projects: Vec<usize> = PROJECTS.iter().map(|p| b.node(p, "project")).collect();
    for &p in &projects {
        b.link(p, areas["Projects"]);
        let k = rng.randint(1, 2);
        for m in rng.sample(&notes, k) {
            b.link(p, m);
        }
    }

    let linkable: Vec<usize> = films.iter().chain(&books).chain(&notes).chain(&projects).copied().collect();
    let days: Vec<usize> = (1..31).collect();
    let mut days = rng.sample(&days, 16);
    days.sort();
    for day in days {
        let d = b.node(&format!("2026-07-{day:02}"), "daily");
        b.link(d, areas["Journal"]);
        let k = rng.randint(1, 3);
        for m in rng.sample(&linkable, k) {
            b.link(d, m);
        }
    }

    for name in ORPHAN_MISC {
        b.node(name, "orphan");
    }
    for _ in 0..18 {
        let slug = format!("the-{}-{}", rng.choice(ADJ), rng.choice(NOUN)).to_lowercase();
        b.node(&slug, "orphan");
    }

    // Optional stress-test notes, attached preferentially to well-linked nodes.
    // Picking a random edge endpoint selects nodes proportionally to their degree.
    // (Python iterated its edge *set* here, in hash order; insertion order is deterministic.)
    let mut endpoints: Vec<usize> = b.edge_order.iter().flat_map(|&(x, y)| [x, y]).collect();
    for i in 0..extra {
        let k = b.node(&format!("note-{i:04}"), "note");
        let links = *rng.choice(&[0, 1, 1, 2, 2, 3]);
        for _ in 0..links {
            let other = if rng.random() < 0.8 { *rng.choice(&endpoints) } else { rng.randbelow(b.names.len()) };
            if other != k {
                b.link(k, other);
                endpoints.extend([k, other]);
            }
        }
    }

    Graph { names: b.names, kinds: b.kinds, edges: b.edges.into_iter().collect() }
}
