//! The find bar (ctrl+f), and what every search shows: its matches in the text, the current one
//! standing out, and how many there are in the status bar. Vim's `/` and `?` show theirs as
//! they are typed, and with vim the last search's matches stay until an edit, Esc in normal
//! mode, `:noh` or another note (a light hlsearch).

use std::rc::Rc;

use crate::editor::{Pos, text_width};
use crate::find::{Finder, MAX, Matches, Query, Span};
use crate::kitty::Event;
use crate::screen::{Style, Surface};
use crate::vault::Vault;
use crate::vim::Mode;

use super::EditorPane;
use super::draw::{fit_end, fit_input};

/// The find bar, while it is open.
pub struct Find {
    pub query: String,
    /// filled in with the last search, and selected: typing replaces it
    pub fresh: bool,
    /// the cursor, the selection's anchor and the scroll when it opened: Esc goes back there
    start: (Pos, Option<Pos>, (usize, usize)),
    /// the match the cursor is on
    current: Option<Span>,
    /// getting there went round the end of the note (true: forward, from the top)
    round: Option<bool>,
    /// the text the match was found in: (document id, version)
    seen: (u64, u64),
}

/// A search being typed after vim's `/` or `?`: the scroll before it, and the match it would go
/// to (and whether it went round, forward).
pub(super) struct Typing {
    top: (usize, usize),
    current: Option<(Span, Option<bool>)>,
    /// the text the match was found in: (document id, version)
    seen: (u64, u64),
}

/// The matches of a query in a version of a note: (query, (document id, version), matches).
pub(super) type Found = (Query, (u64, u64), Rc<Matches>);

/// What the text shows as found: the query, its counted matches, the current one.
pub(super) struct Lit {
    pub q: Query,
    pub matches: Rc<Matches>,
    pub current: Option<Span>,
}

/// How many matches there are, and which one is current: "3 of 12", "1000+ matches", "No match".
fn count_text(m: &Matches, current: Option<Span>, round: Option<bool>) -> String {
    if m.spans.is_empty() {
        return "No match".into();
    }
    let total = if m.more { format!("{MAX}+") } else { m.spans.len().to_string() };
    let mut out = match current.and_then(|c| m.index(c)) {
        Some(i) => format!("{i} of {total}"),
        None => format!("{total} matches"),
    };
    if let Some(forward) = round {
        out.push_str(if forward { " · from the top" } else { " · from the bottom" });
    }
    out
}

impl EditorPane {
    /// The matches of `q` in the note, counted once for each version of the text. A query typed
    /// on from the one before reads only the lines that one was found in.
    pub(super) fn matches(&self, q: &Query) -> Rc<Matches> {
        let key = (self.doc_id, self.doc.version);
        let mut cache = self.found.borrow_mut();
        if let Some((cq, ck, m)) = cache.as_ref()
            && cq == q
            && *ck == key
        {
            return m.clone();
        }
        let before = cache.as_ref().filter(|(_, ck, _)| *ck == key).map(|(cq, _, m)| (cq, m.as_ref()));
        let m = Rc::new(Matches::new(&self.doc.lines, q, before));
        *cache = Some((q.clone(), key, m.clone()));
        m
    }

    /// The next match of `q` after `from` (`back`: before it), and whether it went round.
    fn next_match(&self, q: &Query, from: Pos, back: bool) -> Option<(Span, bool)> {
        let m = self.matches(q);
        Finder { lines: &self.doc.lines, q, matches: Some(&m) }.next(from, back)
    }

    /// ctrl+f: the find bar opens with the last search in it, selected.
    pub fn open_find(&mut self, vault: &Vault) {
        if self.vim.as_ref().is_some_and(|v| v.cmdline.is_some()) {
            self.vim_key(vault, "esc"); // a `:` or `/` being typed gives way
        }
        let last = match &self.vim {
            Some(v) => v.last_search().unwrap_or_default().to_string(),
            None => self.last_find.clone(),
        };
        self.completion = None;
        let start = (self.doc.cur, self.doc.anchor, self.top);
        let seen = (self.doc_id, self.doc.version);
        self.find = Some(Find { fresh: !last.is_empty(), query: last, start, current: None, round: None, seen });
        self.find_from_start();
    }

    /// The query changed: the cursor goes to its first match after where the find started.
    fn find_from_start(&mut self) {
        let f = self.find.as_ref().unwrap();
        let got = Query::new(&f.query, true, false).and_then(|q| self.next_match(&q, f.start.0, false));
        self.find_go(got.map(|(s, round)| (s, round.then_some(true))));
    }

    /// Put the cursor on a match (None: back where the find started).
    fn find_go(&mut self, got: Option<(Span, Option<bool>)>) {
        let f = self.find.as_mut().unwrap();
        let (start, anchor, top) = f.start;
        let anchor = anchor.map(|a| self.doc.clamp(a)); // (the text may have changed on disk)
        (f.current, f.round) = (got.map(|g| g.0), got.and_then(|g| g.1));
        f.seen = (self.doc_id, self.doc.version);
        let visual = self.vim.as_ref().is_some_and(|v| matches!(v.mode, Mode::Visual | Mode::VisualLine));
        self.doc.anchor = anchor;
        match got {
            Some(((r, a, _), _)) => self.doc.move_to((r, a), visual),
            None => {
                self.doc.move_to(start, false);
                (self.doc.anchor, self.top) = (anchor, top);
            }
        }
        self.follow = true;
    }

    /// ctrl+f, down or up in the bar: on to the next match, or back to the one before.
    fn find_step(&mut self, back: bool) {
        let f = self.find.as_mut().unwrap();
        f.fresh = false;
        let (Some(q), Some((r, a, _))) = (Query::new(&f.query, true, false), f.current) else { return };
        let got = self.next_match(&q, (r, a), back);
        self.find_go(got.map(|(s, round)| (s, round.then_some(!back))));
    }

    /// A key while the find bar is open.
    pub fn find_key(&mut self, ev: &Event) {
        let f = self.find.as_mut().unwrap();
        let key = match ev {
            Event::Paste(text) => {
                let text = text.split(['\n', '\r']).next().unwrap_or_default(); // its first line
                if std::mem::take(&mut f.fresh) {
                    f.query.clear();
                }
                f.query.push_str(text);
                return self.find_from_start();
            }
            Event::Key(k) => k.as_str(),
            _ => return,
        };
        match key {
            "esc" => {
                self.find_go(None);
                self.find = None;
            }
            "enter" => self.find_done(false),
            "shift+enter" => {
                self.find_step(true);
                self.find_done(true);
            }
            "ctrl+f" | "down" if f.query.is_empty() => {
                let last = match &self.vim {
                    Some(v) => v.last_search().unwrap_or_default().to_string(),
                    None => self.last_find.clone(),
                };
                let f = self.find.as_mut().unwrap();
                (f.query, f.fresh) = (last, true);
                self.find_from_start();
            }
            "ctrl+f" | "down" => self.find_step(false),
            "up" => self.find_step(true),
            _ => {
                let fresh = std::mem::take(&mut f.fresh);
                let q = &mut f.query;
                match key {
                    "backspace" if fresh => q.clear(),
                    "backspace" => {
                        q.pop();
                    }
                    "alt+backspace" | "ctrl+w" | "ctrl+backspace" => {
                        let kept = q.trim_end().rfind(char::is_whitespace).map_or(0, |i| i + 1);
                        q.truncate(if fresh { 0 } else { kept });
                    }
                    "ctrl+u" | "super+backspace" => q.clear(),
                    "space" | " " => {
                        if fresh {
                            q.clear();
                        }
                        q.push(' ');
                    }
                    k if k.chars().count() == 1 => {
                        if fresh {
                            q.clear();
                        }
                        q.push_str(k);
                    }
                    _ => {
                        f.fresh = fresh; // a key the bar has no use for
                        return;
                    }
                }
                self.find_from_start();
            }
        }
    }

    /// Enter (`back`: shift+enter): the bar closes with the cursor on the match. The query is the
    /// last search: with vim, `n` and `N` go on with it.
    fn find_done(&mut self, back: bool) {
        let Some(f) = self.find.take() else { return };
        self.follow = true;
        if f.query.is_empty() {
            return;
        }
        let found = f.current.is_some();
        match self.vim.as_mut() {
            Some(v) => {
                v.searched(&mut self.doc, &f.query, back, f.start.0, found);
                v.wrapped = f.round.zip(f.current).map(|(fwd, (r, a, _))| ((r, a), fwd));
                v.settle(&mut self.doc);
            }
            None => self.last_find = f.query.clone(),
        }
        if !found {
            self.flash(&format!("Not found: {}", f.query));
        }
    }

    /// A click while the bar is open: it closes, leaving the cursor where the find took it.
    pub fn close_find(&mut self) {
        if let Some(f) = self.find.as_mut() {
            f.round = None;
            if f.current.is_none() {
                self.find = None;
                return;
            }
            self.find_done(false);
        }
    }

    // --- vim's `/` and `?` -----------------------------------------------------------------

    /// After a vim key: a search being typed shows where it would go, scrolling there; when the
    /// search is dropped, the view goes back to where it was.
    pub(super) fn after_vim_key(&mut self, key: &str) {
        let typing = self.vim.as_ref().and_then(|v| v.typing_search());
        match typing {
            Some((q, back)) => {
                let top = self.typing.as_ref().map_or(self.top, |t| t.top);
                let got = self.next_match(&q, self.doc.cur, back);
                if got.is_none() {
                    self.top = top;
                }
                let current = got.map(|(s, round)| (s, round.then_some(!back)));
                self.typing = Some(Typing { top, current, seen: (self.doc_id, self.doc.version) });
            }
            None => {
                if let Some(t) = self.typing.take()
                    && key != "enter"
                {
                    self.top = t.top;
                }
            }
        }
    }

    /// Where the view follows to: the match a search being typed would go to, else the cursor.
    pub(super) fn follow_target(&self) -> Pos {
        match self.typing.as_ref().and_then(|t| t.current) {
            Some(((r, a, _), _)) => (r, a),
            None => self.doc.cur,
        }
    }

    // --- drawing ----------------------------------------------------------------------------

    /// What the text shows as found now, if anything: the find bar's query, a search being typed
    /// after `/` or `?`, or vim's last search.
    pub(super) fn lit(&self) -> Option<Lit> {
        // a match found in the text as it was before a change (on disk) is not one any more
        let now = (self.doc_id, self.doc.version);
        if let Some(f) = &self.find {
            let q = Query::new(&f.query, true, false)?;
            return Some(Lit { matches: self.matches(&q), q, current: f.current.filter(|_| f.seen == now) });
        }
        let v = self.vim.as_ref()?;
        if let Some((q, _)) = v.typing_search() {
            let current = self.typing.as_ref().filter(|t| t.seen == now).and_then(|t| t.current).map(|c| c.0);
            return Some(Lit { matches: self.matches(&q), q, current });
        }
        let (q, _) = v.lit(&self.doc)?;
        let matches = self.matches(&q);
        let current = Finder { lines: &self.doc.lines, q: &q, matches: Some(&matches) }.at(self.doc.cur);
        Some(Lit { q, matches, current })
    }

    /// The found text in a drawn row: [a, b) of line `li` as `view` shows it.
    pub(super) fn draw_matches(
        &self,
        s: &mut Surface,
        (tx, row): (i32, i32),
        li: usize,
        view: &crate::markdown::View,
        (a, b): (usize, usize),
        lit: &Lit,
    ) {
        let t = &self.theme;
        let line = &self.doc.lines[li];
        let text = &view.text;
        let (sa, sb) = (view.to_source(a, line.len()), view.to_source(b, line.len()));
        let mut spans: Vec<(usize, usize)> = vec![];
        if lit.matches.covers(li) {
            spans.extend(lit.matches.in_range(li, sa, sb + 1).iter().map(|&(_, x, y)| (x, y)));
        } else {
            // past the matches counted: those of this row (found from a little before it)
            let mut from = sa.saturating_sub(4 * lit.q.pat.chars().count());
            while !line.is_char_boundary(from) {
                from -= 1;
            }
            lit.q.each(line, from, sb + 1, &mut |x, y| {
                if y > sa {
                    spans.push((x, y));
                }
                true
            });
        }
        let current = lit.current.filter(|c| c.0 == li).map(|c| (c.1, c.2));
        for (x, y) in spans.into_iter().filter(|&s| Some(s) != current).chain(current) {
            let (lo, hi) = (view.to_text(x).max(a), view.to_text(y).min(b));
            if hi <= lo {
                continue;
            }
            let x0 = tx + text_width(&text[a..lo]) as i32;
            let w = text_width(&text[lo..hi]) as i32;
            if Some((x, y)) == current {
                s.restyle(x0, row, w, t.highlight, t.highlight_background);
            } else {
                s.restyle_bg(x0, row, w, t.bg(t.search_match));
            }
        }
    }

    /// The find bar, in the status bar from `x`. Returns the cursor's cell.
    pub(super) fn draw_find(&self, s: &mut Surface, x: i32, y: i32) -> (i32, i32) {
        let t = &self.theme;
        let f = self.find.as_ref().unwrap();
        let status = Style::new(t.muted, t.bg(t.status_bar));
        let x = s.put(x, y, " FIND ", Style::new(t.badge, t.accent).bold(true), None) + 1;
        let (count, none) = match self.lit() {
            Some(lit) => (count_text(&lit.matches, lit.current, f.round), lit.matches.spans.is_empty()),
            None => (String::new(), false),
        };
        // in a narrow pane the count goes shorter ("· from the top" first), then away, before the
        // query has too little room
        let room_for = |c: &str| self.w - 1 - text_width(c) as i32 - 2 - x;
        let want = (text_width(&f.query) as i32).clamp(1, 8);
        let short = count.split(" · ").next().unwrap_or_default().to_string();
        let count = [count.clone(), short, String::new()].into_iter().find(|c| room_for(c) >= want).unwrap_or_default();
        let rx = self.w - 1 - text_width(&count) as i32;
        s.put(rx, y, &count, status.fg(if none { t.recording } else { t.foreground }), None);
        let room = (rx - 2 - x).max(1) as usize;
        let shown = fit_input(&f.query, room);
        let style = if f.fresh { status.fg(t.foreground).bg(t.bg(t.selection)) } else { status.fg(t.foreground) };
        let end = s.put(x, y, &shown, style, Some(rx - 1));
        let hints = ["enter go · ↑↓ next, previous · esc back", "enter go · esc back", "esc back"];
        let gap = if count.is_empty() { 0 } else { 3 };
        if let Some(h) = hints.iter().find(|h| end + 3 + text_width(h) as i32 + gap <= rx) {
            s.put(rx - gap - text_width(h) as i32, y, h, status.fg(t.faint), None);
        }
        (end, y)
    }

    /// Vim's search count after `/foo` or `n`, for the status bar: "3 of 12", when the cursor is
    /// on a match of the last search (or a search is being typed), and whether there is none.
    pub(super) fn search_count(&self) -> Option<(String, bool)> {
        let v = self.vim.as_ref()?;
        let lit = self.lit()?;
        if v.typing_search().is_some() {
            let round = self.typing.as_ref().and_then(|t| t.current).and_then(|c| c.1);
            return Some((count_text(&lit.matches, lit.current, round), lit.matches.spans.is_empty()));
        }
        let cur = lit.current?;
        let round = v.wrapped.filter(|w| w.0 == (cur.0, cur.1)).map(|w| w.1);
        let back = v.lit(&self.doc).is_some_and(|(_, back)| back);
        let pat = fit_end(&lit.q.pat, 24);
        let count = count_text(&lit.matches, Some(cur), round);
        Some((format!("{}{pat} {count}", if back { '?' } else { '/' }), false))
    }
}
