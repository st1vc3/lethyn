"""Mock vault: a fake Obsidian-like note graph (films, people, books, notes, daily notes, orphans)."""

from __future__ import annotations

import random
from collections.abc import Callable
from dataclasses import dataclass, field

import numpy as np


@dataclass
class Graph:
    names: list[str]
    kinds: list[str]
    edges: np.ndarray  # (E, 2) int, undirected, unique, a < b
    degree: np.ndarray = field(init=False)
    neighbors: list[frozenset[int]] = field(init=False)

    def __post_init__(self) -> None:
        n = len(self.names)
        self.edges = np.asarray(self.edges, dtype=np.intp).reshape(-1, 2)
        self.degree = np.bincount(self.edges.ravel(), minlength=n)
        nb: list[set[int]] = [set() for _ in range(n)]
        for a, b in self.edges.tolist():
            nb[a].add(b)
            nb[b].add(a)
        self.neighbors = [frozenset(s) for s in nb]

    @property
    def n(self) -> int:
        return len(self.names)


class _Builder:
    def __init__(self) -> None:
        self.index: dict[str, int] = {}
        self.names: list[str] = []
        self.kinds: list[str] = []
        self.edges: set[tuple[int, int]] = set()

    def node(self, name: str, kind: str) -> int:
        if name not in self.index:
            self.index[name] = len(self.names)
            self.names.append(name)
            self.kinds.append(kind)
        return self.index[name]

    def link(self, a: int, b: int) -> None:
        if a != b:
            self.edges.add((min(a, b), max(a, b)))

    def build(self) -> Graph:
        return Graph(self.names, self.kinds, np.array(sorted(self.edges)))


ADJ = ["Hollow", "Silent", "Crimson", "Northern", "Paper", "Glass", "Quiet", "Burning", "Distant",
       "Salt", "Iron", "Velvet", "Winter", "Lost", "Last", "Bright", "Sunken", "Pale", "Wild", "Little"]
NOUN = ["Orchard", "Harbor", "Lantern", "Garden", "Archive", "Meridian", "Tide", "Cathedral", "Mirror",
        "Signal", "Lighthouse", "Forest", "Engine", "Atlas", "Hour", "Kingdom", "River", "Station",
        "Choir", "Window"]
FIRST = ["Mara", "Elias", "Ines", "Tobin", "Sana", "Oskar", "Leni", "Rafe", "Ada", "Jonas", "Noor",
         "Felix", "Ivy", "Matteo", "Hana", "Bruno", "Clea", "Dario", "Esme", "Kai"]
LAST = ["Vale", "Okafor", "Lindqvist", "Moreau", "Castell", "Brandt", "Ishikawa", "Novak", "Reyes",
        "Hartley", "Quinn", "Duval", "Sorensen", "Albescu", "Petrov", "Whitlock"]
FILM_GENRES = ["Folk horror", "Psychological horror", "Gothic horror", "Slow burn",
               "Locked room mystery", "Neo-noir", "Coming of age"]
BOOK_GENRES = ["Psychological thriller", "Unreliable narrator", "Commuter fiction", "Domestic suspense"]
STUDIOS = ["Lowlight Pictures", "Studio Nine"]
NOTES = [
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
]
TAGS = ["#ux", "#pkm", "#tools"]
PROJECTS = ["Garden redesign", "Vault cleanup", "Reading challenge", "Home server", "Film log"]
ORPHAN_MISC = ["Inbox", "Shelf A", "Untitled", "Untitled 1", "Pasted image 20250112", "Clipping 2024-10-14",
               "Grocery list", "Wifi password", "Recommended by friend", "Isolated location"]


def _unique(rng: random.Random, make: Callable[[], str], count: int, taken: set[str]) -> list[str]:
    out: list[str] = []
    while len(out) < count:
        s = make()
        if s not in taken:
            taken.add(s)
            out.append(s)
    return out


def mock_vault(seed: int = 7, extra: int = 0) -> Graph:
    """Build a themed fake vault. `extra` adds random notes (preferential attachment) for stress tests."""
    rng = random.Random(seed)
    b = _Builder()
    taken: set[str] = set()

    hub = b.node("by-area", "hub")
    areas = {k: b.node(k, "area") for k in ["Movies", "Books", "Notes", "People", "Projects", "Journal"]}
    for a in areas.values():
        b.link(hub, a)

    people = _unique(rng, lambda: f"{rng.choice(FIRST)} {rng.choice(LAST)}", 30, taken)
    directors, actors, authors = people[:6], people[6:24], people[24:]

    films = []
    genres = [b.node(g, "genre") for g in FILM_GENRES]
    studios = [b.node(s, "genre") for s in STUDIOS]
    for title in _unique(rng, lambda: f"The {rng.choice(ADJ)} {rng.choice(NOUN)}", 18, taken):
        f = b.node(title, "film")
        films.append(f)
        b.link(f, areas["Movies"])
        b.link(f, b.node(rng.choice(directors), "person"))
        for a in rng.sample(actors, rng.randint(2, 4)):
            b.link(f, b.node(a, "person"))
        for g in rng.sample(genres, rng.randint(1, 2)):
            b.link(f, g)
        if rng.random() < 0.5:
            b.link(f, rng.choice(studios))
        if rng.random() < 0.25:
            b.link(f, hub)
    for p in directors + actors:
        if p in b.index and rng.random() < 0.25:
            b.link(b.index[p], areas["People"])

    books = []
    bgenres = [b.node(g, "genre") for g in BOOK_GENRES]
    prefixes = ["A", "Into the", "Under the", "After the"]
    for title in _unique(rng, lambda: f"{rng.choice(prefixes)} {rng.choice(ADJ)} {rng.choice(NOUN)}", 9, taken):
        k = b.node(title, "book")
        books.append(k)
        b.link(k, areas["Books"])
        b.link(k, b.node(rng.choice(authors), "person"))
        for g in rng.sample(bgenres, rng.randint(1, 2)):
            b.link(k, g)

    notes = [b.node(t, "note") for t in NOTES]
    tags = [b.node(t, "tag") for t in TAGS]
    for n in notes:
        b.link(n, areas["Notes"])
        b.link(n, rng.choice(tags))
        for m in rng.sample(notes, rng.randint(1, 3)):
            b.link(n, m)

    projects = [b.node(p, "project") for p in PROJECTS]
    for p in projects:
        b.link(p, areas["Projects"])
        for m in rng.sample(notes, rng.randint(1, 2)):
            b.link(p, m)

    linkable = films + books + notes + projects
    for day in sorted(rng.sample(range(1, 31), 16)):
        d = b.node(f"2026-07-{day:02d}", "daily")
        b.link(d, areas["Journal"])
        for m in rng.sample(linkable, rng.randint(1, 3)):
            b.link(d, m)

    for name in ORPHAN_MISC:
        b.node(name, "orphan")
    for _ in range(18):
        slug = f"the-{rng.choice(ADJ)}-{rng.choice(NOUN)}".lower()
        b.node(slug, "orphan")

    # Optional stress-test notes, attached preferentially to well-linked nodes.
    # Picking a random edge endpoint selects nodes proportionally to their degree.
    endpoints: list[int] = [x for e in b.edges for x in e]
    for i in range(extra):
        k = b.node(f"note-{i:04d}", "note")
        for _ in range(rng.choice([0, 1, 1, 2, 2, 3])):
            other = rng.choice(endpoints) if rng.random() < 0.8 else rng.randrange(len(b.names))
            if other != k:
                b.link(k, other)
                endpoints += [k, other]

    return b.build()
