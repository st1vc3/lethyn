# lethyn

A Markdown note editor for the terminal, in the spirit of Obsidian: your notes on the right, a
live graph of how they link on the left, animating as you write. It works on any folder of `.md`
files, an Obsidian vault included.

![lethyn: the graph and the files on the left, a note on the right](docs/media/live-preview.png)

## Install

```sh
brew install st1vc3/tap/lethyn                 # once the tap is published
```

Or from source, with Rust 1.88 or newer:

```sh
git clone -b rust https://github.com/st1vc3/lethyn && cd lethyn
cargo install --path .
```

One binary, nothing else to install. The same app written in Python is on the
[`python` branch](https://github.com/st1vc3/lethyn/tree/python) (`lethyn-python`); both install a
`lethyn` command, so pick one.

It needs a terminal that can show images: **kitty, Ghostty or WezTerm** (not inside tmux or screen).

## Run

```sh
lethyn ~/path/to/vault      # any folder of .md files, an Obsidian vault too
lethyn                      # a generated demo vault to try it on
```

## Use

Write as in any editor; type `[[` to link to another note. These keys get you around:

| Key | |
|---|---|
| `ctrl+p` | open or create a note |
| `ctrl+t` | search the text of every note |
| `ctrl+enter` | follow the link under the cursor |
| `F3` | the view: raw, live preview, or side by side |
| `ctrl+g` / `ctrl+e` | the graph / the file browser (`esc` back) |
| `ctrl+q` | quit (notes save as you type) |

**Hold `esc` to see every key**, and let go to close it (`F1` keeps it open):

![The cheatsheet, over the app](docs/media/cheatsheet.png)

The [guide](docs/guide.md) has the rest: views, the graph, notes and folders, vim mode, settings.

## In pictures

Links grow in the graph as you type them; a note that doesn't exist yet is a grey node.

![Typing two links](docs/media/link.gif)

Three views: raw, live preview, and side by side (`F3`).

![Switching views with F3](docs/media/views.gif)

Tables and footnotes, rendered next to the Markdown they come from.

![Side by side: a table and a footnote](docs/media/side-by-side.png)

The graph growing again, like Obsidian's time-lapse (`a` in the graph; `F6` records it as a GIF).

![The graph growing note by note](docs/media/time-lapse.gif)

## More

- [Guide](docs/guide.md): every key, the views, the graph, vim mode, settings
- [Development](docs/development.md): how it works, tests, releases
- [Benchmark](benchmark.md): the Rust and Python versions side by side
- [Navigation review](navigation.md): how getting around was designed and tested

## License

[MIT](LICENSE)
