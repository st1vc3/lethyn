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

## Notes and folders

In the file browser (`ctrl+e`):

| Key | Does |
|---|---|
| `a` | new note in the selected folder (or the selected note's folder) |
| `A` | new folder there |
| `r` / `F2` | rename the selected note or folder |
| `d` / `delete` | move it to the vault's `.trash` folder (asks y/n) |

`F2` in the editor renames the open note. Renaming updates every link to the note across the
vault, wiki links and Markdown links alike, and says how many notes changed. A bare `[[Name]]`
stays bare unless the new name is shared by another note; then it becomes a path. Typing a path
moves the note or folder. A name that is taken keeps the box open with the reason.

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
  that doesn't exist). Change it with `export.folder` in the settings or `--export-dir DIR`. The status bar says where each file went.
- While recording, the status bar shows a red `● REC 3.2s`. Nothing of the UI is in the GIF, only the
  graph. Recording is 30 fps, at most 960 px wide, and stops and saves by itself after 60 s (all three
  are settings: `export.gif_fps`, `gif_max_width`, `gif_max_seconds`). Frames only
  change while something moves, so idle time costs no file size.
- GIF encoding runs in the background, so the app stays responsive.
- Headless, without a terminal: `lethyn --snapshot graph.png` (settled layout) or
  `lethyn --snapshot unfold.gif --seconds 4` (the layout unfolding).

A typical capture: `F6`, then type a couple of `[[links]]` or click through a few notes, then `F6`.
With `transparent: true`, exports are still opaque: they're drawn on `colors.background`.

## Settings

`$XDG_CONFIG_HOME/lethyn/lethyn.yml` (`~/.config/lethyn/lethyn.yml` by default) holds colours and
behaviour. Create it with `lethyn --init-config`: every setting is listed at its default, commented
out, so you uncomment what you change. Changes apply the next time lethyn starts.

- **`transparent: true`** leaves the window background unpainted: the editor, the file browser
  and the graph all show the terminal's own background, so kitty's `background_opacity` and
  `background_blur` come through. Popups, selection, code and tags keep their colours so they
  stay readable. Set any of `status_bar`, `code_background`, `tag_background`, `selection`,
  `files_active`, `files_cursor` to `none` to make it see-through too.
- **`colors:`** has every colour of the UI by name (`accent`, `link`, `heading_1`..`heading_6`,
  `graph_edge`, ...). Write them as `"#rrggbb"` (in quotes) or `[r, g, b]`.
- **`editor:`** `max_width` of the text column, `autosave` delay, `vim` for modal editing.
  **`graph:`** `fps`, `labels`, `color_folders`, `folder_colors`.
  **`export:`** `folder`, `gif_fps`, `gif_max_width`, `gif_max_seconds`.
- A mistake stops lethyn before it takes over the screen, with every problem at once:

  ```
  lethyn: ~/.config/lethyn/lethyn.yml: invalid settings:
    colors.acent: unknown setting (did you mean colors.accent?)
    colors.link: no value; put hex colours in quotes, like "#8a5cf5"
  ```

- For one run: `--config FILE`, `--transparent` / `--no-transparent`, `--fps`, `--export-dir`.

## Vim mode

The editor starts in normal mode (block cursor, `NORMAL` in the status bar) unless the settings say
`editor: vim: false`.
`i a o I A O` insert, `esc` returns. Motions `h j k l w b e W B E 0 ^ $ gg G { } f t F T ; ,`,
operators `d c y > <` with a motion, a text object (`iw aw i" a( i[ i{ ...`) or doubled for whole
lines, counts everywhere, `x X D C s S Y p P r J ~ u ctrl+r`, `v` and `V`, `/ ? n N`, `gf`,
`ctrl+o ctrl+i`, `zz zt zb`, `ctrl+w h j k l` to move between the editor, file browser and graph,
and `:w :q :wq :e name :rename name :12`. `ctrl+e` / `ctrl+y` scroll a line, `ctrl+n` / `ctrl+p`
move like `j` / `k`.

Every ctrl key is vim's then, so the app's shortcuts are on cmd:

| Without vim | With vim |
|---|---|
| `ctrl+p` / `ctrl+o` open | `cmd+p` / `cmd+o` |
| `ctrl+n` new note | `cmd+shift+n` (kitty keeps `cmd+n` for a new window) |
| `ctrl+g` graph, `ctrl+e` files | `cmd+g`, `cmd+e` (or `ctrl+w h j k l`) |
| `ctrl+s` save | `cmd+s` or `:w` |
| `ctrl+alt+←/→` back / forward | `cmd+[` / `cmd+]` or `ctrl+o` / `ctrl+i` |
| `ctrl+enter` follow a link | `gf` or `enter` on the link |
| `ctrl+/` keys | `cmd+/` |

`F1` `F2` `F5` `F6`, `ctrl+q` and `ctrl+f` (find in the note) are the same in both. These cmd keys are free in kitty's default
configuration; a `map cmd+...` of your own in kitty.conf would take them first.

## Help and quitting

- Hold `esc` for a cheatsheet of every key over the whole window; it goes when you let go, and a
  quick tap of `esc` still does what `esc` does. `F1` opens the same sheet until any key or click.
  Terminals that don't report key release (WezTerm without its kitty keyboard setting) show it
  while Esc repeats.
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

### Automated (`cargo test`, about 7 s)

| Layer | What | How |
|---|---|---|
| Unit | vault, links, editor buffer, highlighting, graph diffing and animation, physics, file tree, export, input parser, screen diffing, every editor key and mouse action, settings file (parsing, every error message, template round trip), transparent rendering (straight alpha, opaque exports, unpainted cells), Barnes-Hut against the exact sum, huge notes, the cheatsheet fitting any window and font | `#[test]`s next to the code in each `src/*.rs` |
| Random input | the whole app driven by seeded random keys, clicks, pastes, resizes and notes edited or deleted on disk, in both modes: it must never panic and the cursor must stay in its text (`LETHYN_STRESS_SEEDS` for a deeper run) | `src/app/stress.rs` |
| Command line | headless PNG and GIF snapshots, demo vault generation, `--init-config`, bad settings stopping before the screen is touched, `--version`, error messages | the real binary as a subprocess (`tests/cli.rs`) |
| End-to-end | the real `lethyn` process: startup and capability probing, shared-memory and inline image transport, pixel- and cell-coordinate mouse, typing and autocomplete, autosave, clicking nodes and files, both dividers, selection by click/drag/double-click, ctrl+click, wheel, bracketed paste, OSC 52 copy, window resize (SIGWINCH), external edits, Windows-1252 and UTF-16 notes edited and saved byte for byte, saves that fail (the text is rescued on quit), F5/F6 export, focus modes, the hold-Esc cheatsheet (with and without key release events), F1, new folder, rename with link updates and trash from the file browser, vim mode, wide characters, clean exit and terminal restore, a transparent theme from the settings file | `tests/harness/`: a fake Kitty terminal on a pseudo-terminal (vt100 screen); no window, no focus stealing (`tests/e2e.rs`) |

Coverage, including the end-to-end runs, with [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov):

```sh
cargo llvm-cov --html
```

### Manual checklist (before a release)

These need a person in a real terminal: they're about how things look and feel, or about systems
the fake terminal can't stand in for.

- [ ] **kitty**: graph is crisp at your font size, no flicker while typing during an animation, labels readable.
- [ ] **Ghostty** and **WezTerm** (`enable_kitty_keyboard = true`): same as kitty; ctrl+enter, ctrl+- work.
- [ ] **Over SSH**: the graph still appears (inline transport, half resolution), typing stays responsive.
- [ ] **Clipboard**: ctrl+c in lethyn, cmd+v in another app gives the same text (OSC 52 allowed by the terminal);
      cmd+v into lethyn pastes as one undo step.
- [ ] **Retina vs external display**: drag the window between them; graph text scale and mouse aim stay right.
- [ ] **Transparency**: `transparent: true` with kitty's `background_opacity` and `background_blur`: no dark
      box behind the graph, no fringes around nodes and labels, the editor and file browser see-through.
- [ ] **Light terminal themes**: the default colours are dark-theme colours; with `transparent: true` on a light
      background they need a `colors:` section.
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
- **Not rendered yet:** images, callouts, HTML and maths show as typed, and headings keep the text size (`F3` switches back to raw).
- **No rename, move or delete of notes yet.** Use the file manager; changes are picked up within 2 s.
- **Some shortcuts depend on the terminal and OS:** macOS may claim `ctrl+←/→`
  (Mission Control); use `alt+←/→` for words. Some keys (`ctrl+enter`, `ctrl+-`) need the kitty
  keyboard protocol, which kitty, Ghostty and WezTerm (with `enable_kitty_keyboard`) provide.
  `ctrl+]` and `ctrl+click` work everywhere.
- **Terminal support:** kitty, Ghostty or WezTerm are required for the graph; tmux/screen are not supported.
