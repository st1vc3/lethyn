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
    Url,
    Bare,
    Bold,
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
        r"(?P<code>`[^`]+`)",
        r"|(?P<wiki>!?\[\[(?P<target>[^\[\]|#^]*)(?P<rest>[^\[\]]*)\]\])",
        r"|(?P<mdlink>!?\[(?P<mdtext>[^\]]*)\]\((?P<url>[^)\s]*)\))",
        r"|(?P<bare>https?://[^\s<>()\[\]]+)",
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
            if let Some(bar) = rest.find('|') {
                let bar = s + opener + target.as_str().len() + bar;
                spans.extend([(s + opener, bar + 1, Kind::LinkMark), (bar + 1, e - 2, style)]);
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
