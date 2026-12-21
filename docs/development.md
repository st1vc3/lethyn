# Development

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

The Homebrew formula and how to publish the tap are in [packaging/homebrew/](../packaging/homebrew/).
