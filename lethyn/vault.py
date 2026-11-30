"""Vault: a folder of Markdown notes, their [[wikilinks]], and the link graph between them.

Notes are identified by their path relative to the vault, without the `.md` suffix
("Movies/The Hollow Orchard"). Links resolve the way Obsidian resolves them: by file name,
or by path suffix when the link contains a slash. Targets that match no note are
"unresolved" and still show up in the graph, like Obsidian's grey ghost nodes.
"""

from __future__ import annotations

import os
import re
from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import unquote

_FENCE = re.compile(r"^(\s*)(```|~~~).*?^\1\2[^\n]*$", re.M | re.S)
_INLINE_CODE = re.compile(r"`[^`\n]*`")
WIKILINK = re.compile(r"!?\[\[([^\[\]|#^\n]*)([#^][^\[\]|\n]*)?(\|[^\[\]\n]*)?\]\]")
_MDLINK = re.compile(r"\[[^\]\n]*\]\(([^)\s]+\.md)\)")
_BAD_NAME = re.compile(r'[\\/:*?"<>|#^\[\]]')


def link_targets(text: str) -> list[str]:
    """Link targets in order of appearance, ignoring code blocks and inline code."""
    text = _INLINE_CODE.sub("", _FENCE.sub("", text))
    found: list[tuple[int, str]] = [(m.start(), m[1].strip()) for m in WIKILINK.finditer(text)]
    found += [(m.start(), unquote(m[1])[:-3]) for m in _MDLINK.finditer(text) if "://" not in m[1]]
    return [t for _, t in sorted(found) if t]


def safe_name(name: str) -> str:
    """A note name that is also a valid file name and wikilink target."""
    return _BAD_NAME.sub("", name).strip().strip(".") or "Untitled"


@dataclass
class Note:
    id: str  # relative path without .md, "/" separated
    text: str
    mtime: float = 0.0
    links: list[str] = field(default_factory=list)  # raw link targets

    @property
    def name(self) -> str:
        return self.id.rsplit("/", 1)[-1]

    @property
    def folder(self) -> str:
        return self.id.rsplit("/", 1)[0] if "/" in self.id else ""


UNRESOLVED = "?"  # prefix of graph keys for link targets that match no note


class Vault:
    def __init__(self, root: Path) -> None:
        self.root = root.expanduser().resolve()
        self.notes: dict[str, Note] = {}
        self._by_name: dict[str, list[str]] = {}
        self.scan()

    # --- disk ----------------------------------------------------------------------------
    def path(self, note_id: str) -> Path:
        return self.root / f"{note_id}.md"

    def _walk(self) -> dict[str, float]:
        found: dict[str, float] = {}
        stack = [self.root]
        while stack:
            with os.scandir(stack.pop()) as it:
                for e in it:
                    if e.name.startswith("."):
                        continue  # .obsidian, .trash, .git
                    if e.is_dir(follow_symlinks=False):
                        stack.append(Path(e.path))
                    elif e.name.endswith(".md") and e.is_file():
                        rel = Path(e.path).relative_to(self.root).as_posix()[:-3]
                        found[rel] = e.stat().st_mtime
        return found

    def scan(self) -> set[str]:
        """Sync with the disk. Returns ids of notes that were added, removed or changed."""
        found = self._walk()
        changed = set(self.notes) - set(found)
        for nid in changed:
            del self.notes[nid]
        for nid, mtime in found.items():
            note = self.notes.get(nid)
            if note is None or note.mtime != mtime:
                try:
                    text = self.path(nid).read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
                self.notes[nid] = Note(nid, text, mtime, link_targets(text))
                changed.add(nid)
        if changed:
            self._index()
        return changed

    def save(self, note_id: str, text: str) -> None:
        path = self.path(note_id)
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_name(f".{path.name}.tmp")
        tmp.write_text(text, encoding="utf-8")
        os.replace(tmp, path)
        self.set_text(note_id, text)
        self.notes[note_id].mtime = path.stat().st_mtime

    def create(self, name: str, folder: str = "") -> str:
        """Create an empty note (or return the existing one) and return its id."""
        name = safe_name(name)
        if (existing := self.resolve(name)) and "/" not in name:
            return existing
        nid = f"{folder}/{name}" if folder else name
        if nid not in self.notes:
            self.save(nid, "")
        return nid

    # --- in-memory -----------------------------------------------------------------------
    def set_text(self, note_id: str, text: str) -> bool:
        """Update a note's text (e.g. from the editor). Returns True if its links changed."""
        note = self.notes.get(note_id)
        if note is None:
            self.notes[note_id] = note = Note(note_id, "")
            self._index()
        note.text = text
        links = link_targets(text)
        if links == note.links:
            return False
        note.links = links
        return True

    def _index(self) -> None:
        self._by_name.clear()
        for nid in sorted(self.notes, key=lambda s: (s.count("/"), s.lower())):
            self._by_name.setdefault(self.notes[nid].name.lower(), []).append(nid)

    def resolve(self, target: str) -> str | None:
        """The note a link target points to, or None when it is unresolved."""
        t = target.strip().removesuffix(".md").lower()
        if "/" not in t:
            hits = self._by_name.get(t)
            return hits[0] if hits else None
        name = t.rsplit("/", 1)[-1]
        for nid in self._by_name.get(name, ()):
            low = nid.lower()
            if low == t or low.endswith("/" + t):
                return nid
        return None

    def graph(self) -> tuple[dict[str, str], set[tuple[str, str]]]:
        """Node keys -> display names, and directed (source, target) edges between keys."""
        nodes = {nid: n.name for nid, n in self.notes.items()}
        edges: set[tuple[str, str]] = set()
        for nid, note in self.notes.items():
            for target in note.links:
                key = self.resolve(target)
                if key is None:
                    key = UNRESOLVED + target.lower()
                    nodes.setdefault(key, target.rsplit("/", 1)[-1])
                if key != nid:
                    edges.add((nid, key))
        return nodes, edges

    def backlinks(self, note_id: str) -> list[str]:
        return sorted(
            nid for nid, n in self.notes.items()
            if nid != note_id and any(self.resolve(t) == note_id for t in n.links)
        )

    def search(self, query: str, limit: int = 50) -> list[str]:
        """Note ids ranked by a simple fuzzy match on the name (then the path)."""
        q = query.lower().strip()
        if not q:
            return sorted(self.notes, key=lambda i: -self.notes[i].mtime)[:limit]
        scored = []
        for nid, note in self.notes.items():
            s = fuzzy_score(q, note.name.lower())
            if s is None:
                s = fuzzy_score(q, nid.lower())
                s = None if s is None else s - 50
            if s is not None:
                scored.append((-s, len(nid), nid))
        return [nid for *_, nid in sorted(scored)[:limit]]


def fuzzy_score(query: str, text: str) -> int | None:
    """Subsequence match score (higher is better), or None when `query` is not a subsequence."""
    if not query:
        return 0
    if text.startswith(query):
        return 1000 - len(text)
    if (i := text.find(query)) >= 0:
        bonus = 200 if i == 0 or not text[i - 1].isalnum() else 0
        return 600 + bonus - i - len(text)
    # Initials-style match ("cg" -> "Crimson Garden"): each character must continue the
    # previous match or start a word. Letters scattered inside words don't count; they made
    # "dune" match "Domestic suspense" and stole the link to a note that didn't exist yet.
    score, pos, prev = 0, 0, -2
    for ch in query:
        i = pos
        while (i := text.find(ch, i)) >= 0 and not (i == prev + 1 or i == 0 or not text[i - 1].isalnum()):
            i += 1
        if i < 0:
            return None
        score += 10 if i == prev + 1 else 8
        score -= i - pos
        prev, pos = i, i + 1
    return score - len(text)


# --- demo vault ---------------------------------------------------------------------------

_FOLDERS = {"hub": "", "area": "", "film": "Movies", "person": "People", "genre": "Genres",
            "book": "Books", "note": "Notes", "tag": "Notes", "project": "Projects",
            "daily": "Journal", "orphan": "Inbox"}
_BLURBS = {
    "film": "Watched it twice. The second time the ending landed differently.",
    "person": "Keeps showing up in things I like.",
    "genre": "A loose bucket, more of a mood than a category.",
    "book": "Read on the train. Dog-eared about half the pages.",
    "note": "Small idea, worth keeping close to the others.",
    "tag": "Index note that collects related ideas.",
    "project": "Ongoing. Next step is written below.",
    "daily": "What happened today, and what I touched.",
    "area": "Map of content for this part of the vault.",
    "hub": "Start here. Everything branches out from these areas.",
    "orphan": "",
}


def write_demo_vault(root: Path, seed: int = 7, extra: int = 0) -> None:
    """Materialise the mocked graph as real Markdown files with [[wikilinks]]."""
    from .mock import mock_vault

    g = mock_vault(seed, extra)
    names = [safe_name(n) for n in g.names]
    out: list[list[int]] = [[] for _ in range(g.n)]
    for a, b in g.edges.tolist():
        # Maps of content link down to what they collect; everything else links to earlier notes
        # (films -> people and genres, dailies -> what they mention).
        if g.kinds[a] == "hub" and g.kinds[b] == "area":
            out[a].append(b)
        else:
            out[b].append(a)
    root.mkdir(parents=True, exist_ok=True)
    for i, name in enumerate(names):
        kind = g.kinds[i]
        folder = _FOLDERS.get(kind, "")
        lines = [f"# {name}", ""]
        if _BLURBS.get(kind):
            lines += [_BLURBS[kind], ""]
        if out[i]:
            lines += ["## Links", ""] + [f"- [[{names[j]}]]" for j in out[i]] + [""]
        path = root / folder / f"{name}.md"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines), encoding="utf-8")
    hub = root / f"{names[0]}.md"
    os.utime(hub)  # the hub is the "most recently edited" note, so the app opens there
