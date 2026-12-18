import os
from pathlib import Path

from lethyn.vault import UNRESOLVED, Vault, fuzzy_score, link_targets, write_demo_vault


def make(tmp_path: Path, files: dict[str, str]) -> Vault:
    for name, text in files.items():
        p = tmp_path / f"{name}.md"
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    return Vault(tmp_path)


def test_link_targets_cover_wikilinks_aliases_headings_embeds_and_md_links():
    text = "[[A]] [[B|alias]] [[C#Head]] ![[D]] [x](Sub/E%20F.md) [web](https://x.y/a.md)"
    assert link_targets(text) == ["A", "B", "C", "D", "Sub/E F"]


def test_links_in_code_are_ignored():
    text = "`[[inline]]`\n```\n[[fenced]]\n```\n[[real]]"
    assert link_targets(text) == ["real"]


def test_resolution_by_name_and_path_and_unresolved(tmp_path):
    v = make(tmp_path, {"Movies/Alien": "[[Ridley]] [[Movies/Alien]]", "People/Ridley": "", "Alien": ""})
    assert v.resolve("ridley") == "People/Ridley"
    assert v.resolve("Alien") == "Alien"  # shortest path wins, like Obsidian
    assert v.resolve("Movies/Alien") == "Movies/Alien"
    assert v.resolve("Nope") is None
    v.set_text("Alien", "[[Ghost]]")
    nodes, edges = v.graph()
    assert nodes[UNRESOLVED + "ghost"] == "Ghost"
    assert ("Movies/Alien", "People/Ridley") in edges
    assert ("Alien", UNRESOLVED + "ghost") in edges
    assert ("Movies/Alien", "Movies/Alien") not in edges


def test_scan_picks_up_external_changes(tmp_path):
    v = make(tmp_path, {"a": "[[b]]"})
    (tmp_path / "b.md").write_text("new")
    (tmp_path / ".obsidian").mkdir()
    (tmp_path / ".obsidian" / "x.md").write_text("ignored")
    assert v.scan() == {"b"}
    (tmp_path / "a.md").unlink()
    assert v.scan() == {"a"}
    assert set(v.notes) == {"b"}


def test_an_edit_in_the_same_clock_tick_is_noticed(tmp_path):
    v = Vault(tmp_path)
    v.save("Note", "one")
    path = tmp_path / "Note.md"
    before = path.stat()
    path.write_text("two [[x]]")
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))  # as if it happened in the same tick
    assert v.scan() == {"Note"} and v.notes["Note"].text == "two [[x]]"


def test_save_and_create(tmp_path):
    v = make(tmp_path, {})
    nid = v.create("Ideas: new/one?")
    assert nid == "Ideas newone" and (tmp_path / "Ideas newone.md").exists()
    v.save(nid, "[[x]]")
    assert (tmp_path / "Ideas newone.md").read_text() == "[[x]]"
    assert v.notes[nid].links == ["x"]
    assert v.create("ideas newone") == nid


def test_backlinks_and_search(tmp_path):
    v = make(tmp_path, {"Hub": "[[Crimson Garden]]", "Movies/Crimson Garden": "", "Gardening": "[[crimson garden]]"})
    assert v.backlinks("Movies/Crimson Garden") == ["Gardening", "Hub"]
    assert v.search("crim")[0] == "Movies/Crimson Garden"
    assert fuzzy_score("cg", "crimson garden") is not None
    assert fuzzy_score("zz", "crimson garden") is None


def test_demo_vault_matches_the_mock_graph(tmp_path):
    write_demo_vault(tmp_path)
    v = Vault(tmp_path)
    nodes, edges = v.graph()
    assert len(v.notes) == 141
    assert not any(k.startswith(UNRESOLVED) for k in nodes)
    assert len({tuple(sorted(e)) for e in edges}) == 280


def test_rename_note_updates_links_everywhere(tmp_path):
    v = make(tmp_path, {
        "Notes/Idea": "# Idea",
        "Home": "[[Idea]] and [[Notes/Idea#Part|alias]] and ![[idea]] [md](Notes/Idea.md) `[[Idea]]`",
        "Other": "```\n[[Idea]]\n```\n[[Unrelated]]",
    })
    assert v.rename_note("Notes/Idea", "Big Idea") == ("Notes/Big Idea", 1)
    assert (tmp_path / "Notes/Big Idea.md").exists() and not (tmp_path / "Notes/Idea.md").exists()
    assert (tmp_path / "Home.md").read_text() == (
        "[[Big Idea]] and [[Notes/Big Idea#Part|alias]] and ![[Big Idea]] [md](Notes/Big%20Idea.md) `[[Idea]]`")
    assert v.notes["Other"].text == "```\n[[Idea]]\n```\n[[Unrelated]]"  # code and other links untouched
    assert v.resolve("Big Idea") == "Notes/Big Idea"


def test_renamed_name_that_becomes_ambiguous_links_by_path(tmp_path):
    v = make(tmp_path, {"A/Plan": "", "B/Draft": "", "Home": "[[Draft]]"})
    assert v.rename_note("B/Draft", "Plan")[0] == "B/Plan"  # now two notes are named Plan
    assert v.notes["Home"].text == "[[B/Plan]]"
    import pytest
    with pytest.raises(FileExistsError):
        v.rename_note("B/Plan", "../A/Plan")


def test_rename_folder_moves_notes_and_path_links(tmp_path):
    v = make(tmp_path, {"Old/Sub/Deep": "", "Old/Top": "", "Home": "[[Old/Sub/Deep]] [[Top]]"})
    new, moved, updated = v.rename_folder("Old", "Archive")
    assert (new, len(moved), updated) == ("Archive", 2, 1)
    assert v.notes["Home"].text == "[[Archive/Sub/Deep]] [[Top]]"
    assert "Archive/Sub" in v.folders and not any(f.startswith("Old") for f in v.folders)
    import pytest
    with pytest.raises(ValueError):
        v.rename_folder("Archive", "Archive/Inside")


def test_folders_new_notes_and_trash(tmp_path):
    import pytest
    v = make(tmp_path, {"Home": "[[Gone]]", "Box/Gone": "", "Box/Keep": ""})
    assert v.create_folder("Empty/Inner") == "Empty/Inner"
    assert {"Empty", "Empty/Inner"} <= v.folders
    with pytest.raises(FileExistsError):
        v.create_folder("Empty")
    assert v.create_at("Empty/Inner", "first: note?") == "Empty/Inner/first note"
    with pytest.raises(FileExistsError):
        v.create_at("", "home")  # taken (case-insensitively)
    assert v.trash("Box/Gone", False) == ["Box/Gone"]
    assert (tmp_path / ".trash/Gone.md").exists() and v.resolve("Gone") is None
    (tmp_path / "Box/Gone.md").write_text("")
    v.scan()
    assert len(v.trash("Box", True)) == 2 and (tmp_path / ".trash/Box/Keep.md").exists()
    v.scan()
    assert "Box" not in v.folders and "Empty/Inner" in v.folders
