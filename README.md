# lethyn

An Obsidian-style Markdown vault editor for the terminal. The left column holds a live graph
view, rendered with the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/),
above a file browser. The right column is the editor. Links animate in the graph as you write them.

Requires a terminal that speaks the Kitty graphics protocol: **kitty, Ghostty or WezTerm**
(not iTerm2, and not inside tmux/screen).

```sh
uv run main.py ~/path/to/vault     # edit a real vault (any folder of .md files)
uv run main.py                     # generated demo vault in ~/.cache/lethyn/demo-vault
uv run main.py --demo-extra 800    # demo vault with ~950 notes (stress test)
uv run main.py --snapshot out.png  # headless graph picture, no terminal needed
uv run main.py --snapshot out.gif  # headless GIF of the layout unfolding
```

## Install with Homebrew

```sh
brew install st1vc3/tap/lethyn     # once the tap is published (see packaging/homebrew/)
lethyn ~/path/to/vault
```

See [navigation.md](navigation.md) for how to get around, and for the usability review.

```
┌ graph ─────────────┬ editor ─────────────────────┐
│     ●──●           │ ‹ ›  Movies / The Iron Hour │
│    ╱    ╲          │                             │
│   ●──────●         │ # The Iron Hour             │
├ Files ─────────────┤ Watched with [[Ada Quinn]]  │
│ ▾ Movies        18 │                             │
│     The Iron Hour  │                             │
└────────────────────┴─────────────────────────────┘
```

## What animates

- **Typing a `[[link]]`**: the edge grows out of the current note toward its target with a glow.
  A target that doesn't exist yet appears as a grey "unresolved" node next to the note.
- **Following an unresolved link**: the note is created, and its ghost node turns into a real one in place.
- **Deleting a link**: the edge retracts into its source and fades out. Orphaned ghosts shrink away.
- **Opening a note**: a ripple on its node, and its neighbourhood is highlighted. Highlights crossfade
  when you hover another node.
- **The link under the cursor**, or a link or file under the mouse, gets a pulsing ring in the graph.
- **New files** flash in the file browser. Notes linked to or from the open note are shown in purple.

## Keys

| Key | Action |
|---|---|
| `ctrl+p` / `ctrl+o` | quick switcher: open or create a note |
| `[[` | link autocomplete (`enter`/`tab` accept, `esc` dismiss) |
| `ctrl+enter`, `ctrl+click` | follow the link under the cursor (creates missing notes) |
| `ctrl+alt+←/→`, `ctrl+-`, header `‹ ›` | back / forward |
| `ctrl+g` | focus the graph: `f` fit · `l` labels · `c` colours · `r` reheat · `+ -` zoom · arrows pan · `p` picture · `g` GIF |
| `ctrl+e` | focus the file browser: arrows move · `enter` open · `←/→` fold · `a` new note · `A` new folder · `r` rename · `d` move to `.trash` |
| `esc` | back to the editor |
| hold `esc` | a cheatsheet of every key, until you let go (`F1` keeps it open until a key) |
| `F5` / `F6` | save a PNG of the graph / start-stop a GIF recording (to `~/Pictures`, or `--export-dir`) |
| `ctrl+n` | new note |
| `F2` | rename the open note (links to it are updated) |
| `ctrl+s` | save now (notes also autosave 1.5 s after you stop typing; see Settings) |
| `ctrl+z` / `ctrl+shift+z` | undo / redo |
| `ctrl+x/c/v`, `ctrl+a` | cut / copy (to the system clipboard via OSC 52) / paste, select all |
| `tab` / `shift+tab` | indent / outdent list items |
| `ctrl+q` | quit |

With the mouse you can click nodes or files to open them, drag nodes, pan and zoom the graph,
select text, double-click a word, and drag either divider to resize the panes.

The editor shows Markdown source with Obsidian-like highlighting. It soft-wraps lines, continues
lists when you press enter, and closes `[[` for you. Changes made on disk by other apps (Obsidian
itself, git) are picked up every 2 s. A clean buffer reloads; a buffer with unsaved edits keeps them.

## Notes and folders

New notes and folders go in the folder selected in the file browser (`ctrl+e`, then `a` or `A`).
Renaming (`r` there, or `F2` for the open note) rewrites every `[[link]]` and Markdown link to it
across the vault, like Obsidian: `[[Old]]` becomes `[[New]]`, and a path link stays a path. Type a
path ("Archive/Old idea") to move a note or folder. `d` moves a note or folder into the vault's
`.trash` folder after a y/n, where Obsidian keeps deleted files too.

## Vim mode

`editor: vim: true` in the settings turns the editor modal: normal, insert, visual and visual-line
modes, counts, operators with motions and text objects (`dw`, `ciw`, `y$`, `3dd`), `p` `P` `u`
`ctrl+r`, `/` `?` `n` `N` search, `gf` to follow a link, `ctrl+o` `ctrl+i` back and forward,
`ctrl+w h j k l` between panes, and `:w` `:q` `:e name` `:rename name`. Yanks go to the system
clipboard too. The cursor is a block in normal mode and a bar in insert mode, and the status bar
shows the mode. Hold `esc` for the full list.

With vim on, every ctrl key is vim's (`ctrl+o`, `ctrl+r`, `ctrl+d`, `ctrl+e`, `ctrl+w`...), so the
app's own shortcuts move to cmd, like a Mac app: `cmd+p` open, `cmd+g` graph, `cmd+e` files,
`cmd+s` save, `cmd+[` / `cmd+]` back / forward, `cmd+shift+n` new note (kitty keeps `cmd+n`),
`cmd+/` keys. The function keys and `ctrl+q` stay as they are.

## Settings

Colours, transparency and a few behaviours are set in `~/.config/lethyn/lethyn.yml` (or
`$XDG_CONFIG_HOME/lethyn/lethyn.yml`, `--config FILE`, `$LETHYN_CONFIG`). Every setting is optional.
`lethyn --init-config` writes the file with every setting listed at its default, commented out.

```yaml
transparent: true          # the terminal's background (and kitty's background_opacity) shows through
colors:
  accent: "#8a5cf5"        # quote hex colours: an unquoted # starts a YAML comment
  status_bar: none         # "none": same as the window background
editor:
  max_width: 92            # text column, in cells
  autosave: 1.5            # seconds
  vim: false               # modal editing (see Vim mode)
graph:
  labels: true
  color_folders: true
export:
  folder: ~/Pictures
```

Typos and bad values stop lethyn with the setting's name and a suggestion, before the screen
is touched. `--transparent` / `--no-transparent` override the file for one run. Exported
pictures and GIFs stay opaque, on `colors.background`.

## How it works

```
vault.py     notes on disk, [[wikilink]] parsing + resolution, demo vault generator
editor.py    text buffer: cursor, selection, undo, soft wrap (no terminal code)
markdown.py  per-line syntax highlighting
config.py    settings file: loading, validation, the commented template
theme.py     every colour of the UI
pane.py      editor pane: layout, drawing, quick switcher, autocomplete, prompts
vim.py       vim modes, motions, operators and text objects, on the editor's text
cheatsheet.py the hold-Esc cheatsheet, drawn as an image over the whole window
files.py     file browser tree
export.py    PNG pictures and GIF recordings of the graph
graph.py     GraphView: diffs the vault's graph, animates changes, camera, hover/drag/zoom
physics.py   d3-force style simulation (links, many-body repulsion, gravity) in numpy
render.py    skia draws graph primitives into an RGBA numpy buffer
screen.py    styled cell surfaces, sent to the terminal as row diffs
kitty.py     raw mode, kitty keyboard protocol, SGR-pixel mouse, paste, frame transport
app.py       wires it together: focus, mouse routing, autosave, rescans, main loop
mock.py      the fake vault the demo is generated from
```

The graph is a Kitty image placed over the graph cells. The editor and the file browser are
ordinary terminal text, so they use your terminal font. Each frame, the image (only while
something moves) and the changed text rows are written in one synchronized update, so nothing
flickers. Graph frames go out as raw RGBA through POSIX shared memory (`t=s`), which costs about
one memcpy. When shm isn't available (e.g. over SSH), they fall back to zlib + base64 inline at
half resolution.

Options: `--open NOTE`, `--config FILE`, `--init-config`, `--[no-]transparent`, `--export-dir DIR`, `--fps`, `--transport {auto,shm,direct}`, `--scale` (graph render resolution),
`--dpr` (graph UI scale). Set `LETHYN_INPUT_LOG=file` to log raw input bytes.

```sh
uv run pytest      # unit and end-to-end tests
uv run ruff check  # lint
LETHYN_STRESS_SEEDS=200 uv run pytest tests/test_stress.py   # deeper random-input run
```

CI (`.github/workflows/ci.yml`) runs all of these on macOS and Linux for every push.

If a note can't be saved (read-only folder, full disk), the editor keeps the text and retries;
quitting then writes it to `~/.local/state/lethyn/unsaved/` and says where.
