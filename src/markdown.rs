//! Markdown syntax highlighting for the editor: one line at a time, into styled spans.
//!
//! Block state that spans lines (fenced code, front matter) comes from `line_states`, so a
//! visible line can be highlighted without looking at the rest of the document.

use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;

use crate::vault::unquote;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockState {
    Plain,
    Code,
    FrontMatter,
}

/// What a span of a line is, for styling.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Text,
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    HeadingMark,
    Bullet,
    Task,
    TaskDone,
    Done,
    Quote,
    QuoteMark,
    Link,
    Unresolved,
    LinkMark,
    /// the `#` of a link to a heading: `[[Note#Heading]]`, `[[#Heading]]`
    LinkHash,
    Url,
    Bare,
    Bold,
    BoldItalic,
    Italic,
    MdMark,
    Strike,
    Mark,
    Tag,
    Code,
    CodeBlock,
    Fence,
    FrontMatter,
    Hr,
}

/// start, end (byte offsets), kind
pub type Span = (usize, usize, Kind);

static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(```|~~~)").unwrap());
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,6})(\s+)").unwrap());
static QUOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*>+\s?)").unwrap());
static LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[([ xX])\](\s|$))?").unwrap());

/// A horizontal rule: three or more of the same `-`, `*` or `_`, maybe spaced out.
fn is_rule(line: &str) -> bool {
    let t = line.trim();
    let Some(c) = t.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else { return false };
    t.chars().all(|ch| ch == c || ch.is_whitespace()) && t.chars().filter(|&ch| ch == c).count() >= 3
}
static INLINE: LazyLock<FancyRegex> = LazyLock::new(|| {
    FancyRegex::new(concat!(
        r"(?P<esc>\\[!-/:-@\[-`{-~])",
        r"|(?P<code>(?<!`)(?P<tick>`+)(?!`).+?(?<!`)(?P=tick)(?!`))",
        r"|(?P<wiki>!?\[\[(?P<target>[^\[\]|#^]*)(?P<rest>[^\[\]]*)\]\])",
        r"|(?P<mdlink>!?\[(?P<mdtext>[^\]]*)\]\((?P<url>[^)\s]*)\))",
        r"|(?P<bare>https?://[^\s<>()\[\]]+)",
        r"|(?P<bolditalic>(?P<bim>\*\*\*|___)(?=\S).+?(?<=\S)(?P=bim))",
        r"|(?P<bold>(?P<bm>\*\*|__)(?=\S).+?(?<=\S)(?P=bm))",
        r"|(?P<italic>(?<![\w*])(?P<im>[*_])(?=[^\s*_]).+?(?<=[^\s*_])(?P=im)(?![\w*]))",
        r"|(?P<strike>~~(?=\S).+?(?<=\S)~~)",
        r"|(?P<mark>==(?=\S).+?(?<=\S)==)",
        r#"|(?P<tag>(?<![\w&#/])#[^\s#.,;:!?"'()\[\]{}]*[A-Za-z_\-/][^\s#.,;:!?"'()\[\]{}]*)"#,
    ))
    .unwrap()
});

/// The block state each line is in (and starts in, for fences).
pub fn line_states(lines: &[String]) -> Vec<BlockState> {
    let mut out = Vec::with_capacity(lines.len());
    let (mut state, mut fence) = (BlockState::Plain, "");
    for (i, line) in lines.iter().enumerate() {
        if i == 0 && line.trim() == "---" && lines.len() > 1 {
            out.push(BlockState::FrontMatter);
            state = BlockState::FrontMatter;
            continue;
        }
        if state == BlockState::FrontMatter {
            out.push(BlockState::FrontMatter);
            if matches!(line.trim(), "---" | "...") {
                state = BlockState::Plain;
            }
            continue;
        }
        let m = FENCE.captures(line).map(|c| c.get(1).unwrap().as_str());
        if state == BlockState::Code {
            out.push(BlockState::Code);
            if m == Some(fence) {
                state = BlockState::Plain;
            }
        } else if let Some(f) = m {
            out.push(BlockState::Code);
            (state, fence) = (BlockState::Code, f);
        } else {
            out.push(BlockState::Plain);
        }
    }
    out
}

/// Styled spans covering `line`. `resolved(target)` says whether a wikilink target exists.
pub fn highlight(line: &str, state: BlockState, resolved: &mut dyn FnMut(&str) -> bool) -> Vec<Span> {
    match state {
        BlockState::FrontMatter => return vec![(0, line.len(), Kind::FrontMatter)],
        BlockState::Code => {
            let kind = if FENCE.is_match(line) { Kind::Fence } else { Kind::CodeBlock };
            return vec![(0, line.len(), kind)];
        }
        BlockState::Plain => {}
    }
    if is_rule(line) {
        return vec![(0, line.len(), Kind::Hr)];
    }

    let mut spans = Vec::new();
    let (mut base, mut pos) = (Kind::Text, 0);
    if let Some(m) = HEADING.captures(line) {
        base = [Kind::H1, Kind::H2, Kind::H3, Kind::H4, Kind::H5, Kind::H6][m[1].len() - 1];
        let end = m.get(0).unwrap().end();
        spans.push((0, end, Kind::HeadingMark));
        pos = end;
    } else if let Some(m) = QUOTE.captures(line) {
        let end = m.get(0).unwrap().end();
        spans.push((0, end, Kind::QuoteMark));
        (base, pos) = (Kind::Quote, end);
    }
    if base == Kind::Text
        && let Some(m) = LIST.captures(line)
    {
        let (marker, gap) = (m.get(2).unwrap(), m.get(3).unwrap());
        spans.extend([(0, marker.start(), Kind::Text), (marker.start(), gap.end(), Kind::Bullet)]);
        pos = gap.end();
        if let Some(task) = m.get(4) {
            let done = matches!(&m[5], "x" | "X");
            spans.push((task.start(), task.start() + 3, if done { Kind::TaskDone } else { Kind::Task }));
            spans.push((task.start() + 3, task.end(), Kind::Text));
            pos = task.end();
            if done {
                base = Kind::Done;
            }
        }
    }
    spans.extend(inline(line, pos, base, resolved));
    spans
}

fn inline(line: &str, mut pos: usize, base: Kind, resolved: &mut dyn FnMut(&str) -> bool) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut search = pos;
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        let (s, e) = (whole.start(), whole.end());
        if s > pos {
            spans.push((pos, s, base));
        }
        if let Some(target) = m.name("target") {
            let opener = if line[s..].starts_with('!') { 3 } else { 2 };
            let t = target.as_str().trim();
            let style = if t.is_empty() || resolved(t) { Kind::Link } else { Kind::Unresolved };
            spans.push((s, s + opener, Kind::LinkMark));
            let rest = m.name("rest").unwrap().as_str();
            let hash = s + opener + target.as_str().len();
            if let Some(bar) = rest.find('|') {
                let bar = hash + bar;
                spans.extend([(s + opener, bar + 1, Kind::LinkMark), (bar + 1, e - 2, style)]);
            } else if rest.starts_with('#') {
                spans.extend([(s + opener, hash, style), (hash, hash + 1, Kind::LinkHash), (hash + 1, e - 2, style)]);
            } else {
                spans.push((s + opener, e - 2, style));
            }
            spans.push((e - 2, e, Kind::LinkMark));
        } else if let Some(text) = m.name("mdtext") {
            let url = m.name("url").unwrap();
            spans.extend([
                (s, text.start(), Kind::LinkMark),
                (text.start(), text.end(), Kind::Link),
                (text.end(), url.start(), Kind::LinkMark),
                (url.start(), url.end(), Kind::Url),
                (url.end(), e, Kind::LinkMark),
            ]);
        } else if m.name("esc").is_some() {
            spans.extend([(s, s + 1, Kind::MdMark), (s + 1, e, base)]); // the character as itself
        } else if m.name("bolditalic").is_some() {
            spans.extend([(s, s + 3, Kind::MdMark), (s + 3, e - 3, Kind::BoldItalic), (e - 3, e, Kind::MdMark)]);
        } else if m.name("bold").is_some() || m.name("italic").is_some() {
            let (style, n) = if m.name("bold").is_some() { (Kind::Bold, 2) } else { (Kind::Italic, 1) };
            spans.extend([(s, s + n, Kind::MdMark), (s + n, e - n, style), (e - n, e, Kind::MdMark)]);
        } else {
            let kind = [("code", Kind::Code), ("bare", Kind::Bare), ("strike", Kind::Strike), ("mark", Kind::Mark)]
                .into_iter()
                .find(|(name, _)| m.name(name).is_some())
                .map_or(Kind::Tag, |(_, k)| k);
            spans.push((s, e, kind));
        }
        pos = e;
        search = if e > s { e } else { e + line[e..].chars().next().map_or(1, char::len_utf8) };
    }
    if pos < line.len() {
        spans.push((pos, line.len(), base));
    }
    spans
}

/// The link target under byte column `col` (inclusive of the brackets), if any.
pub fn link_at(line: &str, col: usize) -> Option<String> {
    let mut search = 0;
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        if whole.start() > col {
            break;
        }
        if whole.start() <= col && col <= whole.end() {
            if let Some(t) = m.name("target")
                && !t.as_str().trim().is_empty()
            {
                return Some(t.as_str().trim().to_string());
            }
            if let Some(url) = m.name("url")
                && url.as_str().ends_with(".md")
                && !url.as_str().contains("://")
            {
                let path = unquote(url.as_str());
                return Some(path[..path.len() - 3].to_string());
            }
        }
        search = whole.end().max(whole.start() + 1);
    }
    None
}

/// The note (empty: this one) and heading of a `[[Note#Heading]]` or `[[#Heading]]` link under
/// byte column `col`.
pub fn heading_link_at(line: &str, col: usize) -> Option<(String, String)> {
    let mut search = 0;
    while search <= line.len() {
        let Ok(Some(m)) = INLINE.captures_from_pos(line, search) else { break };
        let whole = m.get(0).unwrap();
        if whole.start() > col {
            break;
        }
        if col <= whole.end()
            && let (Some(target), Some(rest)) = (m.name("target"), m.name("rest"))
        {
            let rest = rest.as_str().split('|').next().unwrap_or("");
            let heading = rest.strip_prefix('#').map(str::trim).filter(|h| !h.is_empty())?;
            return Some((target.as_str().trim().to_string(), heading.to_string()));
        }
        search = whole.end().max(whole.start() + 1);
    }
    None
}

/// The text of a heading line (`## Text` -> `Text`), if it is one.
pub fn heading_text(line: &str) -> Option<&str> {
    HEADING.find(line).map(|m| line[m.end()..].trim())
}

/// A run of a line as it is shown: the source range `src` stands for `View::text[at..]` up to
/// the next piece. A verbatim piece shows its source as it is; others replace or hide it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub at: usize,
    pub src: (usize, usize),
    pub kind: Kind,
    pub verbatim: bool,
}

/// A line as the editor shows it: its source, or with live preview its Markdown rendered, like
/// Obsidian: markers hidden (`**`, `[[ ]]`, `# `, a link's url) and some drawn as what they mean
/// (bullets, task boxes, quote bars). Offsets map both ways, so the cursor, selection and mouse
/// still work in the source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub text: String,
    pub pieces: Vec<Piece>,
}

impl View {
    /// The source as it is, styled by `spans`.
    pub fn source(line: &str, spans: &[Span]) -> View {
        let mut v = View::default();
        for &(s, e, kind) in spans.iter().filter(|(s, e, _)| s < e) {
            v.show(line, (s, e), kind);
        }
        v
    }

    /// Live preview of a line that the cursor is not on.
    pub fn rendered(line: &str, state: BlockState, spans: &[Span]) -> View {
        let task = spans.iter().any(|&(_, _, k)| matches!(k, Kind::Task | Kind::TaskDone));
        let mut v = View::default();
        for &(s, e, kind) in spans.iter().filter(|(s, e, _)| s < e) {
            let text = &line[s..e];
            match kind {
                Kind::HeadingMark | Kind::MdMark | Kind::LinkMark | Kind::Url => v.replace((s, e), kind, ""),
                Kind::Bullet if task => v.replace((s, e), kind, ""),
                Kind::Bullet if matches!(text.as_bytes()[0], b'-' | b'*' | b'+') => {
                    v.replace((s, s + 1), kind, "•");
                    v.show(line, (s + 1, e), kind);
                }
                Kind::Task => v.replace((s, e), kind, "☐"),
                Kind::TaskDone => v.replace((s, e), kind, "☑"),
                Kind::QuoteMark => v.replace((s, e), kind, &text.replace('>', "│")),
                Kind::Strike | Kind::Mark => v.inner(line, (s, e), 2, kind),
                Kind::Code => v.inner(line, (s, e), text.bytes().take_while(|&b| b == b'`').count(), kind),
                // [[#Heading]] shows the heading, [[Note#Heading]] as "Note > Heading", like Obsidian
                Kind::LinkHash => v.replace((s, e), kind, if line[..s].ends_with("[[") { "" } else { " > " }),
                Kind::Fence if state == BlockState::Code => {
                    let fence = FENCE.find(text).map_or(0, |m| m.end());
                    v.replace((s, s + fence), kind, "");
                    v.show(line, (s + fence, e), kind);
                }
                Kind::Hr => v.replace((s, e), kind, "─"),
                _ => v.show(line, (s, e), kind),
            }
        }
        v
    }

    fn show(&mut self, line: &str, src: (usize, usize), kind: Kind) {
        if src.0 < src.1 {
            self.pieces.push(Piece { at: self.text.len(), src, kind, verbatim: true });
            self.text.push_str(&line[src.0..src.1]);
        }
    }

    fn replace(&mut self, src: (usize, usize), kind: Kind, text: &str) {
        self.pieces.push(Piece { at: self.text.len(), src, kind, verbatim: false });
        self.text.push_str(text);
    }

    /// `src` without its `n`-byte markers on both sides.
    fn inner(&mut self, line: &str, (s, e): (usize, usize), n: usize, kind: Kind) {
        self.replace((s, s + n), Kind::MdMark, "");
        self.show(line, (s + n, e - n), kind);
        self.replace((e - n, e), Kind::MdMark, "");
    }

    /// The end of piece `i` in the text.
    fn end(&self, i: usize) -> usize {
        self.pieces.get(i + 1).map_or(self.text.len(), |p| p.at)
    }

    /// The source offset shown at text offset `at`: inside a replaced piece, its start.
    pub fn to_source(&self, at: usize, line_len: usize) -> usize {
        for (i, p) in self.pieces.iter().enumerate() {
            if at < self.end(i) {
                return if p.verbatim { p.src.0 + (at - p.at) } else { p.src.0 };
            }
        }
        line_len
    }

    /// Where source offset `src` shows in the text: inside a hidden or replaced piece, at its start.
    pub fn to_text(&self, src: usize) -> usize {
        for p in &self.pieces {
            if src < p.src.1 {
                return if p.verbatim && src >= p.src.0 { p.at + (src - p.src.0) } else { p.at };
            }
        }
        self.text.len()
    }

    /// The piece shown at text offset `at`, if any.
    pub fn piece_at(&self, at: usize) -> Option<&Piece> {
        self.pieces.iter().enumerate().find(|&(i, p)| p.at <= at && at < self.end(i)).map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styles(line: &str, resolved: bool) -> Vec<(&str, Kind)> {
        highlight(line, BlockState::Plain, &mut |_| resolved)
            .into_iter()
            .filter(|(a, b, _)| a < b)
            .map(|(a, b, k)| (&line[a..b], k))
            .collect()
    }

    #[test]
    fn spans_cover_the_whole_line_in_order() {
        let line = "## Title with [[Link]] and **bold** `code` #tag";
        let spans = highlight(line, BlockState::Plain, &mut |_| true);
        assert_eq!(spans.iter().map(|&(a, b, _)| &line[a..b]).collect::<String>(), line);
    }

    #[test]
    fn spans_cover_every_kind_of_line() {
        for line in ["  - nested", "- [ ] task", "\t- [x] done", "1. one", "> quote", "# h", "---", "plain"] {
            let spans = highlight(line, BlockState::Plain, &mut |_| true);
            let mut at = 0;
            for &(a, b, _) in &spans {
                assert_eq!(a, at, "{line:?}: {spans:?}");
                at = b;
            }
            assert_eq!(at, line.len(), "{line:?}: {spans:?}");
        }
    }

    #[test]
    fn link_styles_follow_resolution() {
        assert!(styles("[[Gone]]", false).contains(&("Gone", Kind::Unresolved)));
        assert!(styles("[[Here]]", true).contains(&("Here", Kind::Link)));
        assert!(styles("[[target|shown]]", true).contains(&("shown", Kind::Link)));
    }

    #[test]
    fn inline_styles() {
        let s = styles("**b** _i_ ~~s~~ ==m== #tag https://x.y [t](u.md) `c`", true);
        for expected in [
            ("b", Kind::Bold),
            ("i", Kind::Italic),
            ("~~s~~", Kind::Strike),
            ("==m==", Kind::Mark),
            ("#tag", Kind::Tag),
            ("https://x.y", Kind::Bare),
            ("t", Kind::Link),
            ("u.md", Kind::Url),
            ("`c`", Kind::Code),
        ] {
            assert!(s.contains(&expected), "{expected:?} not in {s:?}");
        }
        assert!(!styles("a#b snake_case_name", true).iter().any(|(_, k)| matches!(k, Kind::Tag | Kind::Italic)));
    }

    #[test]
    fn block_states() {
        let lines: Vec<String> =
            ["---", "a: 1", "---", "text", "```py", "x = 1", "```", "after"].map(String::from).into();
        use BlockState::*;
        assert_eq!(line_states(&lines), [FrontMatter, FrontMatter, FrontMatter, Plain, Code, Code, Code, Plain]);
        assert_eq!(styles("- - -", true), [("- - -", Kind::Hr)]);
    }

    #[test]
    fn horizontal_rules() {
        for line in ["---", "***", "___", " - - - ", "*  *  *  *", "-\t-\t-"] {
            assert!(is_rule(line), "{line:?}");
        }
        for line in ["", "--", "-*-", "--- x", "- - a", "==="] {
            assert!(!is_rule(line), "{line:?}");
        }
        assert!(is_rule(&"- ".repeat(500_000))); // no backtracking blow-up on a huge line
    }

    #[test]
    fn task_and_list_markers() {
        assert_eq!(
            styles("- [x] done", true)[..4],
            [("- ", Kind::Bullet), ("[x]", Kind::TaskDone), (" ", Kind::Text), ("done", Kind::Done)]
        );
    }

    fn rendered(line: &str, state: BlockState) -> View {
        View::rendered(line, state, &highlight(line, state, &mut |_| true))
    }

    #[test]
    fn live_preview_hides_markers_and_draws_blocks() {
        for (line, shown) in [
            ("## Title **b**", "Title b"),
            ("  * item", "  • item"),
            ("- [ ] open", "☐ open"),
            ("1. one", "1. one"),
            ("> q", "│ q"),
            (">> q", "││ q"),
            ("[[T|alias]] [[x]] ![[pic.png]]", "alias x pic.png"),
            ("[text](https://x.y) `c` ~~s~~ ==m== _i_", "text c s m i"),
            ("***", "─"),
            ("#tag and https://x.y stay", "#tag and https://x.y stay"),
            ("***both*** and ___both___", "both and both"),
            ("``a ` b`` and ```c```", "a ` b and c"),
            ("\\*not italic\\* \\[\\[not a link\\]\\] a\\\\b", "*not italic* [[not a link]] a\\b"),
            ("[[#Text]] and [[Notes#Links]] and [[Notes#Links|there]]", "Text and Notes > Links and there"),
        ] {
            assert_eq!(rendered(line, BlockState::Plain).text, shown, "{line:?}");
        }
        assert_eq!(rendered("```py", BlockState::Code).text, "py");
        assert_eq!(rendered("```", BlockState::Code).text, "");
        assert_eq!(rendered("a: **1**", BlockState::FrontMatter).text, "a: **1**");
    }

    #[test]
    fn live_preview_offsets_map_both_ways() {
        let line = "- [x] **Bold** [[T|alias]]";
        let v = rendered(line, BlockState::Plain);
        assert_eq!(v.text, "☑ Bold alias");
        let (bold, shown) = (line.find("Bold").unwrap(), v.text.find("Bold").unwrap());
        assert_eq!((v.to_text(bold), v.to_source(shown, line.len())), (shown, bold));
        assert_eq!(v.to_text(bold - 1), shown); // inside a hidden marker: where it would be
        assert_eq!(v.to_source(0, line.len()), 2); // the box stands for `[x]`
        assert_eq!(v.to_source(v.text.find("alias").unwrap(), line.len()), line.find("alias").unwrap());
        assert_eq!((v.to_text(line.len()), v.to_source(v.text.len(), line.len())), (v.text.len(), line.len()));
        let task = v.piece_at(0).unwrap();
        assert_eq!((task.kind, task.src), (Kind::TaskDone, (2, 5)));

        let src = View::source(line, &highlight(line, BlockState::Plain, &mut |_| true));
        assert_eq!(src.text, line);
        assert!((0..=line.len()).all(|i| src.to_text(i) == i && src.to_source(i, line.len()) == i));
    }

    #[test]
    fn escapes_bold_italic_and_long_code_spans() {
        assert_eq!(styles("***b***", true), [("***", Kind::MdMark), ("b", Kind::BoldItalic), ("***", Kind::MdMark)]);
        let escaped =
            [("\\", Kind::MdMark), ("*", Kind::Text), ("x", Kind::Text), ("\\", Kind::MdMark), ("*", Kind::Text)];
        assert_eq!(styles("\\*x\\*", true), escaped);
        assert_eq!(styles("``a`b``", true), [("``a`b``", Kind::Code)]);
        assert!(!styles("`` `", true).iter().any(|(_, k)| *k == Kind::Code));
        assert!(styles("[[Note#Head]]", true).contains(&("#", Kind::LinkHash)));
    }

    #[test]
    fn heading_links() {
        let line = "see [[#Intro]], [[Notes#Links|there]] and [[Plain]]";
        assert_eq!(heading_link_at(line, 6), Some((String::new(), "Intro".into())));
        assert_eq!(heading_link_at(line, 20), Some(("Notes".into(), "Links".into())));
        assert_eq!(heading_link_at(line, 46), None);
        assert_eq!(heading_link_at("[[#]]", 2), None);
        assert_eq!((heading_text("## Two words "), heading_text("#tag")), (Some("Two words"), None));
    }

    #[test]
    fn link_at_finds_targets() {
        let line = "see [[Alpha#h|a]] and [[Beta]]";
        assert_eq!(link_at(line, 6).as_deref(), Some("Alpha"));
        assert_eq!(link_at(line, 4).as_deref(), Some("Alpha"));
        assert_eq!(link_at(line, 19), None);
        assert_eq!(link_at(line, 25).as_deref(), Some("Beta"));
        assert_eq!(link_at("[x](Sub/E%20F.md)", 1).as_deref(), Some("Sub/E F"));
    }
}
