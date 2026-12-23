//! Vault: a folder of Markdown notes, their [[wikilinks]], and the link graph between them.
//!
//! Notes are identified by their path relative to the vault, without the `.md` suffix
//! ("Movies/The Hollow Orchard"). Links resolve the way Obsidian resolves them: by file name,
//! or by path suffix when the link contains a slash. Targets that match no note are
//! "unresolved" and still show up in the graph, like Obsidian's grey ghost nodes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Error, ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::line_ends::LineEnds;

static INLINE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`[^`\n]*`").unwrap());
pub static WIKILINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[\[([^\[\]|#^\n]*)([#^][^\[\]|\n]*)?(\|[^\[\]\n]*)?\]\]").unwrap());
static MDLINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]\n]*\]\(([^)\s]+\.md)\)").unwrap());
/// Not allowed in a note name: path and link syntax, and control characters (a NUL can't be
/// in a file name at all; a pasted tab or newline shouldn't be).
static BAD_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|#^\[\]\x00-\x1f\x7f-\x{9f}]"#).unwrap());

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

/// A name as links match it: case-insensitive, and the same whichever Unicode form it is in
/// (macOS file names are often decomposed, "e" + accent, while keyboards type "é").
pub fn fold(name: &str) -> String {
    name.nfc().collect::<String>().to_lowercase()
}

/// A text encoding a note's file is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    /// UTF-16 with a byte order mark, little- or big-endian (Windows "Unicode")
    Utf16Le,
    Utf16Be,
    /// any other bytes: each one is a character, so a file in an encoding lethyn doesn't know
    /// still reads and saves back byte for byte
    Windows1252,
}

/// Windows-1252 from 0x80 to 0x9f (the rest is Latin-1). The five bytes it leaves undefined are
/// the C1 controls of the same number, as in browsers, so every byte has its own character.
const CP1252: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}', //
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}', //
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}', //
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

impl Encoding {
    /// As the user is told it.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
            Encoding::Windows1252 => "Windows-1252",
        }
    }

    /// The file's bytes as text and the encoding they are in: UTF-8 when they are valid UTF-8,
    /// UTF-16 when they start with its byte order mark and are valid UTF-16, else Windows-1252.
    /// Encoding the text again gives back exactly these bytes.
    pub fn detect(bytes: &[u8]) -> (String, Encoding) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return (text.into(), Encoding::Utf8);
        }
        let utf16 = |be: bool| -> Option<String> {
            let units = bytes.chunks(2).map(|p| {
                <[u8; 2]>::try_from(p).ok().map(|p| if be { u16::from_be_bytes(p) } else { u16::from_le_bytes(p) })
            });
            char::decode_utf16(units.collect::<Option<Vec<u16>>>()?).collect::<Result<String, _>>().ok()
        };
        if bytes.starts_with(b"\xff\xfe")
            && let Some(text) = utf16(false)
        {
            return (text, Encoding::Utf16Le);
        }
        if bytes.starts_with(b"\xfe\xff")
            && let Some(text) = utf16(true)
        {
            return (text, Encoding::Utf16Be);
        }
        let text = bytes.iter().map(|&b| if (0x80..0xa0).contains(&b) { CP1252[b as usize - 0x80] } else { b as char });
        (text.collect(), Encoding::Windows1252)
    }

    /// `text` in this encoding, or the byte offset of the first character it has no bytes for.
    pub fn encode(self, text: &str) -> Result<Vec<u8>, usize> {
        let units = |be: bool| -> Vec<u8> {
            text.encode_utf16().flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() }).collect()
        };
        match self {
            Encoding::Utf8 => Ok(text.as_bytes().to_vec()),
            Encoding::Utf16Le => Ok(units(false)),
            Encoding::Utf16Be => Ok(units(true)),
            Encoding::Windows1252 => text
                .char_indices()
                .map(|(i, c)| match c as u32 {
                    u @ (0..0x80 | 0xa0..0x100) => Ok(u as u8),
                    _ => CP1252.iter().position(|&h| h == c).map(|k| 0x80 + k as u8).ok_or(i),
                })
                .collect(),
        }
    }
}

/// How a note's file is written, so saving it keeps what the editor does not show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Format {
    /// how each line of the note's text ends (\n, \r\n, \r): the text has \n line ends
    pub endings: LineEnds,
    pub encoding: Encoding,
    /// the file starts with a byte order mark (always in UTF-16; some Windows editors write one
    /// in UTF-8 too)
    pub bom: bool,
}

/// A character a note's encoding has no bytes for, and the line it is on: why the note can't be
/// saved as it is (but can as UTF-8).
#[derive(Debug)]
pub struct Unencodable {
    pub encoding: Encoding,
    pub shown: String,
    pub line: usize,
}

impl std::fmt::Display for Unencodable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} has no {} (line {})", self.encoding.name(), self.shown, self.line)
    }
}

impl std::error::Error for Unencodable {}

/// The character an error says a note's encoding lacks, if that is what it is about.
pub fn unencodable(e: &Error) -> Option<&Unencodable> {
    e.get_ref()?.downcast_ref()
}

impl Format {
    /// The bytes of a file with `text` (\n line ends, these endings) in this format. A character
    /// the encoding has no bytes for is an error naming it and its line (see `Unencodable`): it
    /// is never dropped or replaced.
    pub fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        let lines = self.endings.join(text);
        let body = if self.bom { format!("\u{feff}{lines}").into() } else { lines };
        self.encoding.encode(&body).map_err(|_| {
            // where in `text` (the endings and the mark can be written in any encoding)
            let at = self.encoding.encode(text).err().unwrap_or(0);
            let c = text[at..].chars().next().unwrap_or('\u{feff}');
            let line = text[..at].matches('\n').count() + 1;
            let shown = if c.is_control() { format!("U+{:04X}", c as u32) } else { format!("“{c}”") };
            Error::new(ErrorKind::InvalidData, Unencodable { encoding: self.encoding, shown, line })
        })
    }

    /// This format for `new`, the text `old` (which it is the format of) after an edit: each line
    /// keeps its own line ending (see `LineEnds::carried`).
    pub fn carried(&self, old: &str, new: &str) -> Format {
        Format { endings: self.endings.carried(old, new), ..self.clone() }
    }
}

/// Text with \n line ends, no byte order mark, and how the file was written (see `Format`).
pub fn read_text(path: &Path) -> std::io::Result<(String, Format)> {
    let (text, encoding) = Encoding::detect(&std::fs::read(path)?);
    let (text, bom) = match text.strip_prefix('\u{feff}') {
        Some(rest) => (rest, true),
        None => (&text[..], false),
    };
    let (text, endings) = LineEnds::split(text);
    Ok((text, Format { endings, encoding, bom }))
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
    pub format: Format,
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

/// What moving notes did to the links in other notes.
#[derive(Debug, Default)]
pub struct Relinked {
    /// notes rewritten
    pub updated: usize,
    /// notes that needed it but could not be written (read-only, a character their encoding lacks, ...)
    pub failed: Vec<String>,
}

pub struct Vault {
    pub root: PathBuf,
    pub notes: IndexMap<String, Note>,
    /// every folder, empty or not ("Movies", "Movies/Old")
    pub folders: BTreeSet<String>,
    by_name: HashMap<String, Vec<String>>,
    /// copies of notes that changed on disk while they were being edited, made before the
    /// edit overwrote them; the app reports and drains these
    pub conflicts: Vec<String>,
}

/// Folded note name -> the notes with that name, shortest path first.
type NameIndex = HashMap<String, Vec<String>>;

/// The note a link target points to in `by_name`, or None when it is unresolved.
fn resolve_in(by_name: &NameIndex, target: &str) -> Option<String> {
    let t = target.trim();
    let t = fold(t.strip_suffix(".md").unwrap_or(t));
    if !t.contains('/') {
        return by_name.get(&t).and_then(|hits| hits.first().cloned());
    }
    let name = note_name(&t);
    by_name
        .get(name)?
        .iter()
        .find(|nid| {
            let low = fold(nid);
            low == t || low.ends_with(&format!("/{t}"))
        })
        .cloned()
}

/// A typed note name without a ".md" the user added (the file gets one anyway).
fn without_md(input: &str) -> &str {
    let input = input.trim();
    match input.len().checked_sub(3) {
        Some(i) if input.is_char_boundary(i) && input[i..].eq_ignore_ascii_case(".md") => &input[..i],
        _ => input,
    }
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

/// `text` with every link still pointing at the note it pointed at before notes moved: links
/// to a moved note follow it to its new id, and a link whose name now finds another note (one
/// renamed to the same name, with a shorter path) is spelled out as a path. `old` resolves
/// links as they were before the move, `vault` as they are after it.
fn rewrite_links(text: &str, old: &NameIndex, moved: &HashMap<String, String>, vault: &Vault) -> String {
    let code = code_ranges(text);
    let in_code = |i: usize| code.iter().any(|&(a, b)| a <= i && i < b);
    // The note a link should now name, if it doesn't already.
    let wanted = |target: &str| -> Option<String> {
        let was = resolve_in(old, target)?;
        match moved.get(&was) {
            Some(new) => Some(new.clone()),
            None => (vault.resolve(target).as_ref() != Some(&was)).then_some(was),
        }
    };
    let mut edits: Vec<(usize, usize, String)> = vec![];
    for c in WIKILINK.captures_iter(text) {
        let g = c.get(1).unwrap();
        let raw = g.as_str();
        let target = link_name(raw);
        if target.is_empty() || in_code(g.start()) {
            continue;
        }
        let Some(new) = wanted(target) else { continue };
        let name = note_name(&new);
        let replacement =
            if target.contains('/') || vault.resolve(name).as_ref() != Some(&new) { new.clone() } else { name.into() };
        let start = g.start() + (raw.len() - raw.trim_start().len());
        edits.push((start, start + target.len(), replacement));
    }
    for c in MDLINK.captures_iter(text) {
        let g = c.get(1).unwrap();
        if g.as_str().contains("://") || in_code(g.start()) {
            continue;
        }
        let path = unquote(g.as_str());
        let Some(new) = wanted(&path[..path.len() - 3]) else { continue };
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
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Stamp { mtime: mtime.map_or(0.0, |d| d.as_secs_f64()), len: meta.len(), ino: meta.ino() }
    }
}

impl Vault {
    pub fn new(root: &Path) -> Vault {
        let root = crate::config::expand_user(root);
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let mut v = Vault {
            root,
            notes: IndexMap::new(),
            folders: BTreeSet::new(),
            by_name: HashMap::new(),
            conflicts: vec![],
        };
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
            let Ok((text, format)) = read_text(&self.path(&nid)) else { continue };
            let links = link_targets(&text);
            self.notes.insert(nid.clone(), Note { id: nid.clone(), text, stamp, links, format });
            changed.insert(nid);
        }
        if !changed.is_empty() {
            self.index();
        }
        changed
    }

    /// Write a note. The file keeps each line's own line ending, its permissions, and its
    /// identity: a symlink is written through, a hard-linked file in place. A file changed on disk
    /// since it was last read is copied aside first (see `conflicts`), so neither version is lost.
    /// It stays in its encoding: text that encoding can't hold is refused (see `Unencodable`), as
    /// is a read-only file.
    pub fn save(&mut self, note_id: &str, text: &str) -> std::io::Result<()> {
        self.save_in(note_id, text, None)
    }

    /// Save a note as UTF-8, whatever encoding its file was in (otherwise as `save`): its line
    /// endings stay. A byte order mark goes with UTF-16, which needs one; UTF-8 doesn't.
    pub fn save_as_utf8(&mut self, note_id: &str, text: &str) -> std::io::Result<()> {
        self.save_in(note_id, text, Some(Encoding::Utf8))
    }

    fn save_in(&mut self, note_id: &str, text: &str, encoding: Option<Encoding>) -> std::io::Result<()> {
        let path = self.path(note_id);
        let (mut format, known) = match self.notes.get(note_id) {
            Some(n) => (n.format.carried(&n.text, text), Some(n.stamp)),
            None => (Format::default(), None),
        };
        if let Some(encoding) = encoding.filter(|&e| e != format.encoding) {
            (format.encoding, format.bom) = (encoding, false);
        }
        let bytes = format.encode(text)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
        let real = if is_link { std::fs::canonicalize(&path)? } else { path.clone() };
        let meta = std::fs::metadata(&real).ok();
        if let Some(m) = &meta {
            if m.permissions().readonly() {
                return Err(Error::new(ErrorKind::PermissionDenied, "the file is read-only"));
            }
            if known != Some(Stamp::of(m)) {
                self.keep_conflict(note_id)?;
            }
        }
        // The new text goes to a file beside the note first. Usually that file replaces the note;
        // a hard-linked note is written in place instead (a new file would split the link), and
        // the side file only proves there is room, so a full disk never leaves the note cut short.
        let file_name = real.file_name().unwrap().to_string_lossy();
        let tmp = real.with_file_name(format!(".{file_name}.tmp"));
        let in_place = meta.as_ref().is_some_and(|m| m.nlink() > 1);
        let written = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(&bytes)?;
            if let Some(m) = &meta {
                f.set_permissions(m.permissions())?;
            }
            f.sync_all()?;
            drop(f);
            if !in_place {
                return std::fs::rename(&tmp, &real);
            }
            std::fs::remove_file(&tmp)?; // (its room is what the longer note needs)
            // Not truncated: the old text stays until it is overwritten.
            let mut f = std::fs::OpenOptions::new().write(true).open(&real)?;
            f.write_all(&bytes)?;
            f.set_len(bytes.len() as u64)?;
            f.sync_all()
        })();
        let _ = std::fs::remove_file(&tmp);
        written?;
        self.put(note_id, text, format);
        let note = self.notes.get_mut(note_id).unwrap();
        note.stamp = std::fs::metadata(&real).map(|m| Stamp::of(&m)).unwrap_or_default();
        Ok(())
    }

    /// Copy a note's file as it is on disk to "Name (conflict <time>)" next to it, and return
    /// the copy's id. Used when the file changed under an edit that is about to replace it.
    pub fn keep_conflict(&mut self, note_id: &str) -> std::io::Result<String> {
        let theirs = std::fs::read(self.path(note_id))?;
        let time = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H%M%S");
        for n in 1.. {
            let suffix = if n == 1 { String::new() } else { format!(" {n}") };
            let copy = format!("{note_id} (conflict {time}{suffix})");
            match std::fs::OpenOptions::new().write(true).create_new(true).open(self.path(&copy)) {
                Ok(mut f) => {
                    f.write_all(&theirs)?;
                    self.conflicts.push(copy.clone());
                    return Ok(copy);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    /// Re-read a note whose file changed since it was last read. Returns false if it is gone.
    fn refresh(&mut self, note_id: &str) -> bool {
        let Ok(meta) = std::fs::metadata(self.path(note_id)) else { return false };
        let stamp = Stamp::of(&meta);
        if self.notes.get(note_id).is_some_and(|n| n.stamp != stamp)
            && let Ok((text, format)) = read_text(&self.path(note_id))
        {
            self.put(note_id, &text, format);
            self.notes.get_mut(note_id).unwrap().stamp = stamp;
        }
        true
    }

    /// Create an empty note file, failing if one is already there (whatever the index says).
    fn create_file(&mut self, note_id: &str) -> std::io::Result<()> {
        let path = self.path(note_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        self.set_text(note_id, "");
        let note = self.notes.get_mut(note_id).unwrap();
        note.stamp = std::fs::metadata(&path).map(|m| Stamp::of(&m)).unwrap_or_default();
        Ok(())
    }

    /// Create an empty note (or return the existing one) and return its id.
    pub fn create(&mut self, name: &str, folder: &str) -> std::io::Result<String> {
        let name = safe_name(name);
        if let Some(existing) = self.resolve(&name) {
            return Ok(existing);
        }
        let nid = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
        if self.notes.contains_key(&nid) {
            return Ok(nid);
        }
        match self.create_file(&nid) {
            Ok(()) => Ok(nid),
            // Made since the last scan, or the same name in another Unicode form or case.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                self.scan();
                self.resolve(&name).ok_or(e)
            }
            Err(e) => Err(e),
        }
    }

    // --- in-memory -----------------------------------------------------------------------
    /// Update a note's text as it is on disk. Returns true if its links changed.
    pub fn set_text(&mut self, note_id: &str, text: &str) -> bool {
        let format = self.notes.get(note_id).map(|n| n.format.carried(&n.text, text)).unwrap_or_default();
        self.put(note_id, text, format)
    }

    /// Update a note's text as it is on disk, and the format it is in there. Returns true if its
    /// links changed.
    fn put(&mut self, note_id: &str, text: &str, format: Format) -> bool {
        let changed = self.set_links(note_id, text);
        let note = self.notes.get_mut(note_id).unwrap();
        (note.text, note.format) = (text.into(), format);
        changed
    }

    /// Update a note's links from text being edited, leaving its text what is on disk (notes are
    /// reopened and renames rewrite links from that). Returns true if its links changed.
    pub fn set_links(&mut self, note_id: &str, text: &str) -> bool {
        if !self.notes.contains_key(note_id) {
            let note = Note {
                id: note_id.into(),
                text: String::new(),
                stamp: Stamp::default(),
                links: vec![],
                format: Format::default(),
            };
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
            self.by_name.entry(fold(note_name(nid))).or_default().push(nid.clone());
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
        // folded: on macOS "Idea" and "idea", or "é" in either Unicode form, are the same file
        let low = fold(id);
        self.notes.keys().any(|k| k != except && fold(k) == low)
            || self.folders.iter().any(|f| f != except && fold(f) == low)
    }

    /// Whether something on disk is in the way of moving `from` to `to` (the same file under
    /// another case or Unicode form is not: that is just a rename of it).
    fn in_the_way(from: &Path, to: &Path) -> bool {
        let Ok(there) = std::fs::symlink_metadata(to) else { return false };
        std::fs::symlink_metadata(from).is_ok_and(|m| (m.dev(), m.ino()) != (there.dev(), there.ino()))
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
        let input = without_md(input);
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let id = if input.contains('/') { path } else { join_id(folder, &path) };
        let exists = || Error::new(ErrorKind::AlreadyExists, format!("“{id}” already exists"));
        if self.taken(&id, "") {
            return Err(exists());
        }
        self.create_file(&id).map_err(|e| if e.kind() == ErrorKind::AlreadyExists { exists() } else { e })?;
        self.add_folders_of(&id);
        Ok(id)
    }

    /// Keep every link pointing at the note it meant before notes moved, saving the notes that
    /// change. Each is re-read first if its file changed since the last scan, so an edit made
    /// meanwhile by another program is kept.
    fn rewrite_all(&mut self, old: &NameIndex, moved: &HashMap<String, String>) -> Relinked {
        let candidates: Vec<String> = self
            .notes
            .iter()
            .filter(|(_, n)| rewrite_links(&n.text, old, moved, self) != n.text)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Relinked::default();
        for id in candidates {
            if !self.refresh(&id) {
                continue;
            }
            let n = &self.notes[&id];
            let text = rewrite_links(&n.text, old, moved, self);
            if text == n.text {
                continue;
            }
            match self.save(&id, &text) {
                Ok(()) => out.updated += 1,
                Err(_) => out.failed.push(id),
            }
        }
        out
    }

    /// Rename (or move) a note. `input` is a new name, or a path when it contains "/".
    /// Links to it are updated. Returns the new id and how many notes were rewritten.
    pub fn rename_note(&mut self, old: &str, input: &str) -> std::io::Result<(String, Relinked)> {
        let input = without_md(input);
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let new = if input.contains('/') { path } else { join_id(parent_of(old), &path) };
        if new == old {
            return Ok((new, Relinked::default()));
        }
        if self.taken(&new, old) || Self::in_the_way(&self.path(old), &self.path(&new)) {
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
        Ok((new.clone(), self.rewrite_all(&before, &moved)))
    }

    /// Rename (or move) a folder with everything in it; links into it are updated.
    /// Returns the new folder id, the notes that moved (old id -> new id), and how many
    /// notes were rewritten.
    pub fn rename_folder(
        &mut self,
        old: &str,
        input: &str,
    ) -> std::io::Result<(String, HashMap<String, String>, Relinked)> {
        let path = clean_path(input).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "type a name"))?;
        let new = if input.contains('/') { path } else { join_id(parent_of(old), &path) };
        if new == old {
            return Ok((new, HashMap::new(), Relinked::default()));
        }
        if new.starts_with(&format!("{old}/")) {
            return Err(Error::new(ErrorKind::InvalidInput, "a folder can't move into itself"));
        }
        if self.taken(&new, old) || Self::in_the_way(&self.root.join(old), &self.root.join(&new)) {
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
        let relinked = self.rewrite_all(&before, &moved);
        Ok((new, moved, relinked))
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
                        let key = format!("{UNRESOLVED}{}", fold(target));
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
    use crate::line_ends::Ending;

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
    fn a_byte_order_mark_is_hidden_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("a", "\u{feff}# Title\r\n\r\n[[b]]\r\n")]);
        assert_eq!(v.notes["a"].text, "# Title\n\n[[b]]\n");
        assert_eq!(v.notes["a"].links, ["b"]);
        v.save("a", "# Title\n\n[[c]]\n").unwrap();
        assert_eq!(std::fs::read(d.path().join("a.md")).unwrap(), "\u{feff}# Title\r\n\r\n[[c]]\r\n".as_bytes());
    }

    #[test]
    fn crlf_files_read_as_lf_and_keep_each_line_s_ending() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("a", "one\r\ntwo\rthree\nfour")]);
        assert_eq!(v.notes["a"].text, "one\ntwo\nthree\nfour");
        v.save("a", "one\ntwo!\nthree\nfour").unwrap();
        assert_eq!(read(d.path(), "a.md"), "one\r\ntwo!\rthree\nfour");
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

    fn read(d: &Path, name: &str) -> String {
        std::fs::read_to_string(d.join(name)).unwrap()
    }

    /// Change a file the way another program would, so its stamp differs even within one tick.
    fn external_write(path: &Path, text: &str) {
        let tmp = path.with_extension("ext");
        std::fs::write(&tmp, text).unwrap();
        std::fs::rename(tmp, path).unwrap();
    }

    #[test]
    fn control_characters_never_reach_a_file_name() {
        assert_eq!(safe_name("a\u{0}b\tc\nd\u{7f}e\u{85}f"), "abcdef");
        assert_eq!(safe_name("\u{0}"), "Untitled");
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[]);
        assert_eq!(v.create("a\u{0}b", "").unwrap(), "ab");
    }

    #[test]
    fn a_link_typed_in_one_unicode_form_finds_a_file_named_in_the_other() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Cafe\u{301}", "PRECIOUS")]); // decomposed, as macOS often names files
        assert_eq!(v.resolve("Café").as_deref(), Some("Cafe\u{301}"));
        assert_eq!(v.create("Café", "").unwrap(), "Cafe\u{301}");
        assert_eq!(read(d.path(), "Cafe\u{301}.md"), "PRECIOUS");
        assert!(v.taken("CAFÉ", ""));
    }

    #[test]
    fn creating_a_note_never_empties_a_file_made_since_the_last_scan() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Home", "")]);
        std::fs::write(d.path().join("Fresh.md"), "theirs").unwrap();
        assert_eq!(v.create("Fresh", "").unwrap(), "Fresh");
        assert_eq!(read(d.path(), "Fresh.md"), "theirs");
        std::fs::write(d.path().join("Typed.md"), "theirs").unwrap();
        assert!(v.create_at("", "Typed").is_err());
        assert_eq!(v.create_at("", "Report.MD").unwrap(), "Report"); // not Report.MD.md
        assert_eq!(read(d.path(), "Typed.md"), "theirs");
    }

    #[test]
    fn a_rename_never_replaces_a_file_the_index_does_not_know() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Home", "mine")]);
        std::fs::write(d.path().join("Target.md"), "theirs").unwrap();
        assert_eq!(v.rename_note("Home", "Target").unwrap_err().kind(), ErrorKind::AlreadyExists);
        assert_eq!((read(d.path(), "Target.md"), read(d.path(), "Home.md")), ("theirs".into(), "mine".into()));
        // The same file under another case is just a rename of it.
        assert_eq!(v.rename_note("Home", "HOME").unwrap().0, "HOME");
        assert_eq!(v.rename_note("HOME", "Start.md").unwrap().0, "Start"); // not Start.md.md
    }

    #[test]
    fn a_save_over_a_file_changed_on_disk_keeps_that_version_too() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Home", "old")]);
        external_write(&d.path().join("Home.md"), "theirs");
        v.save("Home", "mine").unwrap();
        assert_eq!(read(d.path(), "Home.md"), "mine");
        let copy = v.conflicts.pop().unwrap();
        // Named after the local time, to the second.
        let named = regex::Regex::new(r"^Home \(conflict \d{4}-\d{2}-\d{2} \d{6}\)$").unwrap();
        assert!(named.is_match(&copy), "{copy}");
        assert_eq!(read(d.path(), &format!("{copy}.md")), "theirs");
        v.save("Home", "mine again").unwrap(); // nothing changed under it this time
        assert!(v.conflicts.is_empty());
    }

    #[test]
    fn a_rename_rewrites_links_in_the_file_as_it_is_now() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Home", ""), ("Other", "see [[Home]]\n")]);
        external_write(&d.path().join("Other.md"), "see [[Home]]\nEXTERNAL EDIT\n");
        let (_, r) = v.rename_note("Home", "Start").unwrap();
        assert_eq!(r.updated, 1);
        assert_eq!(read(d.path(), "Other.md"), "see [[Start]]\nEXTERNAL EDIT\n");
        assert!(v.conflicts.is_empty());
    }

    #[test]
    fn a_rename_that_cannot_rewrite_a_note_still_happens_and_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Other", ""), ("Locked/Ref", "[[Other]]")]);
        std::fs::set_permissions(d.path().join("Locked/Ref.md"), std::fs::Permissions::from_mode(0o444)).unwrap();
        let (new, r) = v.rename_note("Other", "Start").unwrap();
        assert_eq!((new.as_str(), r.updated, r.failed), ("Start", 0, vec!["Locked/Ref".to_string()]));
        assert!(v.notes.contains_key("Start") && !v.notes.contains_key("Other"));
    }

    #[test]
    fn a_name_taken_by_a_rename_does_not_steal_links_meant_for_another_note() {
        let d = tempfile::tempdir().unwrap();
        let mut v = make(d.path(), &[("Notes/Plan", ""), ("Draft", ""), ("Ref", "see [[Plan]]\n")]);
        v.rename_note("Draft", "Plan").unwrap();
        assert_eq!(read(d.path(), "Ref.md"), "see [[Notes/Plan]]\n");
        assert_eq!(v.resolve("Notes/Plan").as_deref(), Some("Notes/Plan"));
    }

    #[test]
    fn saving_keeps_line_endings_and_the_file_s_encoding() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Win.md"), "a\r\nsee [[Home]]\r\n").unwrap();
        std::fs::write(d.path().join("Latin.md"), b"caf\xe9 see [[Home]]\n").unwrap();
        let mut v = make(d.path(), &[("Home", "")]);
        assert_eq!(v.notes["Win"].text, "a\nsee [[Home]]\n");
        assert_eq!(v.notes["Latin"].text, "café see [[Home]]\n");
        assert_eq!(v.notes["Latin"].format.encoding, Encoding::Windows1252);
        let (_, r) = v.rename_note("Home", "Début").unwrap();
        assert_eq!((r.updated, r.failed.len()), (2, 0));
        assert_eq!(read(d.path(), "Win.md"), "a\r\nsee [[Début]]\r\n");
        assert_eq!(std::fs::read(d.path().join("Latin.md")).unwrap(), b"caf\xe9 see [[D\xe9but]]\n");
        v.save("Win", "one\ntwo\n").unwrap();
        assert_eq!(read(d.path(), "Win.md"), "one\r\ntwo\r\n");
    }

    /// Tiny xorshift, so the random files are the same every run.
    fn random_bytes(seed: &mut u64, len: usize) -> Vec<u8> {
        (0..len)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                (*seed >> 24) as u8
            })
            .collect()
    }

    #[test]
    fn any_bytes_read_and_encode_back_exactly() {
        let every: Vec<u8> = (0..=255).collect();
        let (text, encoding) = Encoding::detect(&every);
        assert_eq!(encoding, Encoding::Windows1252);
        assert_eq!(text.chars().count(), 256);
        assert_eq!(text.chars().collect::<HashSet<char>>().len(), 256, "each byte is its own character");
        assert_eq!(encoding.encode(&text).unwrap(), every);
        let mut seed = 0x2545_f491_4f6c_dd1d;
        for n in 0..3000 {
            let mut bytes = random_bytes(&mut seed, n % 200);
            if n % 3 == 0 {
                let bom: &[u8] = [&b"\xff\xfe"[..], b"\xfe\xff", b"\xef\xbb\xbf"][n % 9 / 3];
                bytes.splice(0..0, bom.iter().copied());
            }
            let (text, encoding) = Encoding::detect(&bytes);
            assert_eq!(encoding.encode(&text).unwrap(), bytes, "{encoding:?} {bytes:?}");
        }
    }

    #[test]
    fn a_note_saved_without_changes_is_the_same_file() {
        let d = tempfile::tempdir().unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        let mut files = vec![];
        for n in 0..300 {
            // any bytes, with line ends of every kind, mixed: \n, \r\n and a lone \r
            let mut bytes = random_bytes(&mut seed, n * 3);
            for (i, b) in bytes.iter_mut().enumerate().filter(|(i, _)| i % 7 == n % 7) {
                *b = b"\r\n\r"[i % 3];
            }
            if n % 4 == 0 {
                // as UTF-8 or UTF-16 text, not just bytes (which are almost always Windows-1252)
                let text: String = String::from_utf8_lossy(&bytes).into_owned();
                bytes = match n % 16 {
                    0 => text.into_bytes(),
                    4 => format!("\u{feff}{text}").into_bytes(),
                    8 => format!("\u{feff}{text}").encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    _ => format!("\u{feff}{text}").encode_utf16().flat_map(u16::to_be_bytes).collect(),
                };
            }
            std::fs::write(d.path().join(format!("n{n}.md")), &bytes).unwrap();
            files.push(bytes);
        }
        let mut v = Vault::new(d.path());
        for (n, bytes) in files.iter().enumerate() {
            let id = format!("n{n}");
            let text = v.notes[&id].text.clone();
            assert!(!text.contains('\r'));
            assert_eq!(&v.notes[&id].format.encode(&text).unwrap(), bytes);
            v.save(&id, &text).unwrap();
            assert_eq!(&std::fs::read(v.path(&id)).unwrap(), bytes, "{:?}", v.notes[&id].format);
        }
    }

    /// A random note as (line, its ending) pairs: each line starts with its number, so no two are
    /// the same, and ends in \n, \r\n or \r; the last one in nothing (it may be empty: the file
    /// then ends with a line break).
    fn random_lines(seed: &mut u64, alphabet: &[&str]) -> Vec<(String, &'static str)> {
        let mut pick = |n: usize| random_bytes(seed, 1)[0] as usize % n;
        let count = 1 + pick(30);
        let mut lines: Vec<(String, &str)> = (0..count)
            .map(|i| {
                let text: String = (0..pick(8)).map(|_| alphabet[pick(alphabet.len())]).collect();
                (format!("{i}{text}"), ["\n", "\r\n", "\r"][pick(3)])
            })
            .collect();
        if pick(2) == 0 {
            lines.push((String::new(), ""));
        } else {
            lines.last_mut().unwrap().1 = "";
        }
        lines
    }

    fn file_of(lines: &[(String, &str)], encoding: Encoding, bom: bool) -> Vec<u8> {
        let text: String = lines.iter().map(|(l, e)| format!("{l}{e}")).collect();
        encoding.encode(&format!("{}{text}", if bom { "\u{feff}" } else { "" })).unwrap()
    }

    #[test]
    fn an_edit_changes_only_the_lines_it_touches() {
        let d = tempfile::tempdir().unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1d;
        let kinds = [
            (Encoding::Utf8, false),
            (Encoding::Utf8, true),
            (Encoding::Utf16Le, true),
            (Encoding::Utf16Be, true),
            (Encoding::Windows1252, false),
        ];
        for n in 0..200 {
            let (encoding, bom) = kinds[n % kinds.len()];
            let alphabet: &[&str] = if encoding == Encoding::Windows1252 {
                &["a", " ", "é", "€", "“"]
            } else {
                &["a", " ", "é", "日", "😀"]
            };
            let mut lines = random_lines(&mut seed, alphabet);
            let id = format!("n{n}");
            std::fs::write(d.path().join(format!("{id}.md")), file_of(&lines, encoding, bom)).unwrap();
            let mut v = Vault::new(d.path());
            // a new line ends in the file's most common ending, the first of them if two are as common
            let ends: Vec<&str> = lines[..lines.len() - 1].iter().map(|l| l.1).collect();
            let count = |e: &str| ends.iter().filter(|&&x| x == e).count();
            let first = |e: &str| ends.iter().position(|&x| x == e).unwrap_or(usize::MAX);
            let usual = ["\n", "\r\n", "\r"]
                .into_iter()
                .max_by_key(|&e| (count(e), std::cmp::Reverse(first(e))))
                .filter(|_| !ends.is_empty())
                .unwrap_or("\n");
            for step in 0..6 {
                let mut pick = |k: usize| random_bytes(&mut seed, 1)[0] as usize % k;
                let last = lines.len() - 1;
                let fresh = format!("{step}:new");
                match step % 3 {
                    // one line edited: it keeps its ending, and nothing else changes
                    0 => lines[pick(last + 1)].0 = format!("{step}:edited"),
                    // a line inserted, another far from it edited, a third deleted
                    1 => {
                        let i = pick(last + 1);
                        lines.insert(i, (fresh, usual));
                        if let Some(j) = (0..lines.len()).find(|&j| j + 2 < i || j > i + 2) {
                            lines[j].0 = format!("{step}:edited");
                        }
                        if let Some(k) = (0..lines.len() - 1).rev().find(|&k| k + 2 < i || k > i + 2) {
                            lines.remove(k);
                        }
                    }
                    // a line typed after the last one: that one gets the usual ending
                    _ => {
                        lines.last_mut().unwrap().1 = usual;
                        lines.push((fresh, ""));
                    }
                }
                let text: String =
                    lines.iter().map(|(l, e)| format!("{l}{}", if e.is_empty() { "" } else { "\n" })).collect();
                v.save(&id, &text).unwrap();
                assert_eq!(std::fs::read(v.path(&id)).unwrap(), file_of(&lines, encoding, bom), "{n} {step} {lines:?}");
            }
        }
    }

    #[test]
    fn saving_as_utf8_keeps_the_line_endings_and_drops_utf16_s_mark() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Old.md"), b"caf\xe9\r\nmac\rend").unwrap();
        let le: Vec<u8> = "\u{feff}a\r\nb\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(d.path().join("Le.md"), le).unwrap();
        let mut v = Vault::new(d.path());
        let e = v.save("Old", "café 😀\nmac\nend").unwrap_err();
        let why = unencodable(&e).unwrap();
        assert_eq!((why.encoding, why.shown.as_str(), why.line), (Encoding::Windows1252, "“😀”", 1));
        v.save_as_utf8("Old", "café 😀\nmac\nend").unwrap();
        assert_eq!(std::fs::read(d.path().join("Old.md")).unwrap(), "café 😀\r\nmac\rend".as_bytes());
        assert_eq!(v.notes["Old"].format.encoding, Encoding::Utf8);
        v.save("Old", "café 😀\nmac!\nend").unwrap(); // UTF-8 from now on
        assert_eq!(std::fs::read(d.path().join("Old.md")).unwrap(), "café 😀\r\nmac!\rend".as_bytes());
        v.save_as_utf8("Le", "a\nb\n").unwrap();
        assert_eq!(std::fs::read(d.path().join("Le.md")).unwrap(), b"a\r\nb\n");
    }

    #[test]
    fn windows_1252_shows_its_punctuation_and_saves_edits_in_it() {
        assert_eq!(Encoding::detect(b"\x80\x85\x8a\x91\x92\x93\x94\x96\x97\x99\x9f\xe9").0, "€…Š‘’“”–\u{2014}™Ÿé");
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Old.md"), b"\x93Hi\x94 \x81\x8d\x8f\x90\x9d\r\n").unwrap();
        let mut v = Vault::new(d.path());
        let f = &v.notes["Old"].format;
        assert_eq!((f.encoding, f.endings.usual, f.bom), (Encoding::Windows1252, Ending::CrLf, false));
        let text = v.notes["Old"].text.replace("Hi", "Où ça, 5 €");
        v.save("Old", &text).unwrap();
        assert_eq!(
            std::fs::read(d.path().join("Old.md")).unwrap(),
            b"\x93O\xf9 \xe7a, 5 \x80\x94 \x81\x8d\x8f\x90\x9d\r\n"
        );
    }

    #[test]
    fn a_character_the_encoding_lacks_is_refused_by_name_and_the_file_kept() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Old.md"), b"caf\xe9\r\n[[Home]]\r\n").unwrap();
        let mut v = make(d.path(), &[("Home", "")]);
        let refused = |v: &mut Vault, text: &str| v.save("Old", text).unwrap_err();
        let e = refused(&mut v, "café\nsmile 😀\n");
        assert_eq!((e.kind(), e.to_string()), (ErrorKind::InvalidData, "Windows-1252 has no “😀” (line 2)".into()));
        let e = refused(&mut v, "a\u{80}");
        assert_eq!(e.to_string(), "Windows-1252 has no U+0080 (line 1)");
        assert_eq!(std::fs::read(d.path().join("Old.md")).unwrap(), b"caf\xe9\r\n[[Home]]\r\n");
        assert_eq!(v.notes["Old"].text, "café\n[[Home]]\n");
        // a rename to a name the file can't hold leaves the link as it was, and says so
        let (_, r) = v.rename_note("Home", "日本").unwrap();
        assert_eq!(r.failed, ["Old"]);
        assert_eq!(std::fs::read(d.path().join("Old.md")).unwrap(), b"caf\xe9\r\n[[Home]]\r\n");
    }

    #[test]
    fn utf16_with_a_byte_order_mark_is_read_and_saved_as_utf16() {
        let d = tempfile::tempdir().unwrap();
        let le = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let be = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_be_bytes).collect() };
        std::fs::write(d.path().join("Le.md"), le("\u{feff}日本\r\n[[Be]] 😀\r\n")).unwrap();
        std::fs::write(d.path().join("Be.md"), be("\u{feff}x [[Le]]")).unwrap();
        // not UTF-16 after all: odd length, a lone surrogate; read byte by byte instead
        std::fs::write(d.path().join("Odd.md"), b"\xff\xfeab\x00").unwrap();
        std::fs::write(d.path().join("Lone.md"), b"\xff\xfe\x00\xd8a\x00").unwrap();
        let mut v = Vault::new(d.path());
        assert_eq!(v.notes["Le"].text, "日本\n[[Be]] 😀\n");
        assert_eq!(v.notes["Le"].links, ["Be"]);
        assert_eq!(v.notes["Be"].text, "x [[Le]]");
        let f = &v.notes["Le"].format;
        assert_eq!((f.encoding, f.endings.usual, f.bom), (Encoding::Utf16Le, Ending::CrLf, true));
        assert_eq!(v.notes["Be"].format.encoding, Encoding::Utf16Be);
        assert_eq!(v.notes["Odd"].format.encoding, Encoding::Windows1252);
        assert_eq!(v.notes["Lone"].format.encoding, Encoding::Windows1252);
        assert_eq!(v.backlinks("Le"), ["Be"]);
        v.save("Le", "日本\n[[Be]] 😀 ✓\n").unwrap();
        assert_eq!(std::fs::read(d.path().join("Le.md")).unwrap(), le("\u{feff}日本\r\n[[Be]] 😀 ✓\r\n"));
        let (_, r) = v.rename_note("Le", "Gauche").unwrap();
        assert_eq!(r.updated, 1);
        assert_eq!(std::fs::read(d.path().join("Be.md")).unwrap(), be("\u{feff}x [[Gauche]]"));
    }

    #[test]
    fn a_byte_order_mark_before_bytes_that_are_not_utf8_is_kept_as_bytes() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.md"), b"\xef\xbb\xbfcaf\xe9").unwrap();
        let mut v = Vault::new(d.path());
        assert_eq!(v.notes["a"].text, "\u{ef}\u{bb}\u{bf}café");
        v.save("a", "\u{ef}\u{bb}\u{bf}café!").unwrap();
        assert_eq!(std::fs::read(d.path().join("a.md")).unwrap(), b"\xef\xbb\xbfcaf\xe9!");
    }

    #[test]
    fn saving_keeps_the_file_s_identity_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let real = outside.path().join("real.md");
        std::fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, d.path().join("Linked.md")).unwrap();
        let mut v = make(d.path(), &[("Private", "x"), ("Shared", "x"), ("Locked", "x")]);
        let mode = |name: &str| std::fs::metadata(d.path().join(name)).unwrap().permissions().mode() & 0o777;
        let chmod = |name: &str, m: u32| {
            std::fs::set_permissions(d.path().join(name), std::fs::Permissions::from_mode(m)).unwrap()
        };
        std::fs::hard_link(d.path().join("Shared.md"), outside.path().join("other-name.md")).unwrap();
        chmod("Private.md", 0o600);
        chmod("Locked.md", 0o444);
        v.scan();

        v.save("Linked", "through the link").unwrap();
        assert!(std::fs::symlink_metadata(d.path().join("Linked.md")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "through the link");
        v.save("Private", "secret").unwrap();
        assert_eq!(mode("Private.md"), 0o600);
        v.save("Shared", "both names").unwrap();
        assert_eq!(std::fs::read_to_string(outside.path().join("other-name.md")).unwrap(), "both names");
        v.save("Shared", "both").unwrap(); // written in place, so cut to the shorter text
        assert_eq!(std::fs::read_to_string(outside.path().join("other-name.md")).unwrap(), "both");
        assert_eq!(v.save("Locked", "y").unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(read(d.path(), "Locked.md"), "x");
        assert!(v.conflicts.is_empty());
        let mut files = std::fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        files.sort();
        assert_eq!(files, ["Linked.md", "Locked.md", "Private.md", "Shared.md"]); // no side files left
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
        assert_eq!((new.as_str(), updated.updated), ("Notes/Big Idea", 1));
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
        assert_eq!((new.as_str(), moved.len(), updated.updated), ("Archive", 2, 1));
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
