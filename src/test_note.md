---
title: Markdown test
tags: [demo, test]
aliases: [Kitchen sink]
---
# Markdown test

Every kind of Markdown, to try the three views: press F3 and pick raw, live preview or side by side. The contents below are links to the headings: ctrl+enter or ctrl+click one to jump there. This note is yours to edit; lethyn never writes it again once it exists.

## Contents

1. [[#Text]]
2. [[#Headings]]
3. [[#Links]]
4. [[#Lists and tasks]]
5. [[#Quotes]]
6. [[#Code]]
7. [[#Tables]]
8. [[#Characters]]
9. [[#Not rendered yet]]

## Text

Plain text, **bold**, __bold too__, *italic*, _italic too_, ***bold italic***, ~~struck~~, ==highlighted==, `inline code` and a #tag, a #nested/tag and a #tag-with-dashes.
Markers stay as text where they mean nothing: 2 * 3 * 4, snake_case_name, a#b, 5 ~ 6. A backslash keeps one as itself: \*not italic\*, \[\[not a link\]\].

A line that is long enough to wrap, so you can see how wrapped rows keep their styles: **bold that runs on and on across the end of the row**, and a [[Movies|link that wraps]] at the end.

## Headings

# Heading 1
## Heading 2
### Heading 3
#### Heading 4
##### Heading 5
###### Heading 6

## Links

- A note: [[by-area]], and one in a folder: [[Movies]]
- With an alias: [[Books|the reading list]]
- To a heading in another note: [[Notes#Links]]
- A note that does not exist yet (ctrl+enter creates it): [[A note that does not exist yet]]
- A Markdown link to a note: [the journal](Journal.md)
- An embed: ![[Projects]]
- A web page: [lethyn on GitHub](https://github.com/st1vc3/lethyn), and a bare one: https://obsidian.md
- A footnote,[^1] written out at the end of the note: ctrl+enter on it jumps there, and back

## Lists and tasks

- A bullet
- Another, with **bold** and a [[People|link]]
  - Nested
    - Nested twice
* Stars work too
+ And pluses
1. Numbered
2. Second
   1. Nested numbers
3) Parenthesis style

- [ ] An open task (click the box in live preview or on the rendered side)
- [x] A done task
- [X] Done, with a capital X
  - [ ] A nested task

## Quotes

> A quote with **bold** and a [[Journal|link]].
> It goes on for a second line.
>> A quote inside a quote.

> [!note] A callout
> Obsidian draws this as a box; here it is a quote.

## Code

Inline: `let x = 1;` and ``code with a ` backtick``.

```rust
fn main() {
    println!("[[not a link]] inside code");
}
```

~~~python
def hello() -> str:
    return "**not bold** inside code"
~~~

	An indented line, with a tab.

---

***

___

## Tables

| Left | Centre | Right |
|:-----|:------:|------:|
| a | **b** | 1 |
| [[Movies]] | `code` | 22 |
| ☐ | ✓ | 333 |

## Characters

- Accents: é è ê ë à â ä ç ñ ü ö ø å æ œ ß
- Greek and Cyrillic: αβγδ ΩΣΦ, привет мир
- Japanese, Chinese, Korean: 日本語のメモ, 中文笔记, 한국어 메모
- Fullwidth: ＡＢＣ１２３
- Emoji: 🙂 🚀 ☕ ❤️ 👍🏽 👩‍💻 🇯🇵 1️⃣ 🏳️‍🌈
- Symbols: ✓ ✗ ★ ☆ ☐ ☑ → ← ↑ ↓ ⇒ • · …
- Maths: ∑ ∏ √ ∞ ≠ ≈ ≤ ≥ ± × ÷ ∂ ∫ π
- Box drawing: ┌─┬─┐ │ ├─┼─┤ └─┴─┘

## Not rendered yet

These show as typed, in every view, for now:

- Callouts: `> [!note]` is drawn as a quote
- Radio buttons are not Markdown; this is how people write them:
  - ( ) Option one
  - (x) Option two
  - ( ) Option three
- Images: ![a picture](picture.png)
- HTML: <kbd>ctrl</kbd>+<kbd>p</kbd>, <mark>marked</mark>
- Maths: $e^{i\pi} + 1 = 0$

[^1]: A footnote.
