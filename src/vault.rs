//! Vault: a folder of Markdown notes, their [[wikilinks]], and the link graph between them.
//!
//! Notes are identified by their path relative to the vault, without the `.md` suffix
//! ("Movies/The Hollow Orchard"). Links resolve the way Obsidian resolves them: by file name,
//! or by path suffix when the link contains a slash. Targets that match no note are
//! "unresolved" and still show up in the graph, like Obsidian's grey ghost nodes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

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

/// Byte ranges of fenced code blocks: from a line opening with ``` or ~~~ to the next line that
/// starts with the same indentation and fence, without the final newline. A fence that is never
/// closed is not a block. O(n log n), so a note of any size is fine.
pub fn fences(text: &str) -> Vec<(usize, usize)> {
    // Every line that could open or close a block: (start, end, indentation + fence).
    let mut lines: Vec<(usize, usize, &str)> = vec![];
    let mut at = 0;
    for line in text.split('\n') {
        let indent = line.len() - line.trim_start().len();
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| line[indent..].starts_with(f)) {
            lines.push((at, at + line.len(), &line[..indent + f.len()]));
        }
        at += line.len() + 1;
    }
    let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
    for (k, l) in lines.iter().enumerate() {
        by_key.entry(l.2).or_default().push(k);
    }
    let mut out = vec![];
    let mut k = 0;
    while k < lines.len() {
        let same = &by_key[lines[k].2];
        match same.get(same.partition_point(|&m| m <= k)) {
            Some(&close) => {
                out.push((lines[k].0, lines[close].1));
                k = close + 1;
            }
            None => k += 1,
        }
    }
    out
}

/// `text` without the given (sorted, disjoint) byte ranges.
fn without(text: &str, ranges: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for &(a, b) in ranges {
        out.push_str(&text[at..a]);
        at = b;
    }
    out.push_str(&text[at..]);
    out
}

/// Link targets in order of appearance, ignoring code blocks and inline code.
/// A `[[link]]`'s note, from the text before its `#`, `^` or `|`. In a table the alias's pipe is
/// written `\|` (Obsidian's way, so the cell doesn't split): the backslash is not part of the name.
pub fn link_name(raw: &str) -> &str {
    raw.trim().trim_end_matches('\\').trim_end()
}

pub fn link_targets(text: &str) -> Vec<String> {
    let text = without(text, &fences(text));
    let text = INLINE_CODE.replace_all(&text, "");
    let mut found: Vec<(usize, String)> =
        WIKILINK.captures_iter(&text).map(|c| (c.get(0).unwrap().start(), link_name(&c[1]).to_string())).collect();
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
    /// the file as last read or written
    pub stamp: Stamp,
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
    /// every folder, empty or not ("Movies", "Movies/Old")
    pub folders: BTreeSet<String>,
    by_name: HashMap<String, Vec<String>>,
}

/// Lower-cased note name -> the notes with that name, shortest path first.
type NameIndex = HashMap<String, Vec<String>>;

/// The note a link target points to in `by_name`, or None when it is unresolved.
fn resolve_in(by_name: &NameIndex, target: &str) -> Option<String> {
    let t = target.trim();
    let t = t.strip_suffix(".md").unwrap_or(t).to_lowercase();
    if !t.contains('/') {
        return by_name.get(&t).and_then(|hits| hits.first().cloned());
    }
    let name = note_name(&t);
    by_name
        .get(name)?
        .iter()
        .find(|nid| {
            let low = nid.to_lowercase();
            low == t || low.ends_with(&format!("/{t}"))
        })
        .cloned()
}

/// A typed path ("Ideas/New one") as a safe note or folder id, or None when nothing is left.
pub fn clean_path(input: &str) -> Option<String> {
    let parts: Vec<String> =
        input.split('/').filter(|p| !p.trim().trim_matches('.').is_empty()).map(safe_name).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The parent folder of a note or folder id ("" at the top level).
pub fn parent_of(id: &str) -> &str {
    id.rsplit_once('/').map_or("", |(p, _)| p)
}

fn join_id(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

/// Byte ranges of fenced code blocks and inline code, where links are not links.
fn code_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out = fences(text);
    out.extend(INLINE_CODE.find_iter(text).map(|m| (m.start(), m.end())));
    out
}

const PATH_CHARS: &percent_encoding::AsciiSet =
    &percent_encoding::CONTROLS.add(b' ').add(b'(').add(b')').add(b'%').add(b'<').add(b'>');

/// `text` with every link to a moved note pointing at its new id. `old` resolves links as they
/// were before the move; `vault` (after the move) decides whether a bare name is still unique.
fn rewrite_links(text: &str, old: &NameIndex, moved: &HashMap<String, String>, vault: &Vault) -> String {
    let code = code_ranges(text);
    let in_code = |i: usize| code.iter().any(|&(a, b)| a <= i && i < b);
    let mut edits: Vec<(usize, usize, String)> = vec![];
    for c in WIKILINK.captures_iter(text) {
        let g = c.get(1).unwrap();
        let raw = g.as_str();
        let target = link_name(raw);
        if target.is_empty() || in_code(g.start()) {
            continue;
        }
        let Some(new) = resolve_in(old, target).and_then(|id| moved.get(&id)) else { continue };
        let name = note_name(new);
        let replacement =
            if target.contains('/') || vault.resolve(name).as_ref() != Some(new) { new.clone() } else { name.into() };
        let start = g.start() + (raw.len() - raw.trim_start().len());
        edits.push((start, start + target.len(), replacement));
    }
    for c in MDLINK.captures_iter(text) {
        let g = c.get(1).unwrap();
        if g.as_str().contains("://") || in_code(g.start()) {
            continue;
        }
        let path = unquote(g.as_str());
        let Some(new) = resolve_in(old, &path[..path.len() - 3]).and_then(|id| moved.get(&id)) else { continue };
        let encoded = percent_encoding::utf8_percent_encode(&format!("{new}.md"), PATH_CHARS).to_string();
        edits.push((g.start(), g.end(), encoded));
    }
    edits.sort();
    let mut out = text.to_string();
    for (a, b, r) in edits.into_iter().rev() {
        out.replace_range(a..b, &r);
    }
    out
}

/// What a note's file looked like. Any difference means it changed: the modification time alone
/// misses a write within the file system's clock tick (milliseconds on Linux), the size and inode
/// catch nearly all of those, including editors that save by replacing the file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stamp {
    /// seconds since the epoch
    pub mtime: f64,
    pub len: u64,
    pub ino: u64,
}

impl Stamp {
    fn of(meta: &std::fs::Metadata) -> Stamp {
        use std::os::unix::fs::MetadataExt;
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Stamp { mtime: mtime.map_or(0.0, |d| d.as_secs_f64()), len: meta.len(), ino: meta.ino() }
    }
}

impl Vault {
    pub fn new(root: &Path) -> Vault {
        let root = crate::config::expand_user(root);
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let mut v = Vault { root, notes: IndexMap::new(), folders: BTreeSet::new(), by_name: HashMap::new() };
        v.scan();
        v
    }

    // --- disk ----------------------------------------------------------------------------
    pub fn path(&self, note_id: &str) -> PathBuf {
        self.root.join(format!("{note_id}.md"))
    }

    fn rel(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        Some(rel.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/"))
    }

    /// Notes (id -> file stamp) and folders on disk.
    fn walk(&self) -> (IndexMap<String, Stamp>, BTreeSet<String>) {
        let mut found = IndexMap::new();
        let mut folders = BTreeSet::new();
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
                    folders.extend(self.rel(&path));
                    stack.push(path);
                } else if name.ends_with(".md")
                    && let Ok(meta) = std::fs::metadata(&path)
                    && meta.is_file()
                    && let Some(rel) = self.rel(&path)
                {
                    found.insert(rel[..rel.len() - 3].to_string(), Stamp::of(&meta));
                }
            }
        }
        (found, folders)
    }

    /// Sync with the disk. Returns ids of notes that were added, removed or changed.
    pub fn scan(&mut self) -> HashSet<String> {
        let (found, folders) = self.walk();
        self.folders = folders;
        let mut changed: HashSet<String> = self.notes.keys().filter(|k| !found.contains_key(*k)).cloned().collect();
        for nid in &changed {
            self.notes.shift_remove(nid);
        }
        for (nid, stamp) in found {
            if self.notes.get(&nid).is_some_and(|n| n.stamp == stamp) {
                continue;
            }
            let Ok(text) = read_text(&self.path(&nid)) else { continue };
            let links = link_targets(&text);
            self.notes.insert(nid.clone(), Note { id: nid.clone(), text, stamp, links });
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
        let stamp = std::fs::metadata(&path).map(|m| Stamp::of(&m)).unwrap_or_default();
        self.notes.get_mut(note_id).unwrap().stamp = stamp;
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
    /// Update a note's text as it is on disk. Returns true if its links changed.
    pub fn set_text(&mut self, note_id: &str, text: &str) -> bool {
        let changed = self.set_links(note_id, text);
        self.notes.get_mut(note_id).unwrap().text = text.into();
        changed
    }

    /// Update a note's links from text being edited, leaving its text what is on disk (notes are
    /// reopened and renames rewrite links from that). Returns true if its links changed.
    pub fn set_links(&mut self, note_id: &str, text: &str) -> bool {
        if !self.notes.contains_key(note_id) {
            let note = Note { id: note_id.into(), text: String::new(), stamp: Stamp::default(), links: vec![] };
            self.notes.insert(note_id.into(), note);
            self.index();
        }
        let note = self.notes.get_mut(note_id).unwrap();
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
        resolve_in(&self.by_name, target)
    }

    // --- files and folders -----------------------------------------------------------------
    fn add_folders_of(&mut self, id: &str) {
        let mut folder = parent_of(id);
        while !folder.is_empty() {
            self.folders.insert(folder.to_string());
            folder = parent_of(folder);
        }
    }

    fn taken(&self, id: &str, except: &str) -> bool {
        // case-insensitively: on macOS "Idea" and "idea" are the same file
        let low = id.to_lowercase();
        self.notes.keys().any(|k| k != except && k.to_lowercase() == low)
            || self.folders.iter().any(|f| f != except && f.to_lowercase() == low)
    }

    /// Create a folder (typed as a path, relative to the vault). Returns its id.
    pub fn create_folder(&mut self, path: &str) -> std::io::Result<String> {
        let id = clean_path(path).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        if self.folders.contains(&id) || self.root.join(&id).exists() {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("“{id}” already exists")));
        }
        std::fs::create_dir_all(self.root.join(&id))?;
        self.add_folders_of(&format!("{id}/x"));
        Ok(id)
    }

    /// Create a note at a typed path (in `folder` unless the path has its own folders).
    pub fn create_at(&mut self, folder: &str, input: &str) -> std::io::Result<String> {
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let id = if input.contains('/') { path } else { join_id(folder, &path) };
        if self.taken(&id, "") || self.path(&id).exists() {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("“{id}” already exists")));
        }
        self.save(&id, "")?;
        self.add_folders_of(&id);
        Ok(id)
    }

    /// Point every link to a moved note at its new id, saving the notes that change.
    /// Returns how many notes were rewritten.
    fn rewrite_all(&mut self, old: &NameIndex, moved: &HashMap<String, String>) -> std::io::Result<usize> {
        let changes: Vec<(String, String)> = self
            .notes
            .iter()
            .filter_map(|(id, n)| {
                let text = rewrite_links(&n.text, old, moved, self);
                (text != n.text).then(|| (id.clone(), text))
            })
            .collect();
        for (id, text) in &changes {
            self.save(id, text)?;
        }
        Ok(changes.len())
    }

    /// Rename (or move) a note. `input` is a new name, or a path when it contains "/".
    /// Links to it are updated. Returns the new id and how many notes were rewritten.
    pub fn rename_note(&mut self, old: &str, input: &str) -> std::io::Result<(String, usize)> {
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let new = if input.contains('/') { path } else { join_id(parent_of(old), &path) };
        if new == old {
            return Ok((new, 0));
        }
        if self.taken(&new, old) {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("“{new}” already exists")));
        }
        let before = self.by_name.clone();
        let target = self.path(&new);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(self.path(old), &target)?;
        let mut note = self.notes.shift_remove(old).ok_or_else(|| Error::from(ErrorKind::NotFound))?;
        note.id = new.clone();
        note.stamp = std::fs::metadata(&target).map(|m| Stamp::of(&m)).unwrap_or(note.stamp);
        self.notes.insert(new.clone(), note);
        self.add_folders_of(&new);
        self.index();
        let moved = HashMap::from([(old.to_string(), new.clone())]);
        Ok((new.clone(), self.rewrite_all(&before, &moved)?))
    }

    /// Rename (or move) a folder with everything in it; links into it are updated.
    /// Returns the new folder id, the notes that moved (old id -> new id), and how many
    /// notes were rewritten.
    pub fn rename_folder(
        &mut self,
        old: &str,
        input: &str,
    ) -> std::io::Result<(String, HashMap<String, String>, usize)> {
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let new = if input.contains('/') { path } else { join_id(parent_of(old), &path) };
        if new == old {
            return Ok((new, HashMap::new(), 0));
        }
        if new.starts_with(&format!("{old}/")) {
            return Err(Error::new(ErrorKind::InvalidInput, "a folder can't move into itself"));
        }
        if self.taken(&new, old) || (self.root.join(&new).exists() && new.to_lowercase() != old.to_lowercase()) {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("“{new}” already exists")));
        }
        let before = self.by_name.clone();
        if let Some(parent) = self.root.join(&new).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(self.root.join(old), self.root.join(&new))?;
        let prefix = format!("{old}/");
        let swap = |id: &str| -> Option<String> {
            if id == old { Some(new.clone()) } else { id.strip_prefix(&prefix).map(|rest| format!("{new}/{rest}")) }
        };
        let mut moved = HashMap::new();
        let notes = std::mem::take(&mut self.notes);
        for (id, mut note) in notes {
            if let Some(to) = swap(&id) {
                moved.insert(id, to.clone());
                note.id = to.clone();
                self.notes.insert(to, note);
            } else {
                self.notes.insert(id, note);
            }
        }
        self.folders = self.folders.iter().map(|f| swap(f).unwrap_or_else(|| f.clone())).collect();
        self.add_folders_of(&format!("{new}/x"));
        self.index();
        let updated = self.rewrite_all(&before, &moved)?;
        Ok((new, moved, updated))
    }

    /// Move a note or a folder into the vault's .trash folder (hidden from the app, and
    /// where Obsidian keeps deleted files too). Returns the ids of the notes that went.
    pub fn trash(&mut self, key: &str, folder: bool) -> std::io::Result<Vec<String>> {
        let trash = self.root.join(".trash");
        std::fs::create_dir_all(&trash)?;
        let (from, name) = if folder {
            (self.root.join(key), note_name(key).to_string())
        } else {
            (self.path(key), format!("{}.md", note_name(key)))
        };
        let mut to = trash.join(&name);
        let mut n = 2;
        while to.exists() {
            to = trash.join(match name.strip_suffix(".md") {
                Some(stem) => format!("{stem} {n}.md"),
                None => format!("{name} {n}"),
            });
            n += 1;
        }
        std::fs::rename(&from, &to)?;
        let prefix = format!("{key}/");
        let gone: Vec<String> =
            self.notes.keys().filter(|id| if folder { id.starts_with(&prefix) } else { *id == key }).cloned().collect();
        for id in &gone {
            self.notes.shift_remove(id);
        }
        if folder {
            self.folders.retain(|f| f != key && !f.starts_with(&prefix));
        }
        self.index();
        Ok(gone)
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

    /// Note ids, the oldest file first (by creation time where the system keeps it, else by the
    /// last change), then by id.
    pub fn oldest_first(&self) -> Vec<String> {
        let born = |nid: &str| {
            let meta = std::fs::metadata(self.path(nid)).ok();
            let t = meta.and_then(|m| m.created().or_else(|_| m.modified()).ok());
            t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64())
        };
        let mut ids: Vec<(f64, String)> = self.notes.keys().map(|nid| (born(nid), nid.clone())).collect();
        ids.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        ids.into_iter().map(|(_, nid)| nid).collect()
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
            let mut ids: Vec<(&String, f64)> = self.notes.iter().map(|(k, n)| (k, n.stamp.mtime)).collect();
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

/// The demo vault's test.md: every kind of Markdown, to try the views on.
pub const TEST_NOTE: &str = include_str!("test_note.md");

/// Add test.md to a demo vault that has none (one made before it existed, or deleted). One that
/// exists is the user's and stays as it is. It is dated long ago, so the app still opens the hub.
pub fn write_test_note(root: &Path) -> std::io::Result<()> {
    let path = root.join("test.md");
    if !path.exists() {
        std::fs::write(&path, TEST_NOTE)?;
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(946_684_800); // 2000-01-01
        std::fs::File::options().write(true).open(&path)?.set_modified(long_ago)?;
    }
    Ok(())
}

/// Materialise the mocked graph as real Markdown files with [[wikilinks]], and test.md.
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
    write_test_note(root)?;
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
    fn a_table_s_escaped_alias_pipe_is_not_part_of_the_name() {
        assert_eq!(link_targets("| [[Movies\\|the films]] | [[Books \\| reading]] |"), ["Movies", "Books"]);
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Movies", ""), ("Home", "| [[Movies\\|films]] |\n|---|")]);
        v.rename_note("Movies", "Films").unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("Home.md")).unwrap(), "| [[Films\\|films]] |\n|---|");
    }

    #[test]
    fn link_targets_cover_wikilinks_aliases_headings_embeds_and_md_links() {
        let text = "[[A]] [[B|alias]] [[C#Head]] ![[D]] [x](Sub/E%20F.md) [web](https://x.y/a.md)";
        assert_eq!(link_targets(text), ["A", "B", "C", "D", "Sub/E F"]);
    }

    #[test]
    fn fences_pair_like_the_old_regex() {
        let text = "a\n```\nx\n```\nb";
        assert_eq!(fences(text), [(2, 11)]);
        // a different fence or indentation doesn't close; the closing line may carry text
        let text = "```\n~~~\n  ```\n``` end\nz";
        assert_eq!(&text[fences(text)[0].0..fences(text)[0].1], "```\n~~~\n  ```\n``` end");
        // an unclosed fence is no block, and doesn't hide a later one
        let text = "```\nopen\n  ~~~\n[[in]]\n  ~~~\n[[out]]";
        assert_eq!(link_targets(text), ["out"]);
        assert!(fences("```\nnever closed [[x]]").is_empty());
        assert_eq!(link_targets("```\nnever closed [[x]]"), ["x"]);
        assert_eq!(fences("``` \r\nx\r\n```\r\n"), [(0, 13)]); // the \r stays on the line, as with $
    }

    #[test]
    fn an_edit_in_the_same_clock_tick_is_noticed() {
        let d = tempfile::tempdir().unwrap();
        let mut v = Vault::new(d.path());
        v.save("Note", "one").unwrap();
        let path = d.path().join("Note.md");
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, "two [[x]]").unwrap();
        // as if it happened in the same tick
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(before).unwrap();
        assert_eq!(v.scan(), HashSet::from(["Note".to_string()]));
        assert_eq!(v.notes["Note"].text, "two [[x]]");
    }

    #[test]
    fn huge_notes_are_fine() {
        let text = "word [[ok]] `[[code]]` ".repeat(50).add_line().repeat(40_000) + "```\n[[hidden]]\n```";
        let links = link_targets(&text);
        assert_eq!(links.len(), 2_000_000);
        assert!(links.iter().all(|l| l == "ok"));
    }

    trait AddLine {
        fn add_line(self) -> String;
    }
    impl AddLine for String {
        fn add_line(self) -> String {
            self + "\n"
        }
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
    fn rename_note_updates_links_everywhere() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(
            d.path(),
            &[
                ("Notes/Idea", "# Idea"),
                ("Home", "[[Idea]] and [[Notes/Idea#Part|alias]] and ![[idea]] [md](Notes/Idea.md) `[[Idea]]`"),
                ("Other", "```\n[[Idea]]\n```\n[[Unrelated]]"),
            ],
        );
        let (new, updated) = v.rename_note("Notes/Idea", "Big Idea").unwrap();
        assert_eq!((new.as_str(), updated), ("Notes/Big Idea", 1));
        assert!(d.path().join("Notes/Big Idea.md").exists() && !d.path().join("Notes/Idea.md").exists());
        assert_eq!(
            std::fs::read_to_string(d.path().join("Home.md")).unwrap(),
            "[[Big Idea]] and [[Notes/Big Idea#Part|alias]] and ![[Big Idea]] [md](Notes/Big%20Idea.md) `[[Idea]]`"
        );
        assert_eq!(v.notes["Other"].text, "```\n[[Idea]]\n```\n[[Unrelated]]"); // code and other links untouched
        assert_eq!(v.resolve("Big Idea").as_deref(), Some("Notes/Big Idea"));
    }

    #[test]
    fn renamed_name_that_becomes_ambiguous_links_by_path() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("A/Plan", ""), ("B/Draft", ""), ("Home", "[[Draft]]")]);
        let (new, _) = v.rename_note("B/Draft", "Plan").unwrap(); // now two notes are named Plan
        assert_eq!(new, "B/Plan");
        assert_eq!(v.notes["Home"].text, "[[B/Plan]]");
        assert!(v.rename_note("B/Plan", "../A/Plan").is_err()); // taken
    }

    #[test]
    fn rename_folder_moves_notes_and_path_links() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Old/Sub/Deep", ""), ("Old/Top", ""), ("Home", "[[Old/Sub/Deep]] [[Top]]")]);
        let (new, moved, updated) = v.rename_folder("Old", "Archive").unwrap();
        assert_eq!((new.as_str(), moved.len(), updated), ("Archive", 2, 1));
        assert_eq!(v.notes["Home"].text, "[[Archive/Sub/Deep]] [[Top]]");
        assert!(v.folders.contains("Archive/Sub") && !v.folders.iter().any(|f| f.starts_with("Old")));
        assert!(v.rename_folder("Archive", "Archive/Inside").is_err());
    }

    #[test]
    fn folders_new_notes_and_trash() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Home", "[[Gone]]"), ("Box/Gone", ""), ("Box/Keep", "")]);
        assert_eq!(v.create_folder("Empty/Inner").unwrap(), "Empty/Inner");
        assert!(v.folders.contains("Empty") && v.folders.contains("Empty/Inner"));
        assert!(v.create_folder("Empty").is_err());
        assert_eq!(v.create_at("Empty/Inner", "first: note?").unwrap(), "Empty/Inner/first note");
        assert!(v.create_at("", "home").is_err()); // taken (case-insensitively)
        assert_eq!(v.trash("Box/Gone", false).unwrap(), ["Box/Gone"]);
        assert!(d.path().join(".trash/Gone.md").exists());
        assert_eq!(v.resolve("Gone"), None); // its links are unresolved now
        std::fs::write(d.path().join("Box/Gone.md"), "").unwrap();
        v.scan();
        assert_eq!(v.trash("Box", true).unwrap().len(), 2);
        assert!(d.path().join(".trash/Box/Keep.md").exists());
        v.scan();
        assert!(!v.folders.contains("Box") && v.folders.contains("Empty/Inner"));
        assert!(!v.notes.keys().any(|k| k.starts_with(".trash")));
    }

    #[test]
    fn demo_vault_matches_the_mock_graph() {
        let d = tempfile::tempdir().unwrap();
        write_demo_vault(d.path(), 7, 0).unwrap();
        let v = Vault::new(d.path());
        let (nodes, edges) = v.graph();
        assert_eq!(v.notes.len(), 142);
        // test.md links into the vault, and to one note on purpose missing
        let ghosts: Vec<_> = nodes.keys().filter(|k| k.starts_with(UNRESOLVED)).collect();
        assert_eq!(ghosts, [&format!("{UNRESOLVED}a note that does not exist yet")]);
        let undirected: HashSet<(String, String)> =
            edges.into_iter().map(|(a, b)| if a < b { (a, b) } else { (b, a) }).collect();
        let (test, rest): (Vec<_>, Vec<_>) = undirected.iter().partition(|(a, b)| a == "test" || b == "test");
        assert_eq!((rest.len(), test.len()), (280, 8));
        assert_eq!(v.notes["test"].stamp.mtime, 946_684_800.0);
    }

    #[test]
    fn the_test_note_is_added_to_an_older_demo_vault_but_never_overwritten() {
        let d = tempfile::tempdir().unwrap();
        write_test_note(d.path()).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("test.md")).unwrap(), TEST_NOTE);
        std::fs::write(d.path().join("test.md"), "mine").unwrap();
        write_test_note(d.path()).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("test.md")).unwrap(), "mine");
    }
}
