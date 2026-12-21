# Benchmark: Rust vs Python

lethyn exists twice: the Rust version (`rust` branch, `lethyn` in the Homebrew tap) and the
Python version (`main` branch, `lethyn-python`). They have the same features, keys, settings and
command line, and the same 25 end-to-end scenarios pass on both. This compares what they cost.

Measured on 2026-12-20 with [`bench/compare.py`](bench/compare.py).

| | |
|---|---|
| Machine | Apple M5 Pro, 18 cores, 48 GB, macOS 27.2.1 |
| Rust | rustc 1.100.1, release build (LTO, 1 codegen unit) |
| Python | CPython 3.13.18, skia-python 144.1, numpy 2.5.5 |

## Summary

| | Rust | Python | Rust is |
|---|---:|---:|---:|
| Process start (`--version`) | 3.1 ms | 81 ms | 26x faster |
| Startup to an open note, 141 notes | 29 ms | 109 ms | 3.7x faster |
| Startup to an open note, 10,141 notes | 231 ms | 695 ms | 3.0x faster |
| Graph frame (physics + render), 941 notes | 5.4 ms | 31 ms | 5.7x faster |
| Graph frame (physics + render), 10,141 notes | 46 ms | 438 ms | 9.5x faster |
| Memory, 141 notes | 14 MB | 70 MB | 5x less |
| Memory, 10,141 notes | 36 MB | 176 MB | 5x less |
| Opening a 6 MB note | 65 ms | 240 ms | 3.7x faster |
| Install size | 4.2 MB binary | 75 MB venv + 71 MB Python | 35x smaller |

Typing feels the same in both on vaults up to about a thousand notes: a key shows on screen in
8 to 16 ms in either. The difference is in startup, memory, and how large a vault stays smooth
while the graph moves.

## How it was measured

Both apps run in the same fake kitty: the Python test harness (`tests/harness.py` on `main`), a
pseudo-terminal that answers kitty's capability queries, receives the graph images over shared
memory, and keeps an emulated screen. Each app gets the same 120x40 terminal (10x20 pixel cells),
the same input bytes, default settings (never the user's), and a fresh copy of the same vault.
Timings are wall clock from the benchmark's side, so they include the pty and screen parsing,
equally for both.

Vaults are the generated demo vault (141 notes, 280 links) and the same with 800, 3,000 and
10,000 random notes added (`--demo-extra`), all generated once and shared by both apps.

| Measurement | Method |
|---|---|
| Startup | launch until the note's title is on screen (the first graph frame arrives in the same instant); median of 5 |
| Graph frame | `--snapshot` at 2400x1500: one physics step and one full render of the settled layout. This is larger than a graph pane, so in the app a frame costs less |
| Keystroke | after the layout settles, type 40 characters one at a time; time from the key bytes to the character on screen |
| Idle CPU | CPU time over 10 s with nothing happening, after the layout settled |
| Memory | resident set size after the layout settled, and again after the typing |
| Huge note | a 6 MB note of 110,000 lines with links and bold text; launch until its title shows; median of 3 |
| Process start | `lethyn --version`; median of 20 |

## Results

### Startup (ms, median of 5)

| Notes | Rust | Python |
|---:|---:|---:|
| 141 | 29 | 109 |
| 941 | 46 | 137 |
| 3,141 | 87 | 234 |
| 10,141 | 231 | 695 |

Python's floor is the interpreter and its imports (81 ms for `--version` alone, numpy and skia
included). Above that, both grow with the vault: reading every note and laying out the graph.

### Graph frame (ms, 2400x1500)

| Notes | Rust physics | Rust render | Python physics | Python render |
|---:|---:|---:|---:|---:|
| 141 | 0.01 | 1.3 | 0.14 | 3.4 |
| 941 | 0.31 | 5.1 | 3.0 | 27.8 |
| 3,141 | 1.5 | 14.0 | 28.0 | 89.5 |
| 10,141 | 6.1 | 40.1 | 248.1 | 189.6 |

Frames only cost this while the graph moves: for a few seconds after opening, adding a link, or
dragging a node. A settled graph is not redrawn.

The physics gap grows with the vault because the Rust version switches to a Barnes-Hut quadtree
from 600 notes on (as d3-force does), O(n log n), while the Python version computes every pair
exactly, O(n²), vectorised with numpy. A vectorised grid approximation for Python was tried: it
was 5x faster at 10k notes, but its force error reached 28% at the 95th percentile, and at that
size rendering costs as much as physics anyway, so it was not adopted.

### Typing and idle (after the layout settled)

| Notes | Rust key, median / p95 | Python key, median / p95 | Rust idle CPU | Python idle CPU |
|---:|---:|---:|---:|---:|
| 141 | 8.7 / 8.7 ms | 8.3 / 8.7 ms | 0.1% | 0.5% |
| 941 | 8.8 / 11.0 ms | 16.0 / 17.6 ms | 0.4% | 1.5% |
| 3,141 | 15.4 / 17.0 ms | 25.9 / 30.3 ms | 1.1% | 3.3% |
| 10,141 | 26.4 / 29.2 ms | 29.6 / 45.4 ms | 2.2% | 6.2% |

On a small vault both are bound by the event loop's wake-up, not by work, which is why they
match. Idle CPU grows with the vault in both because every note's file is checked every 2 s, so
edits from Obsidian or git show up; that is one CPU core at 0.02% per 100 notes in Rust.

### Memory (MB, resident)

| Notes | Rust settled | Rust after typing | Python settled | Python after typing |
|---:|---:|---:|---:|---:|
| 141 | 13.5 | 14.1 | 70.1 | 70.2 |
| 941 | 16.0 | 16.5 | 86.8 | 86.6 |
| 3,141 | 20.1 | 21.2 | 147.4 | 133.3 |
| 10,141 | 35.5 | 37.4 | 175.8 | 127.8 |

Python's baseline is the interpreter with numpy and skia loaded. Fonts are memory-mapped in the
Rust version, so the 192 MB Apple Color Emoji font only costs the pages of the emoji drawn.

### Huge note (6 MB, 110,000 lines)

| | Rust | Python |
|---|---:|---:|
| Open | 65 ms | 240 ms |
| CPU while its 500 linked notes settle in the graph | 24% | 46% |
| Memory | 45 MB | 115 MB |

## What the benchmark found and fixed

- **Python recounted the open note's words on every frame** (a regex over the whole text for the
  status bar). With the 6 MB note open that took 44 ms per frame: the app ran at 100% CPU and 18
  frames a second, and its memory grew from 306 to 685 MB. The count is now cached per edit, in
  both versions: Python runs at full frame rate and stays at 115 MB, and the Rust version's CPU
  during the same animation fell from 42% to 24%.

## Which to use

- **Rust** for any vault, and the one to install: one 4.2 MB binary with no runtime, faster to
  start, a fifth of the memory, and the graph still animates at over 20 frames a second with
  10,000 notes.
- **Python** is smooth to about 1,000 notes (31 ms frames at 2400x1500, less in a real pane).
  At 3,000 notes the graph animates at about 8 frames a second while it settles, and at
  10,000 at about 2. Editing and typing stay responsive at every size.

## Test suites

| | Rust | Python |
|---|---:|---:|
| Tests | 190 (159 unit, 6 CLI, 25 end-to-end) | 202 |
| Wall time | 10 s (debug build, after compiling) | 34 s |
| Lint | `cargo fmt --check`, `cargo clippy -D warnings` | `ruff check` |
| Random-input stress (CI seeds) | 30 seeds, normal and vim mode: pass | 20 seeds: pass |

## Reproducing

```sh
cargo build --release                                   # on the rust branch
cd <python checkout> && uv sync                         # on main
.venv/bin/python bench/compare.py <python checkout> <rust checkout>/target/release/lethyn out.json
```

It takes about 10 minutes. Close other heavy programs first; numbers from a busy machine are not
comparable.
