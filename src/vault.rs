//! Vault: a folder of Markdown notes, their [[wikilinks]], and the link graph between them.
//!
//! Notes are identified by their path relative to the vault, without the `.md` suffix
//! ("Movies/The Hollow Orchard"). Links resolve the way Obsidian resolves them: by file name,
//! or by path suffix when the link contains a slash. Targets that match no note are
//! "unresolved" and still show up in the graph, like Obsidian's grey ghost nodes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use indexmap::IndexMap;
use regex::Regex;

static FENCE: LazyLock<FancyRegex> = LazyLock::new(|| FancyRegex::new(r"(?ms)^(\s*)(```|~~~).*?^\1\2[^\n]*$").unwrap());
static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`\n]*`").unwrap());
pub static WIKILINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[\[([^\[\]|#^\n]*)([#^][^\[\]|\n]*)?(\|[^\[\]\n]*)?\]\]").unwrap());
static MDLINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]\n]*\]\(([^)\s]+\.md)\)").unwrap());
static BAD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|#^\[\]]"#).unwrap());

/// Prefix of graph keys for link targets that match no note.
pub const UNRESOLVED: &str = "?";

/// `urllib.parse.unquote`: percent-decoding, invalid UTF-8 replaced.
pub fn unquote(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// Link targets in order of appearance, ignoring code blocks and inline code.
pub fn link_targets(text: &str) -> Vec<String> {
    let text = FENCE.replace_all(text, "");
    let text = INLINE_CODE.replace_all(&text, "");
    let mut found: Vec<(usize, String)> =
        WIKILINK.captures_iter(&text).map(|c| (c.get(0).unwrap().start(), c[1].trim().to_string())).collect();
    for c in MDLINK.captures_iter(&text) {
        if !c[1].contains("://") {
            let path = unquote(&c[1]);
            found.push((c.get(0).unwrap().start(), path[..path.len() - 3].to_string()));
        }
    }
    found.sort();
    found.into_iter().map(|(_, t)| t).filter(|t| !t.is_empty()).collect()
}

/// A note name that is also a valid file name and wikilink target.
pub fn safe_name(name: &str) -> String {
    let cleaned = BAD_NAME.replace_all(name, "");
    let s = cleaned.trim().trim_matches('.');
    if s.is_empty() { "Untitled".into() } else { s.into() }
}

/// Text as Python reads it in text mode: universal newlines, invalid UTF-8 replaced.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.into_owned() })
}

#[derive(Debug, Clone)]
pub struct Note {
    /// relative path without .md, "/" separated
    pub id: String,
    pub text: String,
    pub mtime: f64,
    /// raw link targets
    pub links: Vec<String>,
}

impl Note {
    pub fn name(&self) -> &str {
        note_name(&self.id)
    }
}

/// The last path component of a note id.
pub fn note_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

pub type Edges = BTreeSet<(String, String)>;

pub struct Vault {
    pub root: PathBuf,
    pub notes: IndexMap<String, Note>,
    by_name: HashMap<String, Vec<String>>,
}

fn mtime(meta: &std::fs::Metadata) -> f64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64())
}

impl Vault {
    pub fn new(root: &Path) -> Vault {
        let root = crate::config::expand_user(root);
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let mut v = Vault { root, notes: IndexMap::new(), by_name: HashMap::new() };
        v.scan();
        v
    }

    // --- disk ----------------------------------------------------------------------------
    pub fn path(&self, note_id: &str) -> PathBuf {
        self.root.join(format!("{note_id}.md"))
    }

    fn walk(&self) -> IndexMap<String, f64> {
        let mut found = IndexMap::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.') {
                    continue; // .obsidian, .trash, .git
                }
                let path = e.path();
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(path);
                } else if name.ends_with(".md")
                    && let Ok(meta) = std::fs::metadata(&path)
                    && meta.is_file()
                    && let Ok(rel) = path.strip_prefix(&self.root)
                {
                    let rel = rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
                    found.insert(rel[..rel.len() - 3].to_string(), mtime(&meta));
                }
            }
        }
        found
    }

    /// Sync with the disk. Returns ids of notes that were added, removed or changed.
    pub fn scan(&mut self) -> HashSet<String> {
        let found = self.walk();
        let mut changed: HashSet<String> = self.notes.keys().filter(|k| !found.contains_key(*k)).cloned().collect();
        for nid in &changed {
            self.notes.shift_remove(nid);
        }
        for (nid, mtime) in found {
            if self.notes.get(&nid).is_some_and(|n| n.mtime == mtime) {
                continue;
            }
            let Ok(text) = read_text(&self.path(&nid)) else { continue };
            let links = link_targets(&text);
            self.notes.insert(nid.clone(), Note { id: nid.clone(), text, mtime, links });
            changed.insert(nid);
        }
        if !changed.is_empty() {
            self.index();
        }
        changed
    }

    pub fn save(&mut self, note_id: &str, text: &str) -> std::io::Result<()> {
        let path = self.path(note_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file_name = path.file_name().unwrap().to_string_lossy();
        let tmp = path.with_file_name(format!(".{file_name}.tmp"));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        self.set_text(note_id, text);
        let m = std::fs::metadata(&path).map(|m| mtime(&m)).unwrap_or(0.0);
        self.notes.get_mut(note_id).unwrap().mtime = m;
        Ok(())
    }

    /// Create an empty note (or return the existing one) and return its id.
    pub fn create(&mut self, name: &str, folder: &str) -> std::io::Result<String> {
        let name = safe_name(name);
        if let Some(existing) = self.resolve(&name) {
            return Ok(existing);
        }
        let nid = if folder.is_empty() { name } else { format!("{folder}/{name}") };
        if !self.notes.contains_key(&nid) {
            self.save(&nid, "")?;
        }
        Ok(nid)
    }

    // --- in-memory -----------------------------------------------------------------------
    /// Update a note's text (e.g. from the editor). Returns true if its links changed.
    pub fn set_text(&mut self, note_id: &str, text: &str) -> bool {
        if !self.notes.contains_key(note_id) {
            let note = Note { id: note_id.into(), text: String::new(), mtime: 0.0, links: vec![] };
            self.notes.insert(note_id.into(), note);
            self.index();
        }
        let note = self.notes.get_mut(note_id).unwrap();
        note.text = text.into();
        let links = link_targets(text);
        if links == note.links {
            return false;
        }
        note.links = links;
        true
    }

    fn index(&mut self) {
        self.by_name.clear();
        let mut ids: Vec<&String> = self.notes.keys().collect();
        ids.sort_by_cached_key(|s| (s.matches('/').count(), s.to_lowercase()));
        for nid in ids {
            self.by_name.entry(note_name(nid).to_lowercase()).or_default().push(nid.clone());
        }
    }

    /// The note a link target points to, or None when it is unresolved.
    pub fn resolve(&self, target: &str) -> Option<String> {
        let t = target.trim();
        let t = t.strip_suffix(".md").unwrap_or(t).to_lowercase();
        if !t.contains('/') {
            return self.by_name.get(&t).and_then(|hits| hits.first().cloned());
        }
        let name = note_name(&t);
        self.by_name
            .get(name)?
            .iter()
            .find(|nid| {
                let low = nid.to_lowercase();
                low == t || low.ends_with(&format!("/{t}"))
            })
            .cloned()
    }

    /// Node keys -> display names, and directed (source, target) edges between keys.
    pub fn graph(&self) -> (IndexMap<String, String>, Edges) {
        let mut nodes: IndexMap<String, String> =
            self.notes.iter().map(|(nid, n)| (nid.clone(), n.name().to_string())).collect();
        let mut edges = Edges::new();
        for (nid, note) in &self.notes {
            for target in &note.links {
                let key = match self.resolve(target) {
                    Some(k) => k,
                    None => {
                        let key = format!("{UNRESOLVED}{}", target.to_lowercase());
                        nodes.entry(key.clone()).or_insert_with(|| note_name(target).to_string());
                        key
                    }
                };
                if &key != nid {
                    edges.insert((nid.clone(), key));
                }
            }
        }
        (nodes, edges)
    }

    pub fn backlinks(&self, note_id: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .notes
            .iter()
            .filter(|(nid, n)| *nid != note_id && n.links.iter().any(|t| self.resolve(t).as_deref() == Some(note_id)))
            .map(|(nid, _)| nid.clone())
            .collect();
        out.sort();
        out
    }

    /// Note ids ranked by a simple fuzzy match on the name (then the path).
    pub fn search(&self, query: &str, limit: usize) -> Vec<String> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            let mut ids: Vec<(&String, f64)> = self.notes.iter().map(|(k, n)| (k, n.mtime)).collect();
            ids.sort_by(|a, b| b.1.total_cmp(&a.1)); // stable: ties keep vault order
            return ids.into_iter().take(limit).map(|(k, _)| k.clone()).collect();
        }
        let mut scored: Vec<(i64, usize, &String)> = Vec::new();
        for (nid, note) in &self.notes {
            let s = fuzzy_score(&q, &note.name().to_lowercase())
                .or_else(|| fuzzy_score(&q, &nid.to_lowercase()).map(|s| s - 50));
            if let Some(s) = s {
                scored.push((-s, nid.chars().count(), nid));
            }
        }
        scored.sort();
        scored.into_iter().take(limit).map(|(_, _, nid)| nid.clone()).collect()
    }
}

fn find_from(text: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.len() > text.len() {
        return None;
    }
    (from..=text.len() - needle.len()).find(|&i| text[i..i + needle.len()] == *needle)
}

/// Subsequence match score (higher is better), or None when `query` is not a subsequence.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i64> {
    let q: Vec<char> = query.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let n = t.len() as i64;
    if q.is_empty() {
        return Some(0);
    }
    if t.starts_with(&q) {
        return Some(1000 - n);
    }
    if let Some(i) = find_from(&t, &q, 0) {
        let bonus = if i == 0 || !t[i - 1].is_alphanumeric() { 200 } else { 0 };
        return Some(600 + bonus - i as i64 - n);
    }
    // Initials-style match ("cg" -> "Crimson Garden"): each character must continue the
    // previous match or start a word. Letters scattered inside words don't count; they made
    // "dune" match "Domestic suspense" and stole the link to a note that didn't exist yet.
    let (mut score, mut pos, mut prev) = (0i64, 0usize, -2i64);
    for &ch in &q {
        let mut i = pos;
        loop {
            match (i..t.len()).find(|&k| t[k] == ch) {
                None => return None,
                Some(k) if k as i64 == prev + 1 || k == 0 || !t[k - 1].is_alphanumeric() => {
                    i = k;
                    break;
                }
                Some(k) => i = k + 1,
            }
        }
        score += if i as i64 == prev + 1 { 10 } else { 8 };
        score -= (i - pos) as i64;
        prev = i as i64;
        pos = i + 1;
    }
    Some(score - n)
}

// --- demo vault ---------------------------------------------------------------------------

fn folder_of(kind: &str) -> &'static str {
    match kind {
        "film" => "Movies",
        "person" => "People",
        "genre" => "Genres",
        "book" => "Books",
        "note" | "tag" => "Notes",
        "project" => "Projects",
        "daily" => "Journal",
        "orphan" => "Inbox",
        _ => "", // hub, area
    }
}

fn blurb(kind: &str) -> &'static str {
    match kind {
        "film" => "Watched it twice. The second time the ending landed differently.",
        "person" => "Keeps showing up in things I like.",
        "genre" => "A loose bucket, more of a mood than a category.",
        "book" => "Read on the train. Dog-eared about half the pages.",
        "note" => "Small idea, worth keeping close to the others.",
        "tag" => "Index note that collects related ideas.",
        "project" => "Ongoing. Next step is written below.",
        "daily" => "What happened today, and what I touched.",
        "area" => "Map of content for this part of the vault.",
        "hub" => "Start here. Everything branches out from these areas.",
        _ => "",
    }
}

/// Materialise the mocked graph as real Markdown files with [[wikilinks]].
pub fn write_demo_vault(root: &Path, seed: u32, extra: usize) -> std::io::Result<()> {
    let g = crate::mock::mock_vault(seed, extra);
    let names: Vec<String> = g.names.iter().map(|n| safe_name(n)).collect();
    let mut out: Vec<Vec<usize>> = vec![vec![]; g.names.len()];
    for &(a, b) in &g.edges {
        // Maps of content link down to what they collect; everything else links to earlier notes
        // (films -> people and genres, dailies -> what they mention).
        if g.kinds[a] == "hub" && g.kinds[b] == "area" {
            out[a].push(b);
        } else {
            out[b].push(a);
        }
    }
    std::fs::create_dir_all(root)?;
    for (i, name) in names.iter().enumerate() {
        let kind = g.kinds[i];
        let mut lines = vec![format!("# {name}"), String::new()];
        if !blurb(kind).is_empty() {
            lines.extend([blurb(kind).to_string(), String::new()]);
        }
        if !out[i].is_empty() {
            lines.extend(["## Links".to_string(), String::new()]);
            lines.extend(out[i].iter().map(|&j| format!("- [[{}]]", names[j])));
            lines.push(String::new());
        }
        let dir = root.join(folder_of(kind));
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{name}.md")), lines.join("\n"))?;
    }
    // The hub is the "most recently edited" note, so the app opens there.
    let hub = std::fs::File::options().append(true).open(root.join(format!("{}.md", names[0])))?;
    hub.set_modified(std::time::SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(dir: &Path, files: &[(&str, &str)]) -> Vault {
        for (name, text) in files {
            let p = dir.join(format!("{name}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        Vault::new(dir)
    }

    #[test]
    fn link_targets_cover_wikilinks_aliases_headings_embeds_and_md_links() {
        let text = "[[A]] [[B|alias]] [[C#Head]] ![[D]] [x](Sub/E%20F.md) [web](https://x.y/a.md)";
        assert_eq!(link_targets(text), ["A", "B", "C", "D", "Sub/E F"]);
    }

    #[test]
    fn links_in_code_are_ignored() {
        assert_eq!(link_targets("`[[inline]]`\n```\n[[fenced]]\n```\n[[real]]"), ["real"]);
    }

    #[test]
    fn resolution_by_name_and_path_and_unresolved() {
        let d = tempfile::tempdir().unwrap();
        let mut v =
            make(d.path(), &[("Movies/Alien", "[[Ridley]] [[Movies/Alien]]"), ("People/Ridley", ""), ("Alien", "")]);
        assert_eq!(v.resolve("ridley").as_deref(), Some("People/Ridley"));
        assert_eq!(v.resolve("Alien").as_deref(), Some("Alien")); // shortest path wins, like Obsidian
        assert_eq!(v.resolve("Movies/Alien").as_deref(), Some("Movies/Alien"));
        assert_eq!(v.resolve("Nope"), None);
        v.set_text("Alien", "[[Ghost]]");
        let (nodes, edges) = v.graph();
        assert_eq!(nodes["?ghost"], "Ghost");
        assert!(edges.contains(&("Movies/Alien".into(), "People/Ridley".into())));
        assert!(edges.contains(&("Alien".into(), "?ghost".into())));
        assert!(!edges.contains(&("Movies/Alien".into(), "Movies/Alien".into())));
    }

    #[test]
    fn scan_picks_up_external_changes() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("a", "[[b]]")]);
        std::fs::write(d.path().join("b.md"), "new").unwrap();
        std::fs::create_dir(d.path().join(".obsidian")).unwrap();
        std::fs::write(d.path().join(".obsidian/x.md"), "ignored").unwrap();
        assert_eq!(v.scan(), HashSet::from(["b".to_string()]));
        std::fs::remove_file(d.path().join("a.md")).unwrap();
        assert_eq!(v.scan(), HashSet::from(["a".to_string()]));
        assert_eq!(v.notes.keys().collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn crlf_files_read_as_lf() {
        let d = tempfile::tempdir().unwrap();
        let v = make(d.path(), &[("a", "one\r\ntwo\rthree")]);
        assert_eq!(v.notes["a"].text, "one\ntwo\nthree");
    }

    #[test]
    fn save_and_create() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[]);
        let nid = v.create("Ideas: new/one?", "").unwrap();
        assert_eq!(nid, "Ideas newone");
        assert!(d.path().join("Ideas newone.md").exists());
        v.save(&nid, "[[x]]").unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("Ideas newone.md")).unwrap(), "[[x]]");
        assert_eq!(v.notes[&nid].links, ["x"]);
        assert_eq!(v.create("ideas newone", "").unwrap(), nid);
    }

    #[test]
    fn backlinks_and_search() {
        let d = tempfile::tempdir().unwrap();
        let v = make(
            d.path(),
            &[("Hub", "[[Crimson Garden]]"), ("Movies/Crimson Garden", ""), ("Gardening", "[[crimson garden]]")],
        );
        assert_eq!(v.backlinks("Movies/Crimson Garden"), ["Gardening", "Hub"]);
        assert_eq!(v.search("crim", 50)[0], "Movies/Crimson Garden");
        assert!(fuzzy_score("cg", "crimson garden").is_some());
        assert!(fuzzy_score("zz", "crimson garden").is_none());
        assert!(fuzzy_score("dune", "domestic suspense").is_none()); // letters scattered inside words
        assert!(fuzzy_score("dsus", "domestic suspense").is_some()); // word starts + runs still match
    }

    #[test]
    fn demo_vault_matches_the_mock_graph() {
        let d = tempfile::tempdir().unwrap();
        write_demo_vault(d.path(), 7, 0).unwrap();
        let v = Vault::new(d.path());
        let (nodes, edges) = v.graph();
        assert_eq!(v.notes.len(), 141);
        assert!(!nodes.keys().any(|k| k.starts_with(UNRESOLVED)));
        let undirected: HashSet<(String, String)> =
            edges.into_iter().map(|(a, b)| if a < b { (a, b) } else { (b, a) }).collect();
        assert_eq!(undirected.len(), 280);
    }
}
