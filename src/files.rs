//! File browser: the vault's folders and notes as a collapsible tree, under the graph.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::clock;
use crate::editor::text_width;
use crate::kitty::Mouse;
use crate::plural;
use crate::screen::{Style, Surface};
use crate::theme::{Rgb, Theme};
use crate::vault::{Vault, note_name};

/// s, highlight on notes that just appeared
pub const FLASH: f64 = 1.2;

/// a when u = 0, b when u = 1.
fn mix(a: Rgb, b: Rgb, u: f64) -> Rgb {
    std::array::from_fn(|i| (a[i] as f64 + (b[i] as f64 - a[i] as f64) * u).round() as u8)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub depth: usize,
    /// note id, or folder path
    pub key: String,
    pub label: String,
    pub folder: bool,
    pub count: usize,
}

impl Row {
    /// A folder and a note may share a name.
    #[cfg(test)]
    pub fn id(&self) -> (bool, &str) {
        (self.folder, &self.key)
    }
}

#[derive(Default)]
pub struct FileTree {
    pub expanded: HashSet<String>,
    pub rows: Vec<Row>,
    pub top: usize,
    /// keyboard cursor
    pub sel: usize,
    pub focused: bool,
    pub active: Option<String>,
    /// notes linked to/from the active one
    pub linked: HashSet<String>,
    /// note under the mouse
    pub hover: Option<String>,
    pub born: HashMap<String, f64>,
    known: Option<HashSet<String>>,
    pub h: usize,
    pub w: usize,
}

fn lower_key(s: &str) -> String {
    s.to_lowercase()
}

impl FileTree {
    // --- model ---------------------------------------------------------------------------
    /// Rebuild rows from the vault; notes that appeared since last time flash briefly.
    pub fn refresh(&mut self, vault: &Vault) {
        let ids: HashSet<String> = vault.notes.keys().cloned().collect();
        if let Some(known) = &self.known {
            let now = clock::now();
            let fresh: Vec<String> = ids.difference(known).cloned().collect();
            for nid in fresh {
                self.born.insert(nid.clone(), now);
                self.reveal(&nid);
            }
        }
        // folder -> (subfolders, notes)
        let mut children: HashMap<String, (BTreeSet<String>, Vec<String>)> = HashMap::new();
        for nid in &ids {
            let parts: Vec<&str> = nid.split('/').collect();
            for d in 0..parts.len() - 1 {
                let (parent, folder) = (parts[..d].join("/"), parts[..=d].join("/"));
                children.entry(parent).or_default().0.insert(folder);
            }
            children.entry(parts[..parts.len() - 1].join("/")).or_default().1.push(nid.clone());
        }
        // Folders without notes show too (a new folder is empty).
        for folder in &vault.folders {
            let parts: Vec<&str> = folder.split('/').collect();
            for d in 0..parts.len() {
                let (parent, f) = (parts[..d].join("/"), parts[..=d].join("/"));
                children.entry(parent).or_default().0.insert(f);
            }
        }
        self.known = Some(ids);

        fn count(children: &HashMap<String, (BTreeSet<String>, Vec<String>)>, folder: &str) -> usize {
            children
                .get(folder)
                .map_or(0, |(subs, notes)| notes.len() + subs.iter().map(|f| count(children, f)).sum::<usize>())
        }
        fn walk(
            children: &HashMap<String, (BTreeSet<String>, Vec<String>)>,
            expanded: &HashSet<String>,
            folder: &str,
            depth: usize,
            rows: &mut Vec<Row>,
        ) {
            let Some((subs, notes)) = children.get(folder) else { return };
            let mut subs: Vec<&String> = subs.iter().collect();
            subs.sort_by_cached_key(|s| (lower_key(s), (*s).clone()));
            for f in subs {
                rows.push(Row {
                    depth,
                    key: f.clone(),
                    label: note_name(f).into(),
                    folder: true,
                    count: count(children, f),
                });
                if expanded.contains(f) {
                    walk(children, expanded, f, depth + 1, rows);
                }
            }
            let mut notes: Vec<&String> = notes.iter().collect();
            notes.sort_by_cached_key(|s| (lower_key(s), (*s).clone()));
            for nid in notes {
                rows.push(Row { depth, key: nid.clone(), label: note_name(nid).into(), folder: false, count: 0 });
            }
        }
        let mut rows = vec![];
        walk(&children, &self.expanded, "", 0, &mut rows);
        let sel_id = self.rows.get(self.sel).map(|r| (r.folder, r.key.clone()));
        self.rows = rows;
        self.sel = sel_id
            .and_then(|(f, k)| self.rows.iter().position(|r| r.folder == f && r.key == k))
            .unwrap_or_else(|| self.sel.min(self.rows.len().saturating_sub(1)));
    }

    /// The selected row: (is a folder, key).
    pub fn selected(&self) -> Option<(bool, String)> {
        self.rows.get(self.sel).map(|r| (r.folder, r.key.clone()))
    }

    /// Where new notes and folders go: the selected folder, or the selected note's folder.
    pub fn target_folder(&self) -> String {
        match self.rows.get(self.sel) {
            Some(r) if r.folder => r.key.clone(),
            Some(r) => crate::vault::parent_of(&r.key).to_string(),
            None => String::new(),
        }
    }

    /// A folder was renamed: keep it (and folders inside it) unfolded under the new name.
    pub fn rename_folder(&mut self, old: &str, new: &str) {
        let prefix = format!("{old}/");
        self.expanded = self
            .expanded
            .iter()
            .map(|f| {
                if f == old {
                    new.to_string()
                } else if let Some(rest) = f.strip_prefix(&prefix) {
                    format!("{new}/{rest}")
                } else {
                    f.clone()
                }
            })
            .collect();
    }

    /// Select a row by id, unfolding its folders.
    pub fn select(&mut self, vault: &Vault, folder: bool, key: &str) {
        self.reveal(key); // unfold the folders it is in
        self.refresh(vault);
        if let Some(i) = self.rows.iter().position(|r| r.folder == folder && r.key == key) {
            self.sel = i;
            self.scroll_to(i);
        }
    }

    fn reveal(&mut self, nid: &str) {
        let parts: Vec<&str> = nid.split('/').collect();
        for d in 1..parts.len() {
            self.expanded.insert(parts[..d].join("/"));
        }
    }

    pub fn set_active(&mut self, vault: &Vault, nid: Option<&str>, linked: HashSet<String>) {
        self.linked = linked;
        if nid == self.active.as_deref() {
            return;
        }
        self.active = nid.map(String::from);
        if let Some(nid) = nid {
            self.reveal(nid);
            self.refresh(vault);
            if let Some(i) = self.rows.iter().position(|r| !r.folder && r.key == nid) {
                self.sel = i;
                self.scroll_to(i);
            }
        }
    }

    fn scroll_to(&mut self, i: usize) {
        let body = self.h.saturating_sub(1).max(1);
        if i < self.top {
            self.top = i;
        } else if i >= self.top + body {
            self.top = i + 1 - body;
        }
        self.clamp();
    }

    fn clamp(&mut self) {
        let body = self.h.saturating_sub(1).max(1);
        self.top = self.top.min(self.rows.len().saturating_sub(body));
    }

    pub fn animating(&mut self) -> bool {
        let now = clock::now();
        self.born.retain(|_, t| now - *t < FLASH);
        !self.born.is_empty()
    }

    // --- drawing -------------------------------------------------------------------------
    pub fn draw(&mut self, s: &mut Surface, vault: &Vault, t: &Theme, dragging: bool) {
        (self.w, self.h) = (s.w as usize, s.h as usize);
        self.clamp();
        let base = t.base();
        let rule = Style::new(if dragging { t.accent } else { t.divider }, base);
        s.fill(0, 0, s.w, rule, '─');
        let title = Style::new(if self.focused { t.accent } else { t.files_muted }, base).bold(self.focused);
        // " Files 34 notes ", or shorter in a narrow pane: never a word cut, a space before the rule
        let n = vault.notes.len();
        let count = [format!("{} ", plural(n, "note")), format!("{n} "), String::new()];
        if let Some(count) = count.iter().find(|c| 2 + 7 + text_width(c) as i32 <= s.w) {
            let x = s.put(2, 0, " Files ", title, None);
            s.put(x, 0, count, Style::new(t.files_faint, base), None);
        }
        let now = clock::now();
        for y in 1..s.h {
            let i = self.top + y as usize - 1;
            let Some(r) = self.rows.get(i) else { break };
            let mut bg = base;
            let mut fg = t.files_foreground;
            let active = !r.folder && Some(&r.key) == self.active.as_ref();
            if active {
                bg = t.bg(t.files_active);
            } else if self.focused && i == self.sel {
                bg = t.bg(t.files_cursor);
            } else if let Some(born) = self.born.get(&r.key).filter(|_| !r.folder) {
                // Fade from the accent. A transparent background can't be blended, so the text is.
                let k = (1.0 - (now - born) / FLASH).max(0.0) * 0.8;
                match base {
                    None => fg = mix(t.accent, fg, 1.0 - k),
                    Some(b) => bg = Some(mix(t.accent, b, 1.0 - k)),
                }
            }
            s.fill(0, y, s.w, Style::new(fg, bg), ' ');
            let x = 1 + 2 * r.depth as i32;
            if r.folder {
                let arrow = if self.expanded.contains(&r.key) { "▾ " } else { "▸ " };
                let x = s.put(x, y, arrow, Style::new(t.files_muted, bg), None);
                let x = s.put_fit(x, y, &r.label, Style::new(fg, bg).bold(true), s.w - 1);
                let cnt = r.count.to_string();
                if x + 2 + (cnt.len() as i32) < s.w {
                    s.put(s.w - 1 - cnt.len() as i32, y, &cnt, Style::new(t.files_faint, bg), None);
                }
            } else {
                let hovered = Some(&r.key) == self.hover.as_ref();
                if active || hovered {
                    fg = t.files_bright;
                }
                if !active && self.linked.contains(&r.key) {
                    fg = t.link;
                }
                s.put_fit(x + 2, y, &r.label, Style::new(fg, bg).underline(hovered), s.w - 1);
            }
        }
        let body = (s.h - 1).max(0) as usize;
        if self.rows.len() > body && body > 0 {
            // scrollbar
            let size = (body * body / self.rows.len()).max(1);
            let pos = (body - size) * self.top / (self.rows.len() - body).max(1);
            for y in 0..size {
                s.put(s.w - 1, (1 + pos + y) as i32, "▐", Style::new(t.files_faint, base), None);
            }
        }
    }

    // --- input ---------------------------------------------------------------------------
    /// Open a note, or toggle a folder. Returns the note id to open.
    pub fn activate(&mut self, vault: &Vault, i: usize) -> Option<String> {
        let r = self.rows.get(i)?.clone();
        self.sel = i;
        if !r.folder {
            return Some(r.key);
        }
        if !self.expanded.remove(&r.key) {
            self.expanded.insert(r.key);
        }
        self.refresh(vault);
        None
    }

    pub fn on_key(&mut self, vault: &Vault, key: &str) -> Option<String> {
        if self.rows.is_empty() {
            return None;
        }
        let r = self.rows[self.sel].clone();
        let last = self.rows.len() - 1;
        match key {
            "down" | "j" | "ctrl+n" => self.sel = (self.sel + 1).min(last),
            "up" | "k" | "ctrl+p" => self.sel = self.sel.saturating_sub(1),
            "pagedown" => self.sel = (self.sel + self.h.saturating_sub(2).max(1)).min(last),
            "pageup" => self.sel = self.sel.saturating_sub(self.h.saturating_sub(2).max(1)),
            "home" | "g" => self.sel = 0,
            "end" | "G" => self.sel = last,
            "enter" | " " | "l" => return self.activate(vault, self.sel),
            "right" if r.folder && !self.expanded.contains(&r.key) => return self.activate(vault, self.sel),
            "left" | "h" => {
                if r.folder && self.expanded.contains(&r.key) {
                    self.expanded.remove(&r.key);
                    self.refresh(vault);
                } else if let Some((parent, _)) = r.key.rsplit_once('/') {
                    // jump to the parent folder
                    if let Some(i) = self.rows.iter().position(|row| row.folder && row.key == parent) {
                        self.sel = i;
                    }
                }
            }
            _ => {}
        }
        self.scroll_to(self.sel);
        None
    }

    /// Mouse in the tree (row 0 is the title rule). Returns a note id to open.
    pub fn on_mouse(&mut self, vault: &Vault, m: Mouse, row: i32) -> Option<String> {
        let i = self.top as i64 + row as i64 - 1;
        if m.wheel != 0 {
            self.top = (self.top as i64 - 3 * m.wheel as i64).max(0) as usize;
            self.clamp();
            return None;
        }
        let r = if row >= 1 && i >= 0 { self.rows.get(i as usize) } else { None };
        if m.motion {
            self.hover = r.filter(|r| !r.folder).map(|r| r.key.clone());
            return None;
        }
        if m.press && m.button == 0 && r.is_some() {
            return self.activate(vault, i as usize);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(dir: &std::path::Path, names: &[&str]) -> Vault {
        for n in names {
            let p = dir.join(format!("{n}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        Vault::new(dir)
    }

    fn labels(t: &FileTree) -> Vec<String> {
        t.rows
            .iter()
            .map(|r| format!("{}{}{}", "  ".repeat(r.depth), r.label, if r.folder { "/" } else { "" }))
            .collect()
    }

    #[test]
    fn tree_folders_first_and_folding() {
        let d = tempfile::tempdir().unwrap();
        let v = vault(d.path(), &["b", "A/x", "A/Sub/y", "C/z"]);
        let mut t = FileTree::default();
        t.refresh(&v);
        assert_eq!(labels(&t), ["A/", "C/", "b"]);
        t.activate(&v, 0);
        assert_eq!(labels(&t), ["A/", "  Sub/", "  x", "C/", "b"]);
        t.sel = 2;
        t.on_key(&v, "left"); // on a note: jump to its folder
        assert_eq!(t.sel, 0);
        t.on_key(&v, "left"); // on an open folder: fold it
        assert_eq!(labels(&t), ["A/", "C/", "b"]);
    }

    #[test]
    fn active_note_is_revealed_and_new_notes_flash() {
        let d = tempfile::tempdir().unwrap();
        let mut v = vault(d.path(), &["A/Sub/y", "b"]);
        let mut t = FileTree::default();
        t.refresh(&v);
        t.set_active(&v, Some("A/Sub/y"), HashSet::new());
        assert!(labels(&t).contains(&"    y".to_string()));
        assert_eq!(t.rows[t.sel].key, "A/Sub/y");
        v.create("fresh", "").unwrap();
        t.refresh(&v);
        assert!(t.born.contains_key("fresh") && t.animating());
    }

    #[test]
    fn folder_and_note_with_the_same_name_are_distinct() {
        let d = tempfile::tempdir().unwrap();
        let v = vault(d.path(), &["Movies", "Movies/Alien"]);
        let mut t = FileTree::default();
        t.refresh(&v);
        t.set_active(&v, Some("Movies"), HashSet::new());
        assert_eq!(t.rows[t.sel].id(), (false, "Movies"));
        t.set_active(&v, Some("Movies/Alien"), HashSet::new());
        t.sel = 1;
        t.on_key(&v, "left");
        assert_eq!(t.rows[t.sel].id(), (true, "Movies"));
    }

    #[test]
    fn new_note_flash_fades_the_text_when_transparent() {
        let d = tempfile::tempdir().unwrap();
        let mut v = vault(d.path(), &["a"]);
        let mut tree = FileTree::default();
        tree.refresh(&v);
        std::fs::write(d.path().join("b.md"), "").unwrap();
        v.scan();
        tree.refresh(&v);
        for transparent in [false, true] {
            let t = Theme { transparent, ..Theme::default() };
            let mut s = Surface::new(0, 0, 20, 4, Style::default());
            tree.draw(&mut s, &v, &t, false);
            let y = (0..4).find(|&y| s.row_text(y).trim() == "b").unwrap();
            let st = s.rows[y][3].1;
            if transparent {
                assert!(st.bg.is_none() && st.fg != Some(Theme::default().files_foreground));
            } else {
                assert!(st.bg != Some(Theme::default().background) && st.fg == Some(Theme::default().files_foreground));
            }
        }
    }
}
