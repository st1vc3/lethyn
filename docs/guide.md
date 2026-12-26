# Guide

How to use lethyn. The [README](../README.md) has the pictures.

## Keys

The editor is in vim mode unless the settings say `editor: vim: false` (see Vim mode below). The
keys here are those of the plain editor; with vim, the app's ctrl keys move to cmd.

| Key | Action |
|---|---|
| `ctrl+p` / `ctrl+o` | quick switcher: open or create a note |
| `ctrl+f` | find in this note (see Finding text) |
| `ctrl+t` | search the text of every note: a row for each line it is in (see Searching every note) |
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
| `F3`, `ctrl+r` | pick the view: raw · live preview · side by side (see Views) |
| `F4` | save the open note as UTF-8, when its file is in another encoding (it asks first) |
| `ctrl+s` | save now (notes also autosave 1.5 s after you stop typing; see Settings below) |
| `ctrl+z` / `ctrl+shift+z` | undo / redo |
| `ctrl+x/c/v`, `ctrl+a` | cut / copy (to the system clipboard via OSC 52) / paste, select all |
| `tab` / `shift+tab` | indent / outdent list items |
| `ctrl+q` | quit |

With the mouse you can click nodes or files to open them, drag nodes, pan and zoom the graph,
select text, double-click a word, and drag either divider to resize the panes.

In a window narrower than 47 columns the editor has the whole width: `ctrl+g` or `ctrl+e` opens the
graph and the files over it (all but the status bar, which says which has the keys) until `esc`,
`ctrl+g`/`ctrl+e` again or a click on a note. A box (the switcher, a search, a question) shows over
the editor instead, and the graph and files come back when it closes.

The editor soft-wraps lines, continues lists when you press enter, and closes `[[` for you. Changes made on disk by other apps (Obsidian
itself, git) are picked up every 2 s. A clean buffer reloads; a buffer with unsaved edits keeps them.

Notes are saved the way their files were written: line endings, a byte order mark, and the
encoding. Each line keeps its own ending, `\n` (Unix), `\r\n` (Windows) or `\r` (classic Mac), even
in a file that mixes them, and a last line without one stays without one: a line you edit keeps
the ending it had, a new line gets the one most of the file's lines have, and the bytes of the
lines you didn't touch stay exactly as they were. (Every `\r` ends a line, as it does when you
paste text.)

Most notes are UTF-8. A UTF-16 file (with a byte order mark) is read as UTF-16, and any other file
that isn't UTF-8 as Windows-1252, one character per byte; such a note opens with a short message
("Opened as Windows-1252 · F4 saves it as UTF-8") and is saved back the same way, so the bytes you
didn't edit stay exactly as they were. Type a character the encoding has no room for (an emoji in
a Windows-1252 note, say) and the note is not saved: the message names the character, its line,
and the way out. Remove the character, or save the note as UTF-8: `F4` asks whether to (so does
`ctrl+s`, which can't save it as it is), and `y` rewrites the file in UTF-8 with your edits, its
line endings as they were (and without UTF-16's byte order mark, which UTF-8 doesn't need). Any
time, `F4` makes a note in another encoding UTF-8. Nothing is lost meanwhile; quitting keeps the
text aside and says where.

## Views

The editor shows Markdown three ways. `F3` (or `ctrl+r`) opens a picker: `1` `2` `3` or the arrows
and `enter`; it starts on the next view, so `F3` `enter` switches.

- **Raw** (the default): the Markdown as written, with Obsidian-like highlighting.
- **Live preview**, like Obsidian's: Markdown renders as you type. Every line but the one you are
  editing hides its markers: `**bold**` shows as **bold**, `[[Note|alias]]` as an underlined
  alias, `[text](url)` as its text, `# ` before a heading, backticks, `~~` and `==` disappear.
  Bullets become `•`, tasks `☐` and `☑` (click a box to tick it), quotes get a bar, `---` a rule
  across the page, and code fences fold away around their code block. Tables line up in columns
  (with their alignment, `│` between cells and a rule under the header; a table wider than the
  page narrows its widest columns and ends what no longer fits in `…`), and footnotes show as
  superscripts: `[^1]` as `¹`. The line under the cursor shows its source, so you always edit the
  Markdown itself, and the file never changes unless you do; in a table, the whole table does,
  so its columns don't move while you type. With the graph or the files focused, every line is
  rendered.
- **Side by side**: raw on the left, every line rendered on the right, scrolled together; `▎`
  marks the line you are on. On the rendered side a click puts the cursor there, `ctrl+click`
  follows a link and a click on a box ticks the task. From 180 columns the graph and files stay
  on the left (drag the divider to share the width); in a narrower window they fold away, and
  `ctrl+g` or `ctrl+e` opens them over the rendered side until `esc` (under 47 columns, over the
  whole window). A box that the raw side is too narrow for has the window's width while it is
  open.

`editor: view:` in the settings picks the one lethyn starts in.

Links to a heading, `[[#Heading]]` or `[[Note#Heading]]`, show as "Heading" and "Note > Heading",
and following one (`ctrl+enter`, `ctrl+click`, `gf`) puts that heading at the top, so a list of
them is a table of contents. Following a footnote jumps to where it is written out, and back.
The demo vault has a `test.md` with every kind of Markdown to try all of this on.

## Finding text

`ctrl+f` opens the find bar in the status bar, below the text, so nothing covers what it finds.
As you type, the cursor goes to the first match after where it was, every match on screen is
marked and the one the cursor is on stands out, and the bar counts them: "3 of 12", or "No
match". The search ignores case unless what you type has a capital, and goes on from the top
after the last match (the count says "from the top").

- `enter` closes the bar with the cursor on the match; `shift+enter` goes to the match before it
  and closes.
- `down` or `ctrl+f` goes on to the next match, `up` back to the one before, without closing.
- `esc` closes the bar and puts the cursor back where the find began.
- `ctrl+f` again starts with the last search, selected: type to replace it, or `enter` for its
  next match.

With vim, `/` and `?` work the same way as you type (the cursor goes there on `enter`), and the
find bar's search is vim's last search: `n` and `N` go on with it, and `ctrl+f` starts with the
last `/`, `?`, `*` or `#`. A search's matches stay marked, and the status bar says which of them
the cursor is on, until you edit the text, press `esc` in normal mode, type `:noh` or open
another note. Without vim, the marks go when the bar closes.

In a long note the count stops at 1000 ("1000+"), so finding stays quick in a note of any size.
The theme's `search_match` colours the matches, and `highlight` on `highlight_background` the
current one.

## What animates

- **Typing a `[[link]]`**: the edge grows out of the current note toward its target with a glow.
  A target that doesn't exist yet appears as a grey "unresolved" node next to the note.
- **Following an unresolved link**: the note is created, and its ghost node turns into a real one in place.
- **Deleting a link**: the edge retracts into its source and fades out. Orphaned ghosts shrink away.
- **Opening a note**: a ripple on its node, and its neighbourhood is highlighted. Highlights crossfade
  when you hover another node.
- **The link under the cursor**, or a link or file under the mouse, gets a pulsing ring in the graph.
- **New files** flash in the file browser. Notes linked to or from the open note are shown in purple.

**The graph growing again**, like Obsidian's time-lapse: `a` in the graph (`ctrl+g`) starts it
over from nothing, with the notes coming in oldest first and linking up as the layout arranges
itself. `F6` records it to a GIF, and stops once the layout has settled (or on `F6` again).

## Notes and folders

New notes and folders go in the folder selected in the file browser (`ctrl+e`, then `a` or `A`).
Renaming (`r` there, or `F2` for the open note) rewrites every `[[link]]` and Markdown link to it
across the vault, like Obsidian: `[[Old]]` becomes `[[New]]`, and a path link stays a path. Type a
path ("Archive/Old idea") to move a note or folder. `d` moves a note or folder into the vault's
`.trash` folder after a y/n, where Obsidian keeps deleted files too.

## Vim mode

The editor is modal, like vim, unless the settings say `editor: vim: false`: normal, insert,
replace, visual and visual-line modes, counts, operators with motions and text objects (`dw`,
`ciw`, `da"`, `y$`, `3dd`, `gUiw`, `d/word`), `p` `P` `u` `ctrl+r`, `.` to repeat the last change,
`%` to the matching bracket, registers (`"ayy` `"ap`, `"Ayy` appends, `"0` the last yank, `"_`
discards), `/` `?` `n` `N` search (shown as you type, see Finding text), `*` `#` for the word under
the cursor, `gf` to follow a link, `ctrl+o` `ctrl+i` back and forward, `ctrl+w h j k l` between
panes, and `:w` `:q` `ZZ` `:e name` `:rename name` `:view [raw|live|split]` `:set fenc=utf-8`
(saves the note as UTF-8, like `F4`). `@:` runs the last `:` command again, and `@@` after it too.
In visual mode `p` replaces the selection, `r` every selected character, and `u` `U` `~` change
case; `gv` selects the last selection again. There the cursor can also go just past the end of a
line (`$`, `l`), so the selection takes the line break. After `$`, `j` and `k` keep to the ends of
lines. Space and backspace go on to the next or previous line, and `gj` `gk` move by rows on the
screen where a long line wraps. Yanks go to the system clipboard too. Searches ignore case unless
what you type has a capital; `*` and `#` always ignore it. After `u` or `ctrl+r` the cursor is
where vim puts it: at the start of what changed.

- **Marks**: `ma` (`a` to `z`) marks the cursor's place in the note, `'a` goes back to its line and
  `` `a `` to the very place; both work after an operator (`d'a`, `` y`a ``). A mark stays with its
  line as lines are added or deleted above it, and goes away with its line. Each note keeps its
  own marks. `''` goes back to where the last jump (`G`, a search, `%`, a mark...) came from.
  `mA` (`A` to `Z`) marks a place in any note: `'A` or `` `A `` from another note opens it there
  (`ctrl+o` goes back). Such a mark follows its note when it is renamed and is gone when it is
  deleted; an operator can't reach into another note (`d'A` there says so). Vim's own marks work
  too: `'.` the last change, `'[` `']` the start and end of the last change or yank, `'<` `'>` the
  last visual selection, `'^` where insert mode was left. Marks last until lethyn quits.
- **Macros**: `qa` records what you type, in every mode, until `q`; `@a` plays it (`3@a` three
  times) and `@@` the last one played again. `qA` adds to macro `a`. A macro stops at the first
  key that fails (a motion that can't move, a search that finds nothing), so a macro that ends
  with `@a` repeats until then. One `u` undoes all it did. The status bar says `recording @a`
  meanwhile. Macros are kept apart from the registers, and pasted text isn't recorded.
- **Replace mode**: `R` types over the text, each character in the place of one, and adds past the
  end of the line. Backspace puts back what was there, `3R` types the text three times, and the
  whole of it is one undo step that `.` repeats. The arrows, Home and End move the cursor as in
  insert mode; as in vim, what is typed after a move is an undo step of its own, and backspace
  only moves back over what was typed before it.

Vim commands lethyn doesn't have (`K`, `H`, `Q`, `(`...) do nothing and say so in the status bar.
The cursor is a block in normal mode, a bar in insert mode and an underline in replace mode, and
the status bar shows the mode. Hold `esc` for the full list.

With vim on, every ctrl key is vim's (`ctrl+o`, `ctrl+r`, `ctrl+d`, `ctrl+e`, `ctrl+w`...), so the
app's own shortcuts move to cmd, like a Mac app: `cmd+p` open, `cmd+g` graph, `cmd+e` files,
`cmd+s` save, `cmd+[` / `cmd+]` back / forward, `cmd+shift+n` new note (kitty keeps `cmd+n`),
`cmd+/` keys. The function keys, `ctrl+q`, `ctrl+f` (find; lethyn has no vim page down) and
`ctrl+t` (search every note) stay as they are.

## Searching every note

`ctrl+t` searches the text of every note as you type, the way `ctrl+p` finds a note by its name.
Each line with a match is a row: the note (its folder dimmed), the line number and the line, with
the matches highlighted and `…` where the line goes on. The open note comes first, as it is in
the editor, then the others in the order of the file browser. The text is plain, not a pattern,
and case doesn't matter unless the query has a capital letter (as in vim with `smartcase`).
In a narrow window, where the lines would be left too little room beside the notes, each note
gets a row of its own above its lines instead.

`↑ ↓` (or `ctrl+n` `ctrl+p`, `tab` `shift+tab`), `pgup` `pgdn` and the mouse wheel move through
the rows; `enter` or a click opens the note with the cursor on the match, and `esc` or a click
outside closes the search. Back (`ctrl+alt+←`, `cmd+[`, `ctrl+o` in vim) returns to where you
were. With vim on, the query becomes the last search, so `n` and `N` go on to the next matches in
that note, and `''` goes back to where the cursor was before (where the note opened, when it is
another note).

`ctrl+t` again brings back the last query, selected: type to replace it, or `→` to add to it. A
search stops at 1000 lines ("1000+"). In a big vault it goes on in the background while you
type, so the keys never wait for it.

## Settings

Colours, transparency and a few behaviours are set in `$XDG_CONFIG_HOME/lethyn/lethyn.yml`, which
is `~/.config/lethyn/lethyn.yml` when `$XDG_CONFIG_HOME` isn't set (`--config FILE` or
`$LETHYN_CONFIG` pick another file). Every setting is optional.
`lethyn --init-config` writes the file with every setting listed at its default, commented out.

```yaml
transparent: true          # the terminal's background (and kitty's background_opacity) shows through
colors:
  accent: "#8a5cf5"        # quote hex colours: an unquoted # starts a YAML comment
  status_bar: none         # "none": same as the window background
editor:
  max_width: 92            # text column, in cells
  autosave: 1.5            # seconds
  vim: true                # vim's modal editing (see Vim mode); false: a plain editor
  view: raw                # raw, live (renders as you type) or split (side by side); see Views
graph:
  labels: true
  color_folders: true
  dot_size: 1              # how big the dots are: 2 twice as big, 0.5 half (0.25 to 4)
export:
  folder: ~/Pictures
```

Typos and bad values stop lethyn with the setting's name and a suggestion, before the screen
is touched. `--transparent` / `--no-transparent` override the file for one run. Exported
pictures and GIFs stay opaque, on `colors.background`.

A running lethyn takes new colours as soon as the file is saved: the editor, the files and the
graph redraw in them. The other settings apply on its next start. If the saved file has a
mistake, the colours stay as they were and the status bar says what is wrong.

### A theme file

`theme:` names a second file that holds only colours: `colors:` and `graph: folder_colors:`, in
the same form as above. It is meant for a theming tool to write, such as
[obojeno](https://github.com/st1vc3/obojeno), which colours lethyn from the wallpaper:

```yaml
theme: ~/.cache/obojeno/lethyn.yml
```

The theme's colours come first and the ones in `lethyn.yml` go on top, so a colour you set
yourself always wins. The theme file may be missing (lethyn then uses its own colours) and is
watched like the settings file: when it changes, a running lethyn changes with it.

## Command line

```sh
lethyn ~/path/to/vault       # a folder of .md files
lethyn --open "Some note"    # start on that note
lethyn --demo-extra 800      # the demo vault with ~950 notes, to try a big graph
lethyn --snapshot out.png    # a picture of the graph, no terminal needed (.gif: it unfolding)
lethyn --init-config         # write the settings file, every setting commented out
lethyn --help                # every option
```
