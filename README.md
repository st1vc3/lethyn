# lethyn

A Markdown note editor for the terminal, in the spirit of Obsidian: your notes on the right, a
live graph of how they link on the left, animating as you write. It works on any folder of `.md`
files, an Obsidian vault included.

![lethyn: the graph and the files on the left, a note on the right](docs/media/live-preview.png)

## Install

```sh
brew install st1vc3/tap/lethyn
```

Or take the binary for macOS or Linux (arm64 or x86-64) from the
[latest release](https://github.com/st1vc3/lethyn/releases/latest), or build it with Rust 1.88 or
newer:

```sh
cargo install --locked --git https://github.com/st1vc3/lethyn
```

One binary, nothing else to install.

It needs a terminal that can show images: **kitty, Ghostty or WezTerm** (not inside tmux or screen).

## Run

```sh
lethyn ~/path/to/vault      # any folder of .md files, an Obsidian vault too
lethyn                      # a generated demo vault to try it on
```

## Use

The editor works like vim: `i` to write, `esc` back to normal mode, and the keys you know from
vim. Type `[[` to link to another note. These keys get you around:

| Key | | Without vim |
|---|---|---|
| `cmd+p` | open or create a note | `ctrl+p` |
| `ctrl+f` | find in this note (`/` too, with vim) | `ctrl+f` |
| `ctrl+t` | search the text of every note | `ctrl+t` |
| `gf` | follow the link under the cursor | `ctrl+enter` |
| `F3` | the view: raw, live preview, or side by side | `F3` |
| `cmd+g` / `cmd+e` | the graph / the file browser (`esc` back) | `ctrl+g` / `ctrl+e` |
| `ctrl+q` | quit (notes save as you type) | `ctrl+q` |

**Vim mode is on by default.** For a plain editor instead, put this in the settings file,
`$XDG_CONFIG_HOME/lethyn/lethyn.yml` (`~/.config/lethyn/lethyn.yml` if that isn't set):

```yaml
editor:
  vim: false
```

**Hold `esc` to see every key**, and let go to close it (`F1` keeps it open):

![The cheatsheet, over the app](docs/media/cheatsheet.png)

The [guide](docs/guide.md) has the rest: views, finding text, the graph, notes and folders, vim
mode, settings.

## In pictures

Links grow in the graph as you type them; a note that doesn't exist yet is a grey node.

![Typing two links](docs/media/link.gif)

Three views: raw, live preview, and side by side (`F3`).

![Switching views with F3](docs/media/views.gif)

Tables and footnotes, rendered next to the Markdown they come from.

![Side by side: a table and a footnote](docs/media/side-by-side.png)

The graph growing again, like Obsidian's time-lapse (`a` in the graph; `F6` records it as a GIF).

![The graph growing note by note](docs/media/time-lapse.gif)

## Develop

The checks CI runs, on macOS and Linux:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo deny check
```

[Development](docs/development.md) has how it works, the tests and how releases are made.

## More

- [Guide](docs/guide.md): every key, the views, finding text, the graph, vim mode, settings
- [Development](docs/development.md): how it works, tests, releases
- [Benchmark](benchmark.md): the Rust version against the old Python version
- [Navigation review](navigation.md): how getting around was designed and tested

## License

[MIT](LICENSE)
