# lethyn

An Obsidian-style Markdown vault editor for the terminal. The left column holds a live graph
view, rendered with the [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/),
above a file browser. The right column is the editor. Links animate in the graph as you write them.

Requires a terminal that speaks the Kitty graphics protocol: **kitty, Ghostty or WezTerm**
(not iTerm2, and not inside tmux/screen). It's a single Rust binary with no runtime dependencies.

```sh
cargo run --release -- ~/path/to/vault     # edit a real vault (any folder of .md files)
cargo run --release                        # generated demo vault in ~/.cache/lethyn/demo-vault
cargo run --release -- --demo-extra 800    # demo vault with ~950 notes (stress test)
cargo run --release -- --snapshot out.png  # headless graph picture, no terminal needed
cargo run --release -- --snapshot out.gif  # headless GIF of the layout unfolding
cargo install --path .                     # puts `lethyn` on your PATH
```

## Install with Homebrew

```sh
brew install st1vc3/tap/lethyn     # once the tap is published (see packaging/homebrew/)
lethyn ~/path/to/vault
```

`st1vc3/tap/lethyn-python` is the Python version of the same app (the `python` branch). The two
install the same `lethyn` command, so pick one.

See [navigation.md](navigation.md) for how to get around, and for the usability review.

![lethyn: the graph and the files on the left, a note in live preview on the right](docs/media/live-preview.png)

## What animates

- **Typing a `[[link]]`**: the edge grows out of the current note toward its target with a glow.
  A target that doesn't exist yet appears as a grey "unresolved" node next to the note.
- **Following an unresolved link**: the note is created, and its ghost node turns into a real one in place.
- **Deleting a link**: the edge retracts into its source and fades out. Orphaned ghosts shrink away.
- **Opening a note**: a ripple on its node, and its neighbourhood is highlighted. Highlights crossfade
  when you hover another node.
- **The link under the cursor**, or a link or file under the mouse, gets a pulsing ring in the graph.
- **New files** flash in the file browser. Notes linked to or from the open note are shown in purple.

![Typing two links: the first one picked from the list, the second a note that does not exist yet](docs/media/link.gif)

**The graph growing again**, like Obsidian's time-lapse: `a` in the graph (`ctrl+g`) starts it
over from nothing, with the notes coming in oldest first and linking up as the layout arranges
itself. `F6` records it to a GIF, and stops once the layout has settled (or on `F6` again):

![The demo vault's graph growing note by note](docs/media/time-lapse.gif)

## Keys

| Key | Action |
|---|---|
| `ctrl+p` / `ctrl+o` | quick switcher: open or create a note |
| `[[` | link autocomplete (`enter`/`tab` accept, `esc` dismiss) |
| `ctrl+enter`, `ctrl+click` | follow the link under the cursor (creates missing notes) |
| `ctrl+alt+←/→`, `ctrl+-`, header `‹ ›` | back / forward |
| `ctrl+g` | focus the graph: `f` fit · `l` labels · `c` colours · `r` reheat · `a` grow it again (a time-lapse) · `+ -` zoom · arrows pan · `p` picture · `g` GIF |
| `ctrl+e` | focus the file browser: arrows move · `enter` open · `←/→` fold · `a` new note · `A` new folder · `r` rename · `d` move to `.trash` |
| `esc` | back to the editor |
| hold `esc` | a cheatsheet of every key, until you let go (`F1` keeps it open until a key) |
| `F5` / `F6` | save a PNG of the graph / record a GIF of it growing, like Obsidian's time-lapse: notes appear oldest first and link up while the layout arranges itself, and the recording stops once it settles (`F6` stops it sooner). A box then offers to open the GIF. Both go to `~/Pictures`, or `--export-dir` |
| `ctrl+n` | new note |
| `F2` | rename the open note (links to it are updated) |
| `F3`, `ctrl+r` | pick the view: raw · live preview · side by side (see below) |
| `ctrl+s` | save now (notes also autosave 1.5 s after you stop typing; see Settings) |
| `ctrl+z` / `ctrl+shift+z` | undo / redo |
| `ctrl+x/c/v`, `ctrl+a` | cut / copy (to the system clipboard via OSC 52) / paste, select all |
| `tab` / `shift+tab` | indent / outdent list items |
| `ctrl+q` | quit |

With the mouse you can click nodes or files to open them, drag nodes, pan and zoom the graph,
select text, double-click a word, and drag either divider to resize the panes.

The editor soft-wraps lines, continues lists when you press enter, and closes `[[` for you. Changes made on disk by other apps (Obsidian
itself, git) are picked up every 2 s. A clean buffer reloads; a buffer with unsaved edits keeps them.

## Views

The editor shows Markdown three ways. `F3` (or `ctrl+r`) opens a picker: `1` `2` `3` or the arrows
and `enter`; it starts on the next view, so `F3` `enter` switches.

![Switching from raw to side by side to live preview with F3](docs/media/views.gif)

- **Raw** (the default): the Markdown as written, with Obsidian-like highlighting.
- **Live preview**, like Obsidian's: Markdown renders as you type. Every line but the one you are
  editing hides its markers: `**bold**` shows as **bold**, `[[Note|alias]]` as an underlined
  alias, `[text](url)` as its text, `# ` before a heading, backticks, `~~` and `==` disappear.
  Bullets become `•`, tasks `☐` and `☑` (click a box to tick it), quotes get a bar, `---` a rule
  across the page, and code fences fold away around their code block. Tables line up in columns
  (with their alignment, `│` between cells and a rule under the header), and footnotes show as
  superscripts: `[^1]` as `¹`. The line under the cursor shows its source, so you always edit the
  Markdown itself, and the file never changes unless you do; in a table, the whole table does,
  so its columns don't move while you type. With the graph or the files focused, every line is
  rendered.
- **Side by side**: raw on the left, every line rendered on the right, scrolled together; `▎`
  marks the line you are on. On the rendered side a click puts the cursor there, `ctrl+click`
  follows a link and a click on a box ticks the task. From 180 columns the graph and files stay
  on the left (drag the divider to share the width); in a narrower window they fold away, and
  `ctrl+g` or `ctrl+e` opens them over the rendered side until `esc`.

![Raw on the left, rendered on the right: a table in its columns and a footnote](docs/media/side-by-side.png)

`editor: view:` in the settings picks the one lethyn starts in.

Links to a heading, `[[#Heading]]` or `[[Note#Heading]]`, show as "Heading" and "Note > Heading",
and following one (`ctrl+enter`, `ctrl+click`, `gf`) puts that heading at the top, so a list of
them is a table of contents. Following a footnote jumps to where it is written out, and back.
The demo vault has a `test.md` with every kind of Markdown to try all of this on.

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
`ctrl+w h j k l` between panes, and `:w` `:q` `:e name` `:rename name` `:view [raw|live|split]`. Yanks go to the system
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
  view: raw                # raw, live (renders as you type) or split (side by side); see Views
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
src/vault.rs     notes on disk, [[wikilink]] parsing + resolution, demo vault generator
src/editor.rs    text buffer: cursor, selection, undo, soft wrap (no terminal code)
src/markdown.rs  per-line syntax highlighting
src/config.rs    settings file: loading, validation, the commented template
src/theme.rs     every colour of the UI
src/pane/        editor pane: document and keys (mod.rs), drawing (draw.rs), quick
                 switcher, link autocomplete and prompts (popups.rs)
src/vim.rs       vim modes, motions, operators and text objects, on the editor's text
src/cheatsheet.rs the hold-Esc cheatsheet, drawn as an image over the whole window
src/files.rs     file browser tree
src/export.rs    PNG pictures and GIF recordings of the graph
src/graph.rs     GraphView: diffs the vault's graph, animates changes, camera, hover/drag/zoom
src/physics.rs   d3-force style simulation (links, many-body repulsion via a Barnes-Hut
                 quadtree from 600 notes on, gravity)
src/render.rs    tiny-skia draws graph primitives into an RGBA buffer; system fonts, glows
src/raster.rs    fast anti-aliased edges and node discs, for graphs of thousands of notes
src/screen.rs    styled cell surfaces, sent to the terminal as row diffs
src/kitty.rs     raw mode, kitty keyboard protocol, SGR-pixel mouse, paste, frame transport
src/app/         wires it together: state, autosave, rescans (mod.rs), keys and mouse
                 (input.rs), new/rename/trash with link updates (notes_ops.rs)
src/main.rs      command line, the main loop, headless snapshots
src/mock.rs      the fake vault the demo is generated from (pyrandom.rs keeps it reproducible)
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
cargo test                               # unit, command-line and end-to-end tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check
LETHYN_STRESS_SEEDS=200 cargo test --release stress   # deeper random-input run
```

CI (`.github/workflows/ci.yml`) runs all of these on macOS and Linux for every push, and checks
that the declared minimum Rust (1.88) still builds it. Pushing a `v*` tag runs
`.github/workflows/release.yml`: the source tarball for Homebrew, binaries for macOS and Linux
(arm64 and x86-64), and their SHA-256 sums, published as a GitHub release.

If a note can't be saved (read-only folder, full disk), the editor keeps the text and retries;
quitting then writes it to `~/.local/state/lethyn/unsaved/` and says where.

The end-to-end tests (`tests/e2e.rs`) run the real binary in a fake kitty terminal on a
pseudo-terminal (`tests/harness/`): it answers the capability queries, receives the graph frames
over shared memory or inline, and emulates the screen. No window opens and nothing takes focus.
