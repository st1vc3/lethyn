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
from typing import NamedTuple
from urllib.parse import quote, unquote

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


class Stamp(NamedTuple):
    """What a note's file looked like. Any difference means it changed: the modification time
    alone misses a write within the file system's clock tick (milliseconds on Linux), the size
    and inode catch nearly all of those, including editors that save by replacing the file."""

    mtime: float = 0.0
    size: int = 0
    ino: int = 0

    @staticmethod
    def of(st: os.stat_result) -> Stamp:
        return Stamp(st.st_mtime, st.st_size, st.st_ino)


@dataclass
class Note:
    id: str  # relative path without .md, "/" separated
    text: str
    stamp: Stamp = Stamp()  # the file as last read or written
    links: list[str] = field(default_factory=list)  # raw link targets

    @property
    def name(self) -> str:
        return self.id.rsplit("/", 1)[-1]

    @property
    def folder(self) -> str:
        return self.id.rsplit("/", 1)[0] if "/" in self.id else ""


UNRESOLVED = "?"  # prefix of graph keys for link targets that match no note


def clean_path(text: str) -> str | None:
    """A typed path ("Ideas/New one") as a safe note or folder id, or None when nothing is left."""
    parts = [safe_name(p) for p in text.split("/") if p.strip().strip(".")]
    return "/".join(parts) or None


def parent_of(nid: str) -> str:
    """The parent folder of a note or folder id ("" at the top level)."""
    return nid.rsplit("/", 1)[0] if "/" in nid else ""


def _join(folder: str, name: str) -> str:
    return f"{folder}/{name}" if folder else name


def _resolve_in(by_name: dict[str, list[str]], target: str) -> str | None:
    """The note a link target points to in `by_name`, or None when it is unresolved."""
    t = target.strip().removesuffix(".md").lower()
    if "/" not in t:
        hits = by_name.get(t)
        return hits[0] if hits else None
    name = t.rsplit("/", 1)[-1]
    for nid in by_name.get(name, ()):
        low = nid.lower()
        if low == t or low.endswith("/" + t):
            return nid
    return None


def _code_ranges(text: str) -> list[tuple[int, int]]:
    """Where fenced code blocks and inline code are: links there are not links."""
    return [m.span() for m in _FENCE.finditer(text)] + [m.span() for m in _INLINE_CODE.finditer(text)]


def _rewrite_links(text: str, old: dict[str, list[str]], moved: dict[str, str], vault: Vault) -> str:
    """`text` with every link to a moved note pointing at its new id. `old` resolves links as they
    were before the move; `vault` (after the move) decides whether a bare name is still unique."""
    code = _code_ranges(text)
    edits: list[tuple[int, int, str]] = []
    for m in WIKILINK.finditer(text):
        raw = m[1]
        target = raw.strip()
        if not target or any(a <= m.start(1) < b for a, b in code):
            continue
        new = moved.get(_resolve_in(old, target) or "")
        if new is None:
            continue
        name = new.rsplit("/", 1)[-1]
        replacement = new if "/" in target or vault.resolve(name) != new else name
        start = m.start(1) + len(raw) - len(raw.lstrip())
        edits.append((start, start + len(target), replacement))
    for m in _MDLINK.finditer(text):
        if "://" in m[1] or any(a <= m.start(1) < b for a, b in code):
            continue
        new = moved.get(_resolve_in(old, unquote(m[1])[:-3]) or "")
        if new is not None:
            edits.append((m.start(1), m.end(1), quote(f"{new}.md", safe="/")))
    for a, b, r in sorted(edits, reverse=True):
        text = text[:a] + r + text[b:]
    return text


class Vault:
    def __init__(self, root: Path) -> None:
        self.root = root.expanduser().resolve()
        self.notes: dict[str, Note] = {}
        self.folders: set[str] = set()  # every folder, empty or not ("Movies", "Movies/Old")
        self._by_name: dict[str, list[str]] = {}
        self.scan()

    # --- disk ----------------------------------------------------------------------------
    def path(self, note_id: str) -> Path:
        return self.root / f"{note_id}.md"

    def _walk(self) -> tuple[dict[str, Stamp], set[str]]:
        """Notes (id -> file stamp) and folders on disk."""
        found: dict[str, Stamp] = {}
        folders: set[str] = set()
        stack = [self.root]
        while stack:
            try:
                it = os.scandir(stack.pop())
            except OSError:
                continue
            with it:
                for e in it:
                    if e.name.startswith("."):
                        continue  # .obsidian, .trash, .git
                    if e.is_dir(follow_symlinks=False):
                        folders.add(Path(e.path).relative_to(self.root).as_posix())
                        stack.append(Path(e.path))
                    elif e.name.endswith(".md") and e.is_file():
                        try:
                            st = e.stat()
                        except OSError:
                            continue  # deleted since the listing
                        found[Path(e.path).relative_to(self.root).as_posix()[:-3]] = Stamp.of(st)
        return found, folders

    def scan(self) -> set[str]:
        """Sync with the disk. Returns ids of notes that were added, removed or changed."""
        found, self.folders = self._walk()
        changed = set(self.notes) - set(found)
        for nid in changed:
            del self.notes[nid]
        for nid, stamp in found.items():
            note = self.notes.get(nid)
            if note is None or note.stamp != stamp:
                try:
                    text = self.path(nid).read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
                self.notes[nid] = Note(nid, text, stamp, link_targets(text))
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
        self.notes[note_id].stamp = Stamp.of(path.stat())

    def create(self, name: str, folder: str = "") -> str:
        """Create an empty note (or return the existing one) and return its id."""
        name = safe_name(name)
        if (existing := self.resolve(name)) and "/" not in name:
            return existing
        nid = f"{folder}/{name}" if folder else name
        if nid not in self.notes:
            self.save(nid, "")
        return nid

    # --- files and folders ---------------------------------------------------------------
    def _add_folders_of(self, nid: str) -> None:
        folder = parent_of(nid)
        while folder:
            self.folders.add(folder)
            folder = parent_of(folder)

    def _taken(self, nid: str, unless: str = "") -> bool:
        """Case-insensitively: on macOS "Idea" and "idea" are the same file."""
        low = nid.lower()
        return any(k != unless and k.lower() == low for k in [*self.notes, *self.folders])

    def create_folder(self, path: str) -> str:
        """Create a folder (typed as a path, relative to the vault). Returns its id."""
        fid = clean_path(path)
        if fid is None:
            raise ValueError("type a name")
        if fid in self.folders or (self.root / fid).exists():
            raise FileExistsError(f"“{fid}” already exists")
        (self.root / fid).mkdir(parents=True)
        self._add_folders_of(fid + "/x")
        return fid

    def create_at(self, folder: str, text: str) -> str:
        """Create a note at a typed path (in `folder` unless the path has its own folders)."""
        path = clean_path(text)
        if path is None:
            raise ValueError("type a name")
        nid = path if "/" in text else _join(folder, path)
        if self._taken(nid) or self.path(nid).exists():
            raise FileExistsError(f"“{nid}” already exists")
        self.save(nid, "")
        self._add_folders_of(nid)
        return nid

    def _rewrite_all(self, old: dict[str, list[str]], moved: dict[str, str]) -> int:
        """Point every link to a moved note at its new id, saving the notes that change.
        Returns how many notes were rewritten."""
        changes = {nid: t for nid, n in self.notes.items() if (t := _rewrite_links(n.text, old, moved, self)) != n.text}
        for nid, text in changes.items():
            self.save(nid, text)
        return len(changes)

    def rename_note(self, old: str, text: str) -> tuple[str, int]:
        """Rename (or move) a note. `text` is a new name, or a path when it contains "/".
        Links to it are updated. Returns the new id and how many notes were rewritten."""
        path = clean_path(text)
        if path is None:
            raise ValueError("type a name")
        new = path if "/" in text else _join(parent_of(old), path)
        if new == old:
            return new, 0
        if self._taken(new, unless=old):
            raise FileExistsError(f"“{new}” already exists")
        before = {k: list(v) for k, v in self._by_name.items()}
        target = self.path(new)
        target.parent.mkdir(parents=True, exist_ok=True)
        os.replace(self.path(old), target)
        note = self.notes.pop(old)
        note.id, note.stamp = new, Stamp.of(target.stat())
        self.notes[new] = note
        self._add_folders_of(new)
        self._index()
        return new, self._rewrite_all(before, {old: new})

    def rename_folder(self, old: str, text: str) -> tuple[str, dict[str, str], int]:
        """Rename (or move) a folder with everything in it; links into it are updated. Returns the
        new folder id, the notes that moved (old id -> new id), and how many notes were rewritten."""
        path = clean_path(text)
        if path is None:
            raise ValueError("type a name")
        new = path if "/" in text else _join(parent_of(old), path)
        if new == old:
            return new, {}, 0
        if new.startswith(old + "/"):
            raise ValueError("a folder can't move into itself")
        if self._taken(new, unless=old) or ((self.root / new).exists() and new.lower() != old.lower()):
            raise FileExistsError(f"“{new}” already exists")
        before = {k: list(v) for k, v in self._by_name.items()}
        (self.root / new).parent.mkdir(parents=True, exist_ok=True)
        os.replace(self.root / old, self.root / new)

        def swap(nid: str) -> str | None:
            return new if nid == old else new + nid[len(old):] if nid.startswith(old + "/") else None

        moved = {nid: to for nid in self.notes if (to := swap(nid))}
        self.notes = {moved.get(nid, nid): n for nid, n in self.notes.items()}
        for nid, n in self.notes.items():
            n.id = nid
        self.folders = {swap(f) or f for f in self.folders}
        self._add_folders_of(new + "/x")
        self._index()
        return new, moved, self._rewrite_all(before, moved)

    def trash(self, key: str, folder: bool) -> list[str]:
        """Move a note or a folder into the vault's .trash folder (hidden from the app, and where
        Obsidian keeps deleted files too). Returns the ids of the notes that went."""
        trash = self.root / ".trash"
        trash.mkdir(exist_ok=True)
        name = key.rsplit("/", 1)[-1] + ("" if folder else ".md")
        source = self.root / key if folder else self.path(key)
        dest, n = trash / name, 2
        while dest.exists():
            dest = trash / (f"{name[:-3]} {n}.md" if not folder else f"{name} {n}")
            n += 1
        os.replace(source, dest)
        gone = [nid for nid in self.notes if (nid.startswith(key + "/") if folder else nid == key)]
        for nid in gone:
            del self.notes[nid]
        if folder:
            self.folders = {f for f in self.folders if f != key and not f.startswith(key + "/")}
        self._index()
        return gone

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
        return _resolve_in(self._by_name, target)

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
            return sorted(self.notes, key=lambda i: -self.notes[i].stamp.mtime)[:limit]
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
