//! New notes and folders, renaming (with the links that point at them) and trash: the
//! prompts that ask, and what their answers do.

use std::collections::HashMap;

use crate::pane::PromptKind;
use crate::plural;
use crate::vault::{Relinked, note_name};

use super::{App, Focus, short, strerror};

fn renamed(new: &str, r: &Relinked) -> String {
    let mut msg = format!("Renamed to “{new}”");
    if r.updated > 0 {
        msg += &format!(" · links updated in {}", plural(r.updated, "note"));
    }
    match r.failed.as_slice() {
        [] => {}
        [one] => msg += &format!(" · couldn't update the links in “{one}”"),
        many => msg += &format!(" · couldn't update the links in {}", plural(many.len(), "note")),
    }
    msg
}

impl App {
    /// Ask for a name (or a yes/no) for a file operation on the file browser's selection.
    pub(super) fn ask(&mut self, op: char) {
        let folder = self.files.target_folder();
        let place = if folder.is_empty() { "the vault".to_string() } else { format!("“{folder}”") };
        match (op, self.files.selected()) {
            ('a', _) => self.pane.open_prompt(PromptKind::NewNote(folder), &format!("New note in {place}"), ""),
            ('A', _) => self.pane.open_prompt(PromptKind::NewFolder(folder), &format!("New folder in {place}"), ""),
            ('r', Some((is_folder, key))) => {
                let title = format!("Rename “{}”", note_name(&key));
                self.pane.open_prompt(
                    PromptKind::Rename { folder: is_folder, key: key.clone() },
                    &title,
                    note_name(&key),
                );
            }
            ('d', Some((is_folder, key))) => {
                let what = if is_folder { "folder" } else { "note" };
                let title = format!("Move the {what} “{}” to .trash?", note_name(&key));
                self.pane.open_prompt(PromptKind::Trash { folder: is_folder, key }, &title, "");
            }
            _ => {}
        }
    }

    /// The answer to a prompt. On success the prompt closes; on failure it shows why.
    pub(super) fn answer(&mut self, kind: PromptKind, input: &str) {
        if !matches!(kind, PromptKind::Utf8 { .. }) {
            self.save(); // file operations work on what is on disk
        }
        let result: std::io::Result<String> = match kind {
            PromptKind::Utf8 { .. } => self.save_as_utf8(),
            PromptKind::Saved(path) => open_file(&path).map(|()| format!("Opened {}", short(&path))),
            PromptKind::NewNote(folder) => self.vault.create_at(&folder, input).map(|nid| {
                self.resync(self.pane.note.clone().as_deref());
                self.set_focus(Focus::Editor);
                self.open(&nid, true);
                format!("Created “{nid}”")
            }),
            PromptKind::NewFolder(parent) => {
                let path = if input.contains('/') || parent.is_empty() {
                    input.to_string()
                } else {
                    format!("{parent}/{input}")
                };
                self.vault.create_folder(&path).map(|id| {
                    self.files.select(&self.vault, true, &id);
                    format!("Created the folder “{id}”")
                })
            }
            PromptKind::Rename { folder: false, key } => self.vault.rename_note(&key, input).map(|(new, relinked)| {
                self.moved(&HashMap::from([(key.clone(), new.clone())]));
                self.files.select(&self.vault, false, &new);
                renamed(&new, &relinked)
            }),
            PromptKind::Rename { folder: true, key } => {
                self.vault.rename_folder(&key, input).map(|(new, moved, relinked)| {
                    self.files.rename_folder(&key, &new);
                    self.moved(&moved);
                    self.files.select(&self.vault, true, &new);
                    renamed(&new, &relinked)
                })
            }
            PromptKind::Trash { folder, key } => self.vault.trash(&key, folder).map(|gone| {
                if self.pane.note.as_ref().is_some_and(|n| gone.contains(n)) {
                    self.pane.note = None;
                    self.history.retain(|h| !gone.contains(h));
                    self.hist_i = self.history.len().saturating_sub(1);
                    let next = self.history.last().cloned().or_else(|| self.vault.notes.keys().next().cloned());
                    match next {
                        Some(nid) => self.open(&nid, false),
                        None => {
                            let _ = self.vault.save("Welcome", "# Welcome\n");
                            self.open("Welcome", true);
                        }
                    }
                }
                self.resync(self.pane.note.clone().as_deref());
                self.refresh_meta();
                format!("Moved “{}” to .trash", note_name(&key))
            }),
        };
        match result {
            Ok(msg) => {
                self.pane.prompt = None;
                self.pane.flash(&msg);
            }
            Err(e) => {
                if let Some(p) = self.pane.prompt.as_mut() {
                    p.error = strerror(&e);
                } else {
                    self.pane.flash(&strerror(&e));
                }
            }
        }
    }

    /// Notes moved (old id -> new id): follow them in the graph, the history and the editor.
    pub(super) fn moved(&mut self, moved: &HashMap<String, String>) {
        for (old, new) in moved {
            self.graph.rename_key(old, new);
            self.pane.renamed(old, new);
            for h in self.history.iter_mut().filter(|h| *h == old) {
                *h = new.clone();
            }
            if self.pane.note.as_ref() == Some(old) {
                self.pane.note = Some(new.clone());
                self.graph.set_active(Some(new));
            }
        }
        // The open note's own links may have been rewritten on disk.
        if let Some(note) = self.pane.note.clone()
            && let Some(text) = self.vault.notes.get(&note).map(|n| n.text.clone())
            && text != self.pane.doc.text()
        {
            self.pane.replace_text(&text);
            self.seen_version = Some(self.pane.doc.version);
        }
        self.resync(self.pane.note.clone().as_deref());
        self.refresh_meta();
    }
}

/// Open a file in the app the system picks for it (macOS `open`, elsewhere `xdg-open`).
fn open_file(path: &std::path::Path) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let mut child = std::process::Command::new(opener)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::spawn(move || child.wait()); // no zombie left behind
    Ok(())
}
