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
