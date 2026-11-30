# Navigation

How to get around the app, and what the usability review checked and changed.

## Layout

```
┌ Graph view ──────────┬ ‹ ›  Folder / Note ●  ──────────┐
│                      │                                 │
│     ●───●            │  # Note                         │
│    ╱     ╲           │                                 │
│   ●───────●          │  Text with [[links]] …          │
│                      │                                 │
├ Files 142 notes ─────┤                                 │
│ ▾ Movies          18 │                                 │
│     The Iron Hour    │                                 │
│ ▸ People          28 │                                 │
└──────────────────────┴ status: hints · counts · REC ───┘
```

| Area | What it is for |
|---|---|
| **Graph** (top left) | The whole vault as a live force layout. The open note is purple with a ring, and its links are highlighted. |
| **Files** (bottom left) | Folders and notes. The open note has a purple background, and notes linked to or from it are purple text. |
| **Editor** (right) | The open note as Markdown source. The header has back/forward arrows and a `●` while there are unsaved changes. |
| **Status bar** | Hints for the focused pane, messages ("Saved …"), the `● REC` timer, and backlinks / links / words / cursor position. |

Both dividers can be dragged: the vertical one sets the column widths, the horizontal one (the `Files` rule)
sets the graph/files height. The mouse pointer changes shape over them.

## Focus: where the keyboard goes

The **editor has the keyboard by default** and gets it back with `esc`. The other panes only take it
when you ask:

| Key | Focus |
|---|---|
| `ctrl+g` | graph (title turns purple, status shows `GRAPH`) |
| `ctrl+e` | file browser (title turns purple, status shows `FILES`) |
| `esc` / `tab` | back to the editor |
| click in the editor | editor |

The mouse works in every pane regardless of focus. Clicking or panning the graph, or scrolling the
file list, **does not** take the keyboard away from the editor. You can pan the graph and keep typing.

## Moving between notes

| How | Keys / mouse |
|---|---|
| Open any note by name | `ctrl+p` (or `ctrl+o`), type, `enter` |
| Create a note | `ctrl+n`, type the name, `enter` (or `shift+enter` in `ctrl+p`) |
| Follow a link | cursor on the link + `ctrl+enter` (or `ctrl+]`, `alt+enter`), or `ctrl+click` it |
| Follow a link to a missing note | same; the note is created and its grey ghost node becomes real |
| Back / forward | `ctrl+alt+←/→`, `ctrl+-` / `ctrl+shift+-`, mouse back/forward buttons, or the `‹ ›` in the header |
| From the graph | click a node (a drag moves it instead) |
| From the files | click a note; or `ctrl+e`, arrows, `enter` |

The quick switcher matches note names first, then paths. It also matches word starts
(`cg` → **C**rimson **G**arden).

## Linking

Type `[[` (it becomes `[[]]`) and start typing a name. The popup lists matching notes plus
**+ new note "…"**:

- `enter` / `tab` takes the highlighted row, `↑ ↓` move, `esc` closes the popup.
- The top match is pre-selected only if it actually contains what you typed. Otherwise
  **+ new note** is pre-selected, so a new name never silently links to a different note.
- The link appears in the graph about 0.25 s after you stop typing. While you are still typing inside
  `[[…]]`, half-typed names are kept out of the graph.

Hovering a link with the mouse, or putting the cursor on it, shows a pulsing ring around its node in the graph.
Hovering a file in the browser does the same.

## Editing

| Key | Action |
|---|---|
| arrows, `home` / `end`, `pageup` / `pagedown` | move (by wrapped rows) |
| `alt` or `ctrl` + `←/→` | by word |
| `ctrl+home` / `ctrl+end` | start / end of note |
| `shift` + any move, mouse drag, double-click | select |
| `ctrl+a` | select all |
| `ctrl+x` / `ctrl+c` / `ctrl+v` | cut / copy / paste. With no selection they act on the line. Copy also goes to the system clipboard |
| `ctrl+z` / `ctrl+shift+z` (`ctrl+y`) | undo / redo |
| `enter` | new line; continues `-`, `1.` and `- [ ]` lists, and ends the list on an empty item |
| `tab` / `shift+tab` | indent / outdent list items (or a multi-line selection) |
| `ctrl+s` | save now. Notes also autosave 1.5 s after typing, when switching notes, and on quit |

## Graph

With the graph focused (`ctrl+g`): `f` fit to view (follows the layout again), `l` labels, `c` colour by
folder, `r` reheat the layout, `+ -` zoom, arrows pan, `enter` opens the hovered node, `p` picture, `g` GIF.

Mouse: hover highlights a note and its neighbours, a click opens it, dragging a node moves it, dragging
empty space pans, and the wheel zooms at the pointer. Panning or zooming stops auto-fit; `f` turns it back on.

## Exporting the animation

| Key | Result |
|---|---|
| `F5` (or `p` in the graph) | PNG of the graph as it is now, at full render resolution |
| `F6` (or `g` in the graph) | Starts recording; press again to stop and save a GIF |

- Files are named `graph-YYYYMMDD-HHMMSS.png/.gif` and go to `~/Pictures` (or your home folder if
  that doesn't exist). Change it with `--export-dir DIR`. The status bar says where each file went.
- While recording, the status bar shows a red `● REC 3.2s`. Nothing of the UI is in the GIF, only the
  graph. Recording is 30 fps, at most 960 px wide, and stops and saves by itself after 60 s. Frames only
  change while something moves, so idle time costs no file size.
- GIF encoding runs in the background, so the app stays responsive.
- Headless, without a terminal: `uv run main.py --snapshot graph.png` (settled layout) or
  `uv run main.py --snapshot unfold.gif --seconds 4` (the layout unfolding).

A typical capture: `F6`, then type a couple of `[[links]]` or click through a few notes, then `F6`.

## Help and quitting

- `F1` shows every key. Any key closes it (and does nothing else).
- `ctrl+q` quits and saves first. `ctrl+c` copies (it's an editor); if you press it without a
  selection, the status bar reminds you that `ctrl+q` quits.

---

## Usability review

### Method

A task-based walkthrough in a real kitty window, as a first-time user. Keys were sent with kitty remote
control, each step was screenshotted, and both the screen and the resulting files on disk were checked.
The tasks:

1. Launch and figure out what to do
2. Open a note by name
3. Create a new note
4. Link it to an existing note and to a note that doesn't exist yet
5. Follow a link, then go back
6. Browse the vault with the file browser
7. Export a picture and a GIF
8. Quit without losing work

On top of this, it was a heuristic review (visibility of state, error prevention, consistency, recovery)
of each screen at narrow and wide sizes. It was not tested with other people. That would be the next step.

### Found and fixed

| # | Problem | Severity | Fix |
|---|---|---|---|
| 1 | Typing `[[Dune` (a new note) and pressing `enter` linked **"Domestic suspense"**: fuzzy matching accepted letters scattered inside words, and enter took the top match. | high: silent wrong data | Matches must be runs or word starts. The popup always offers **+ new note**, pre-selected when nothing really matches. Covered by a test. |
| 2 | Panning the graph silently moved the keyboard to the graph; typing then fired graph shortcuts (one tester hit `r` repeatedly). | high | The keyboard only leaves the editor on `ctrl+g` / `ctrl+e`. |
| 3 | The "F1 help" hint disappeared in narrow windows, leaving no way to discover keys. | medium | The shortest hint is always kept, and counters are dropped first. |
| 4 | Creating a note took `ctrl+p`, a name, then `↑` to reach "Create" at the bottom. | medium | `ctrl+n` opens straight into create mode; `shift+enter` creates from `ctrl+p`. |
| 5 | No hint that the link under the cursor can be opened. | medium | The status bar shows `ctrl+enter open link` while the cursor is on one. |
| 6 | `ctrl+c` (the habit for quitting) silently copied a line. | medium | It still copies, but says "Copied the line · ctrl+q quits". |
| 7 | The export message showed a long folder path and cut off the file name. | low | It shows "Saved graph-….gif in …/folder", file name first. |
| 8 | Closing help with a letter key also typed that letter into the note. | low | Any key just closes the help. |
| 9 | `ctrl+alt+←` is the only back key, and is awkward (or taken by the OS) on some setups. | low | Added `ctrl+-`, the mouse back/forward buttons, and the clickable `‹ ›`. |
| 10 | First launch gave no orientation. | low | A start message: "F1 shows all keys · ctrl+p opens notes · [[ links them". |
| 11 | A folder and a note with the same name (`Movies/` and `Movies.md`) were both highlighted. | low | Folders and notes are told apart in the browser. |
| 12 | Graph labels cluttered into an unreadable mat at medium zoom; a typed no-break space rendered as `�`; popups had too little contrast. | visual | Labels fade in later, special spaces render as spaces, popups got a lighter background. |
| 13 | Exporting right after typing a link could crash (graph drawn before it absorbed the change). | crash | Rendering brings the graph up to date first. Covered by a test. |

## Testing

### Automated (`uv run pytest`, about 25 s)

| Layer | What | How |
|---|---|---|
| Unit | vault, links, editor buffer, highlighting, graph diffing and animation, physics, file tree, export, input parser, screen diffing, every editor key and mouse action | plain pytest (`tests/test_*.py`) |
| End-to-end | the real `lethyn` process: startup and capability probing, shared-memory and inline image transport, pixel- and cell-coordinate mouse, typing and autocomplete, autosave, clicking nodes and files, both dividers, selection by click/drag/double-click, ctrl+click, wheel, bracketed paste, OSC 52 copy, window resize (SIGWINCH), external edits, F5/F6 export, focus modes, help, wide characters, clean exit and terminal restore | `tests/harness.py`: a fake Kitty terminal on a pseudo-terminal (pyte screen); no window, no focus stealing (`tests/test_e2e.py`) |

Coverage including the end-to-end runs is about 93%. Run it with:

```sh
uv run --with coverage coverage run -m pytest && uv run --with coverage coverage report
```

(End-to-end lines only count with coverage's subprocess support enabled.)

### Manual checklist (before a release)

These need a person in a real terminal: they're about how things look and feel, or about systems
the fake terminal can't stand in for.

- [ ] **kitty**: graph is crisp at your font size, no flicker while typing during an animation, labels readable.
- [ ] **Ghostty** and **WezTerm** (`enable_kitty_keyboard = true`): same as kitty; ctrl+enter, ctrl+- work.
- [ ] **Over SSH**: the graph still appears (inline transport, half resolution), typing stays responsive.
- [ ] **Clipboard**: ctrl+c in lethyn, cmd+v in another app gives the same text (OSC 52 allowed by the terminal);
      cmd+v into lethyn pastes as one undo step.
- [ ] **Retina vs external display**: drag the window between them; graph text scale and mouse aim stay right.
- [ ] **Transparency / themes**: with `background_opacity` and light themes. Today lethyn paints a solid dark background; transparency is not supported yet.
- [ ] **A real vault** (Obsidian's own): opens, links resolve like in Obsidian, editing in both apps at once behaves.
- [ ] **Exports**: the PNG and GIF look right in Preview and when posted to a chat app.
- [ ] **Large vault** (`lethyn --demo-extra 800`): usable, no stalls when typing.

### Bugs the new tests found

| Bug | Impact |
|---|---|
| Opening a longer note right after an unedited shorter one crashed the app (highlight cache keyed by a version number that restarts at 0 for every note). | crash in normal use |
| ctrl+x with a selection crashed the app. | crash in normal use |
| Click, type, click on the same spot within 0.35 s counted as a double-click. | wrong selection |
| The test harness itself: `forkpty()` from a threaded process could deadlock (now launched through `subprocess`). | flaky tests |

### Known limitations

- **Graph speed on big vaults:** the layout physics is O(N²). It is smooth to a few hundred notes and
  manages about 20 fps at ~950.
- **Source-mode editing only:** Markdown shows with highlighting, not rendered as in Obsidian's live preview.
- **No rename, move or delete of notes yet.** Use the file manager; changes are picked up within 2 s.
- **Some shortcuts depend on the terminal and OS:** macOS may claim `ctrl+←/→`
  (Mission Control); use `alt+←/→` for words. Some keys (`ctrl+enter`, `ctrl+-`) need the kitty
  keyboard protocol, which kitty, Ghostty and WezTerm (with `enable_kitty_keyboard`) provide.
  `ctrl+]` and `ctrl+click` work everywhere.
- **Terminal support:** kitty, Ghostty or WezTerm are required for the graph; tmux/screen are not supported.
