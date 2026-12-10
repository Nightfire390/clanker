//! Transcript navigation: a Vim-style cursor, visual selection, search and
//! yank over the rendered (wrapped) transcript of a pane.
//!
//! Positions are `(display row, char column)` in the *content* of rendered
//! rows: UI chrome (gutters, code-block borders, role markers) is not part of
//! a row's text, so the cursor never lands on it and yanks never copy it.
//! Motions move over display rows (what you see, like Vim with `gj`/`gk`);
//! yanks join wrapped rows back into their logical lines, and a selection
//! covering exactly one message yields that message's original source text
//! (Markdown included); code fences yank as their original "```lang" lines.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What a rendered row is, for yank and navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum RowKind {
    #[default]
    Text,
    /// A message header ("You", "Assistant model"): skipped by yanks.
    Header,
    /// A line inside a fenced code block.
    Code,
    /// A code fence (yanks as its original "```lang" line).
    Fence,
    /// Tool call summaries and tool output previews.
    Tool,
    /// UI notes ("… 12 more lines", "interrupted"): skipped by yanks.
    Meta,
    Blank,
}

/// One rendered transcript row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// The content, without chrome or trailing padding.
    pub text: String,
    /// Chars of chrome before the content in the rendered line.
    pub chrome: usize,
    pub kind: RowKind,
    /// The message (event index) the row belongs to.
    pub msg: usize,
    /// Code block id, for `Code` and `Fence` rows.
    pub code: Option<usize>,
    /// The row continues the previous row's logical line (soft wrap)...
    pub cont: bool,
    /// ...after a space that wrapping removed.
    pub space: bool,
    /// Text to yank instead of `text` (code fences).
    pub src: Option<String>,
    /// Attachment chip: index into the message's attachments.
    pub att: Option<usize>,
}

impl Row {
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }
}

/// The rows of a pane: the cached history plus the in-flight streaming part.
#[derive(Clone, Copy)]
pub struct Doc<'a> {
    pub a: &'a [Row],
    pub b: &'a [Row],
}

impl<'a> Doc<'a> {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn new(a: &'a [Row]) -> Self {
        Doc { a, b: &[] }
    }
    pub fn len(&self) -> usize {
        self.a.len() + self.b.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn row(&self, i: usize) -> &'a Row {
        if i < self.a.len() {
            &self.a[i]
        } else {
            &self.b[i - self.a.len()]
        }
    }
    fn chars(&self, i: usize) -> Vec<char> {
        self.row(i).text.chars().collect()
    }
    fn rlen(&self, i: usize) -> usize {
        self.row(i).len()
    }
    /// All rows of the message at row `r`.
    pub fn msg_range(&self, r: usize) -> (usize, usize) {
        let m = self.row(r).msg;
        let mut a = r;
        while a > 0 && self.row(a - 1).msg == m {
            a -= 1;
        }
        let mut b = r;
        while b + 1 < self.len() && self.row(b + 1).msg == m {
            b += 1;
        }
        (a, b)
    }
    /// The message's content rows: no header, no trailing blank/meta rows.
    pub fn body_range(&self, r: usize) -> Option<(usize, usize)> {
        let (mut a, mut b) = self.msg_range(r);
        while a <= b && self.row(a).kind == RowKind::Header {
            a += 1;
        }
        while b > a && matches!(self.row(b).kind, RowKind::Blank | RowKind::Meta) {
            b -= 1;
        }
        (a <= b && !matches!(self.row(b).kind, RowKind::Blank | RowKind::Header)).then_some((a, b))
    }
    /// Rows of the code block at `r`: (first fence, last fence).
    pub fn code_range(&self, r: usize) -> Option<(usize, usize)> {
        let id = self.row(r).code?;
        let mut a = r;
        while a > 0 && self.row(a - 1).code == Some(id) {
            a -= 1;
        }
        let mut b = r;
        while b + 1 < self.len() && self.row(b + 1).code == Some(id) {
            b += 1;
        }
        Some((a, b))
    }
}

fn first_nonblank(doc: &Doc, r: usize) -> usize {
    doc.row(r)
        .text
        .chars()
        .position(|c| !c.is_whitespace())
        .unwrap_or(0)
}

// ----- search ----------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Search {
    pub pat: String,
    pub fwd: bool,
    /// Whole words only (`*`, `#`).
    pub word: bool,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Matches of `pat` in `text` as char ranges `[start, end)`. Smart-case: the
/// match ignores case unless the pattern has an uppercase letter.
pub fn find_all(text: &str, pat: &str, word: bool) -> Vec<(usize, usize)> {
    let p: Vec<char> = pat.chars().collect();
    if p.is_empty() {
        return vec![];
    }
    let cs = p.iter().any(|c| c.is_uppercase());
    let fold = |c: char| {
        if cs {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let t: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i + p.len() <= t.len() {
        let hit = p.iter().zip(&t[i..]).all(|(a, b)| fold(*a) == fold(*b));
        let bounded = !word
            || ((i == 0 || !is_word(t[i - 1]))
                && (i + p.len() == t.len() || !is_word(t[i + p.len()])));
        if hit && bounded {
            out.push((i, i + p.len()));
            i += p.len();
        } else {
            i += 1;
        }
    }
    out
}

fn find_next(
    doc: &Doc,
    from: (usize, usize),
    pat: &str,
    word: bool,
    fwd: bool,
) -> Option<(usize, usize)> {
    let n = doc.len();
    if n == 0 || pat.is_empty() {
        return None;
    }
    let (r0, c0) = from;
    for step in 0..=n {
        let r = if fwd {
            (r0 + step) % n
        } else {
            (r0 + n - step % n) % n
        };
        let ms = find_all(&doc.row(r).text, pat, word);
        let pick = if fwd {
            ms.iter()
                .map(|m| m.0)
                .find(|&s| step > 0 && step < n || (step == 0 && s > c0) || (step == n && s <= c0))
        } else {
            ms.iter()
                .rev()
                .map(|m| m.0)
                .find(|&s| step > 0 && step < n || (step == 0 && s < c0) || (step == n && s >= c0))
        };
        if let Some(s) = pick {
            return Some((r, s));
        }
    }
    None
}

// ----- state -------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VKind {
    Char,
    Line,
    Block,
}

/// The `/` or `?` prompt being typed.
#[derive(Clone, Debug)]
pub struct Prompt {
    pub fwd: bool,
    pub text: String,
    origin: (usize, usize, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Yank {
    pub text: String,
    pub linewise: bool,
    pub reg: Option<char>,
}

#[derive(Debug, PartialEq)]
pub enum TOut {
    Handled,
    /// Not a transcript key (Esc with nothing to cancel, Enter, ...).
    Unhandled,
    Yank(Yank),
    Error(String),
}

/// A selection: rows `r1..=r2`; for `Char` columns `c1..=c2` (first/last
/// row); for `Block` the column range on every row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sel {
    pub kind: VKind,
    pub r1: usize,
    pub c1: usize,
    pub r2: usize,
    pub c2: usize,
}

#[derive(Debug, Default)]
pub struct TState {
    pub row: usize,
    pub col: usize,
    want: usize,
    /// First visible row and viewport height (kept in sync by the view).
    pub top: usize,
    pub h: usize,
    /// Visual mode: kind and anchor (row, col).
    pub visual: Option<(VKind, usize, usize)>,
    pending: Vec<KeyEvent>,
    last_find: Option<(char, char)>,
    pub search: Option<Search>,
    /// Highlight `search` matches.
    pub hl: bool,
    pub prompt: Option<Prompt>,
    /// The cursor was placed at least once.
    pub placed: bool,
    /// Width the rows were laid out for, and the cursor anchored to its
    /// message (message index, row offset) to survive re-wrapping.
    pub width: usize,
    pub anchor: (usize, usize),
    /// `m{a-z}` marks: (message, row within it, column); `'` is the last jump.
    marks: std::collections::HashMap<char, (usize, usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tok {
    Ch(char),
    Ctrl(char),
    Key(KeyCode),
}

fn tok(k: &KeyEvent) -> Tok {
    match k.code {
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::CONTROL) => {
            Tok::Ctrl(c.to_ascii_lowercase())
        }
        KeyCode::Char(c) => Tok::Ch(c),
        KeyCode::Left => Tok::Ch('h'),
        KeyCode::Right => Tok::Ch('l'),
        KeyCode::Up => Tok::Ch('k'),
        KeyCode::Down => Tok::Ch('j'),
        KeyCode::Home => Tok::Ch('0'),
        KeyCode::End => Tok::Ch('$'),
        KeyCode::PageUp => Tok::Ctrl('b'),
        KeyCode::PageDown => Tok::Ctrl('f'),
        c => Tok::Key(c),
    }
}

enum Exec {
    More,
    Done(TOut),
}

/// A motion target.
#[derive(Clone, Copy, Debug)]
struct To {
    row: usize,
    col: usize,
    linewise: bool,
    inclusive: bool,
    keep_want: bool,
}

enum Mo {
    More,
    Fail,
    To(To),
}

fn count(toks: &[Tok], mut i: usize) -> (Option<usize>, usize) {
    let mut n: Option<usize> = None;
    while let Some(Tok::Ch(c)) = toks.get(i) {
        match c.to_digit(10) {
            Some(d) if d > 0 || n.is_some() => {
                n = Some(
                    n.unwrap_or(0)
                        .saturating_mul(10)
                        .saturating_add(d as usize)
                        .min(99_999),
                );
                i += 1;
            }
            _ => break,
        }
    }
    (n, i)
}

/// Char class for word motions: 0 blank, 1 word, 2 punctuation.
fn cls(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        0
    } else if big || is_word(c) {
        1
    } else {
        2
    }
}

impl TState {
    pub fn pending_keys(&self) -> &[KeyEvent] {
        &self.pending
    }

    /// Visual sub-mode label for the footer.
    pub fn label(&self) -> &'static str {
        if self.prompt.is_some() {
            return "SEARCH";
        }
        match self.visual.map(|v| v.0) {
            None => "TRANSCRIPT",
            Some(VKind::Char) => "T-VISUAL",
            Some(VKind::Line) => "T-V-LINE",
            Some(VKind::Block) => "T-V-BLOCK",
        }
    }

    /// The pattern to highlight: the prompt being typed, or the last search.
    pub fn hl_pattern(&self) -> Option<(&str, bool)> {
        match &self.prompt {
            Some(p) if !p.text.is_empty() => Some((p.text.as_str(), false)),
            Some(_) => None,
            None => self
                .search
                .as_ref()
                .filter(|_| self.hl)
                .map(|s| (s.pat.as_str(), s.word)),
        }
    }

    pub fn clamp(&mut self, doc: &Doc) {
        if doc.is_empty() {
            self.row = 0;
            self.col = 0;
            return;
        }
        self.row = self.row.min(doc.len() - 1);
        let len = doc.rlen(self.row);
        self.col = self.col.min(len.saturating_sub(1));
        if let Some((_, ar, ac)) = &mut self.visual {
            *ar = (*ar).min(doc.len() - 1);
            *ac = (*ac).min(doc.rlen(*ar).saturating_sub(1));
        }
    }

    fn set(&mut self, doc: &Doc, row: usize, col: usize) {
        self.row = row;
        self.col = col;
        self.want = col;
        self.clamp(doc);
    }

    /// Set mark `c` at the cursor, anchored to its message like the cursor is.
    fn set_mark(&mut self, doc: &Doc, c: char) {
        if doc.is_empty() {
            return;
        }
        let (a, _) = doc.msg_range(self.row.min(doc.len() - 1));
        let key = if c == '`' { '\'' } else { c };
        self.marks
            .insert(key, (doc.row(a).msg, self.row - a, self.col));
    }

    /// Where mark `c` is now: (row, col), if its message still exists.
    fn mark_pos(&self, doc: &Doc, c: char) -> Option<(usize, usize)> {
        let key = if c == '`' { '\'' } else { c };
        let &(m, off, col) = self.marks.get(&key)?;
        let first = (0..doc.len()).find(|&r| doc.row(r).msg == m)?;
        let (a, b) = doc.msg_range(first);
        Some(((a + off).min(b), col))
    }

    /// Remember the cursor relative to its message (see `reanchor`).
    pub fn remember(&mut self, doc: &Doc) {
        if doc.is_empty() {
            return;
        }
        let (a, _) = doc.msg_range(self.row.min(doc.len() - 1));
        self.anchor = (doc.row(a).msg, self.row - a);
    }

    /// After the rows were laid out again at a new width: put the cursor back
    /// on its message.
    pub fn reanchor(&mut self, doc: &Doc) {
        let (m, off) = self.anchor;
        if let Some(first) = (0..doc.len()).find(|&r| doc.row(r).msg == m) {
            let (a, b) = doc.msg_range(first);
            self.row = (a + off).min(b);
            self.visual = None;
            self.clamp(doc);
        }
    }

    /// Put the cursor somewhere useful when the transcript gets focus: kept
    /// if visible, else on the last message header in view.
    pub fn place(&mut self, doc: &Doc) {
        if doc.is_empty() {
            return;
        }
        let h = self.h.max(1);
        let bottom = (self.top + h).min(doc.len()) - 1;
        if self.placed && self.row >= self.top && self.row <= bottom {
            return;
        }
        self.placed = true;
        let r = (self.top..=bottom)
            .rev()
            .find(|&r| doc.row(r).kind == RowKind::Header)
            .unwrap_or(bottom);
        self.set(doc, r, 0);
        self.remember(doc);
    }

    /// Keep the cursor inside the viewport `[top, top + h)`.
    fn cursor_into_view(&mut self, doc: &Doc) {
        let h = self.h.max(1);
        if self.row < self.top {
            self.row = self.top;
        } else if self.row >= self.top + h {
            self.row = self.top + h - 1;
        }
        self.clamp(doc);
        self.col = self.want.min(doc.rlen(self.row).saturating_sub(1));
    }

    fn max_top(&self, doc: &Doc) -> usize {
        doc.len().saturating_sub(self.h.max(1))
    }

    pub fn handle(
        &mut self,
        doc: &Doc,
        k: KeyEvent,
        src: &dyn Fn(usize) -> Option<String>,
    ) -> TOut {
        if doc.is_empty() {
            self.pending.clear();
            return if k.code == KeyCode::Esc {
                TOut::Unhandled
            } else {
                TOut::Handled
            };
        }
        self.clamp(doc);
        if self.prompt.is_some() {
            return self.prompt_key(doc, k);
        }
        if k.code == KeyCode::Esc {
            if !self.pending.is_empty() {
                self.pending.clear();
            } else if self.visual.is_some() {
                self.visual = None;
            } else if self.hl {
                self.hl = false;
            } else {
                return TOut::Unhandled;
            }
            return TOut::Handled;
        }
        self.pending.push(k);
        let toks: Vec<Tok> = self.pending.iter().map(tok).collect();
        match self.exec(doc, &toks, src) {
            Exec::More => TOut::Handled,
            Exec::Done(o) => {
                self.pending.clear();
                self.clamp(doc);
                self.remember(doc);
                o
            }
        }
    }

    fn exec(&mut self, doc: &Doc, toks: &[Tok], src: &dyn Fn(usize) -> Option<String>) -> Exec {
        let mut i = 0;
        let mut reg = None;
        if toks[0] == Tok::Ch('"') {
            match toks.get(1) {
                None => return Exec::More,
                Some(Tok::Ch(c)) if c.is_ascii_alphanumeric() || matches!(c, '"' | '+' | '*') => {
                    reg = Some(*c)
                }
                _ => return Exec::Done(TOut::Unhandled),
            }
            i = 2;
        }
        let (cnt, i) = count(toks, i);
        let Some(&t) = toks.get(i) else {
            return Exec::More;
        };
        let n = cnt.unwrap_or(1);
        let visual = self.visual.is_some();
        let h = self.h.max(1);
        match t {
            Tok::Ch('m') => {
                return match toks.get(i + 1) {
                    None => Exec::More,
                    Some(Tok::Ch(c)) if c.is_ascii_alphabetic() || matches!(c, '\'' | '`') => {
                        self.set_mark(doc, *c);
                        Exec::Done(TOut::Handled)
                    }
                    Some(_) => Exec::Done(TOut::Unhandled),
                };
            }
            Tok::Ch('y') if visual => {
                let sel = self.selection().expect("visual");
                return Exec::Done(self.yank(doc, sel, reg, src));
            }
            Tok::Ch('Y') if visual => {
                let s = self.selection().expect("visual");
                let sel = Sel {
                    kind: VKind::Line,
                    ..s
                };
                return Exec::Done(self.yank(doc, sel, reg, src));
            }
            Tok::Ch('y') => {
                let (c2, j) = count(toks, i + 1);
                let Some(&t2) = toks.get(j) else {
                    return Exec::More;
                };
                let n = n * c2.unwrap_or(1);
                if t2 == Tok::Ch('y') {
                    return Exec::Done(self.yank_rows(doc, n, reg, src));
                }
                if let Tok::Ch(c @ ('i' | 'a')) = t2 {
                    let Some(Tok::Ch(o)) = toks.get(j + 1) else {
                        return if toks.len() > j + 1 {
                            Exec::Done(TOut::Unhandled)
                        } else {
                            Exec::More
                        };
                    };
                    return Exec::Done(match self.object(doc, c == 'i', *o) {
                        Some(sel) => self.yank(doc, sel, reg, src),
                        None => TOut::Handled,
                    });
                }
                let cnt2 = cnt.or(c2).map(|_| n);
                return match self.motion(doc, &toks[j..], cnt2) {
                    Mo::More => Exec::More,
                    Mo::Fail => Exec::Done(TOut::Handled),
                    Mo::To(to) => {
                        let sel = self.motion_sel(doc, to);
                        Exec::Done(self.yank(doc, sel, reg, src))
                    }
                };
            }
            Tok::Ch('Y') => return Exec::Done(self.yank_rows(doc, n, reg, src)),
            Tok::Ch('v') | Tok::Ch('V') | Tok::Ctrl('v') => {
                let kind = match t {
                    Tok::Ch('v') => VKind::Char,
                    Tok::Ch('V') => VKind::Line,
                    _ => VKind::Block,
                };
                self.visual = match self.visual {
                    Some((k, _, _)) if k == kind => None,
                    Some((_, ar, ac)) => Some((kind, ar, ac)),
                    None => Some((kind, self.row, self.col)),
                };
                return Exec::Done(TOut::Handled);
            }
            Tok::Ch('o') if visual => {
                if let Some((k, ar, ac)) = self.visual {
                    self.visual = Some((k, self.row, self.col));
                    self.set(doc, ar, ac);
                }
                return Exec::Done(TOut::Handled);
            }
            Tok::Ch(c @ ('i' | 'a')) if visual => {
                let Some(Tok::Ch(o)) = toks.get(i + 1) else {
                    return if toks.len() > i + 1 {
                        Exec::Done(TOut::Unhandled)
                    } else {
                        Exec::More
                    };
                };
                if let Some(sel) = self.object(doc, c == 'i', *o) {
                    let kind = match (self.visual.map(|v| v.0), sel.kind) {
                        (Some(VKind::Block), _) => VKind::Block,
                        (_, VKind::Line) => VKind::Line,
                        (Some(k), _) => k,
                        (None, k) => k,
                    };
                    self.visual = Some((kind, sel.r1, sel.c1));
                    self.row = sel.r2;
                    self.col = sel.c2;
                    self.want = sel.c2;
                }
                return Exec::Done(TOut::Handled);
            }
            Tok::Ch(c @ ('/' | '?')) => {
                self.prompt = Some(Prompt {
                    fwd: c == '/',
                    text: String::new(),
                    origin: (self.row, self.col, self.top),
                });
                return Exec::Done(TOut::Handled);
            }
            Tok::Ch(c @ ('n' | 'N')) => {
                let Some(s) = self.search.clone() else {
                    return Exec::Done(TOut::Error("no previous search".into()));
                };
                let fwd = s.fwd == (c == 'n');
                self.hl = true;
                return Exec::Done(self.search_jump(doc, &s.pat, s.word, fwd, n));
            }
            Tok::Ch(c @ ('*' | '#')) => {
                let chars = doc.chars(self.row);
                let mut a = self.col;
                while a < chars.len() && !is_word(chars[a]) {
                    a += 1;
                }
                if a >= chars.len() {
                    return Exec::Done(TOut::Error("no word under the cursor".into()));
                }
                let mut s = a;
                while s > 0 && is_word(chars[s - 1]) {
                    s -= 1;
                }
                let mut e = a;
                while e < chars.len() && is_word(chars[e]) {
                    e += 1;
                }
                let pat: String = chars[s..e].iter().collect();
                self.search = Some(Search {
                    pat: pat.clone(),
                    fwd: c == '*',
                    word: true,
                });
                self.hl = true;
                self.col = s;
                return Exec::Done(self.search_jump(doc, &pat, true, c == '*', n));
            }
            Tok::Ctrl(c @ ('e' | 'y' | 'd' | 'u' | 'f' | 'b')) => {
                let maxt = self.max_top(doc);
                let half = (h / 2).max(1);
                let page = h.saturating_sub(2).max(1);
                match c {
                    'e' => self.top = (self.top + n).min(maxt),
                    'y' => self.top = self.top.saturating_sub(n),
                    'd' => {
                        self.top = (self.top + half).min(maxt);
                        self.row = (self.row + half).min(doc.len() - 1);
                    }
                    'u' => {
                        self.top = self.top.saturating_sub(half);
                        self.row = self.row.saturating_sub(half);
                    }
                    'f' => self.top = (self.top + page * n).min(maxt),
                    _ => self.top = self.top.saturating_sub(page * n),
                }
                self.cursor_into_view(doc);
                return Exec::Done(TOut::Handled);
            }
            _ => {}
        }
        match self.motion(doc, &toks[i..], cnt) {
            Mo::More => Exec::More,
            Mo::Fail => Exec::Done(TOut::Unhandled),
            Mo::To(to) => {
                let jump = match toks[i] {
                    Tok::Ch('G' | '\'' | '`') => true,
                    Tok::Ch('g') => toks.get(i + 1) == Some(&Tok::Ch('g')),
                    _ => false,
                };
                if jump {
                    self.set_mark(doc, '\'');
                }
                self.row = to.row;
                self.col = to.col;
                if !to.keep_want {
                    self.want = to.col;
                }
                Exec::Done(TOut::Handled)
            }
        }
    }

    fn motion(&mut self, doc: &Doc, toks: &[Tok], cnt: Option<usize>) -> Mo {
        let n = cnt.unwrap_or(1);
        let last = doc.len() - 1;
        let (r, c) = (self.row, self.col);
        let len = doc.rlen(r);
        let to = |row: usize, col: usize| To {
            row,
            col,
            linewise: false,
            inclusive: false,
            keep_want: false,
        };
        let lw = |row: usize, col: usize| To {
            row,
            col,
            linewise: true,
            inclusive: false,
            keep_want: false,
        };
        let h = self.h.max(1);
        let m = match toks[0] {
            Tok::Ch('h') | Tok::Key(KeyCode::Backspace) => to(r, c.saturating_sub(n)),
            Tok::Ch('l') | Tok::Ch(' ') => to(r, (c + n).min(len.saturating_sub(1))),
            Tok::Ch(k @ ('j' | 'k')) => {
                let row = if k == 'j' {
                    (r + n).min(last)
                } else {
                    r.saturating_sub(n)
                };
                let col = if self.want == usize::MAX {
                    doc.rlen(row).saturating_sub(1)
                } else {
                    self.want.min(doc.rlen(row).saturating_sub(1))
                };
                To {
                    keep_want: true,
                    ..lw(row, col)
                }
            }
            Tok::Ch('0') => to(r, 0),
            Tok::Ch('^') => to(r, first_nonblank(doc, r)),
            Tok::Ch('$') => {
                let row = (r + n - 1).min(last);
                self.want = usize::MAX;
                To {
                    inclusive: true,
                    keep_want: true,
                    ..to(row, doc.rlen(row).saturating_sub(1))
                }
            }
            Tok::Ch(k @ ('w' | 'W')) => {
                let mut p = (r, c);
                for _ in 0..n {
                    p = self.word_fwd(doc, p, k == 'W');
                }
                to(p.0, p.1)
            }
            Tok::Ch(k @ ('b' | 'B')) => {
                let mut p = (r, c);
                for _ in 0..n {
                    p = self.word_back(doc, p, k == 'B');
                }
                to(p.0, p.1)
            }
            Tok::Ch(k @ ('e' | 'E')) => {
                let mut p = (r, c);
                for _ in 0..n {
                    p = self.word_end(doc, p, k == 'E');
                }
                To {
                    inclusive: true,
                    ..to(p.0, p.1)
                }
            }
            Tok::Ch('g') => match toks.get(1) {
                None => return Mo::More,
                Some(Tok::Ch('g')) => {
                    let row = cnt.map_or(0, |n| (n - 1).min(last));
                    lw(row, first_nonblank(doc, row))
                }
                _ => return Mo::Fail,
            },
            Tok::Ch('G') => {
                let row = cnt.map_or(last, |n| (n - 1).min(last));
                lw(row, first_nonblank(doc, row))
            }
            Tok::Ch('H') => {
                let row = (self.top + n - 1).min(last);
                lw(row, first_nonblank(doc, row))
            }
            Tok::Ch('L') => {
                let bottom = (self.top + h).min(doc.len()) - 1;
                let row = bottom.saturating_sub(n - 1).max(self.top.min(last));
                lw(row, first_nonblank(doc, row))
            }
            Tok::Ch('M') => {
                let bottom = (self.top + h).min(doc.len()) - 1;
                let row = (self.top + bottom) / 2;
                lw(row, first_nonblank(doc, row))
            }
            Tok::Ch(k @ ('\'' | '`')) => {
                let Some(Tok::Ch(c)) = toks.get(1) else {
                    return if toks.len() > 1 { Mo::Fail } else { Mo::More };
                };
                match self.mark_pos(doc, *c) {
                    Some((row, col)) if k == '`' => to(row, col),
                    Some((row, _)) => lw(row, first_nonblank(doc, row)),
                    None => return Mo::Fail,
                }
            }
            Tok::Ch(k @ ('f' | 't' | 'F' | 'T')) => {
                let Some(Tok::Ch(ch)) = toks.get(1) else {
                    return if toks.len() > 1 { Mo::Fail } else { Mo::More };
                };
                self.last_find = Some((k, *ch));
                match self.find(doc, k, *ch, n) {
                    Some(t) => t,
                    None => return Mo::Fail,
                }
            }
            Tok::Ch(k @ (';' | ',')) => {
                let Some((f, ch)) = self.last_find else {
                    return Mo::Fail;
                };
                let f = if k == ',' {
                    match f {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    f
                };
                // `;` after `t` must not stick right before the same char.
                let saved = self.col;
                let chars = doc.chars(r);
                if f == 't' && chars.get(c + 1) == Some(&ch) {
                    self.col = c + 1;
                } else if f == 'T' && c > 0 && chars.get(c - 1) == Some(&ch) {
                    self.col = c - 1;
                }
                let res = self.find(doc, f, ch, n);
                self.col = saved;
                match res {
                    Some(t) => t,
                    None => return Mo::Fail,
                }
            }
            Tok::Ch(k @ ('{' | '}')) => {
                let mut row = r;
                for _ in 0..n {
                    row = para(doc, row, k == '}');
                }
                to(row, 0)
            }
            Tok::Ch(k @ ('[' | ']')) => match toks.get(1) {
                None => return Mo::More,
                Some(Tok::Ch(w @ ('m' | 'c'))) => {
                    let row = if *w == 'm' {
                        msg_jump(doc, r, k == ']', n)
                    } else {
                        code_jump(doc, r, k == ']', n)
                    };
                    match row {
                        Some(row) => lw(row, first_nonblank(doc, row)),
                        None => return Mo::Fail,
                    }
                }
                _ => return Mo::Fail,
            },
            Tok::Ch('+') | Tok::Key(KeyCode::Enter) => {
                let row = (r + n).min(last);
                lw(row, first_nonblank(doc, row))
            }
            Tok::Ch('-') => {
                let row = r.saturating_sub(n);
                lw(row, first_nonblank(doc, row))
            }
            _ => return Mo::Fail,
        };
        Mo::To(m)
    }

    fn find(&self, doc: &Doc, k: char, ch: char, n: usize) -> Option<To> {
        let chars = doc.chars(self.row);
        let c = self.col;
        let mut hits = 0;
        let col = if matches!(k, 'f' | 't') {
            let mut found = None;
            for (i, x) in chars.iter().enumerate().skip(c + 1) {
                if *x == ch {
                    hits += 1;
                    if hits == n {
                        found = Some(if k == 't' { i - 1 } else { i });
                        break;
                    }
                }
            }
            found?
        } else {
            let mut found = None;
            for i in (0..c).rev() {
                if chars[i] == ch {
                    hits += 1;
                    if hits == n {
                        found = Some(if k == 'T' { i + 1 } else { i });
                        break;
                    }
                }
            }
            found?
        };
        Some(To {
            row: self.row,
            col,
            linewise: false,
            inclusive: matches!(k, 'f' | 't'),
            keep_want: false,
        })
    }

    fn word_fwd(&self, doc: &Doc, (mut r, mut c): (usize, usize), big: bool) -> (usize, usize) {
        let mut chars = doc.chars(r);
        if c < chars.len() {
            let k = cls(chars[c], big);
            while c < chars.len() && k != 0 && cls(chars[c], big) == k {
                c += 1;
            }
        }
        loop {
            while c < chars.len() && cls(chars[c], big) == 0 {
                c += 1;
            }
            if c < chars.len() {
                return (r, c);
            }
            if r + 1 >= doc.len() {
                return (r, chars.len().saturating_sub(1));
            }
            r += 1;
            c = 0;
            chars = doc.chars(r);
            if chars.is_empty() {
                return (r, 0);
            }
        }
    }

    fn word_end(&self, doc: &Doc, (mut r, mut c): (usize, usize), big: bool) -> (usize, usize) {
        let mut chars = doc.chars(r);
        // one step forward
        c += 1;
        loop {
            while c < chars.len() && cls(chars[c], big) == 0 {
                c += 1;
            }
            if c < chars.len() {
                break;
            }
            if r + 1 >= doc.len() {
                return (r, chars.len().saturating_sub(1));
            }
            r += 1;
            c = 0;
            chars = doc.chars(r);
        }
        let k = cls(chars[c], big);
        while c + 1 < chars.len() && cls(chars[c + 1], big) == k {
            c += 1;
        }
        (r, c)
    }

    fn word_back(&self, doc: &Doc, (mut r, mut c): (usize, usize), big: bool) -> (usize, usize) {
        let mut chars = doc.chars(r);
        loop {
            // step back one position, across rows (an empty row stops)
            if c == 0 {
                if r == 0 {
                    return (0, 0);
                }
                r -= 1;
                chars = doc.chars(r);
                if chars.is_empty() {
                    return (r, 0);
                }
                c = chars.len();
            }
            c -= 1;
            if cls(chars[c], big) != 0 {
                break;
            }
        }
        let k = cls(chars[c], big);
        while c > 0 && cls(chars[c - 1], big) == k {
            c -= 1;
        }
        (r, c)
    }

    fn motion_sel(&mut self, doc: &Doc, to: To) -> Sel {
        let (a, b) = if (to.row, to.col) < (self.row, self.col) {
            ((to.row, to.col), (self.row, self.col))
        } else {
            ((self.row, self.col), (to.row, to.col))
        };
        if to.linewise {
            return Sel {
                kind: VKind::Line,
                r1: a.0,
                c1: 0,
                r2: b.0,
                c2: 0,
            };
        }
        let mut b = b;
        let backward = (to.row, to.col) < (self.row, self.col);
        if !to.inclusive || backward {
            // exclusive end: the char before `b`
            if b.1 == 0 && b.0 > a.0 {
                b = (b.0 - 1, doc.rlen(b.0 - 1).saturating_sub(1));
            } else {
                b.1 = b.1.saturating_sub(1);
            }
            if backward && to.inclusive {
                b = (self.row, self.col);
            }
        }
        Sel {
            kind: VKind::Char,
            r1: a.0,
            c1: a.1,
            r2: b.0,
            c2: b.1,
        }
    }

    /// The current visual selection.
    pub fn selection(&self) -> Option<Sel> {
        let (kind, ar, ac) = self.visual?;
        let (a, b) = if (ar, ac) <= (self.row, self.col) {
            ((ar, ac), (self.row, self.col))
        } else {
            ((self.row, self.col), (ar, ac))
        };
        Some(match kind {
            VKind::Char | VKind::Line => Sel {
                kind,
                r1: a.0,
                c1: a.1,
                r2: b.0,
                c2: b.1,
            },
            VKind::Block => {
                // The block spans the wanted column, as Vim's curswant.
                let cur = if self.want == usize::MAX {
                    usize::MAX / 2
                } else {
                    self.want.max(self.col)
                };
                Sel {
                    kind,
                    r1: a.0,
                    c1: ac.min(cur),
                    r2: b.0,
                    c2: ac.max(cur),
                }
            }
        })
    }

    /// Text object at the cursor.
    fn object(&self, doc: &Doc, inner: bool, o: char) -> Option<Sel> {
        let r = self.row;
        let chars = doc.chars(r);
        let c = self.col.min(chars.len().saturating_sub(1));
        let line = |r1: usize, r2: usize| Sel {
            kind: VKind::Line,
            r1,
            c1: 0,
            r2,
            c2: doc.rlen(r2).saturating_sub(1),
        };
        let chr = |c1: usize, c2: usize| Sel {
            kind: VKind::Char,
            r1: r,
            c1,
            r2: r,
            c2,
        };
        match o {
            'w' | 'W' => {
                if chars.is_empty() {
                    return None;
                }
                let big = o == 'W';
                let k = cls(chars[c], big);
                let mut s = c;
                while s > 0 && cls(chars[s - 1], big) == k {
                    s -= 1;
                }
                let mut e = c;
                while e + 1 < chars.len() && cls(chars[e + 1], big) == k {
                    e += 1;
                }
                if !inner {
                    if e + 1 < chars.len() && cls(chars[e + 1], big) == 0 {
                        while e + 1 < chars.len() && cls(chars[e + 1], big) == 0 {
                            e += 1;
                        }
                    } else {
                        while s > 0 && cls(chars[s - 1], big) == 0 {
                            s -= 1;
                        }
                    }
                }
                Some(chr(s, e))
            }
            '"' | '\'' | '`' => {
                let left = (0..=c).rev().find(|&i| chars[i] == o);
                let (l, rr) = match left {
                    Some(l)
                        if (l + 1..chars.len()).any(|i| chars[i] == o)
                            && (l < c || {
                                // the cursor is on a quote: is it an opening one?
                                chars[..l].iter().filter(|&&x| x == o).count() % 2 == 0
                            }) =>
                    {
                        let rr = (l + 1..chars.len()).find(|&i| chars[i] == o)?;
                        (l, rr)
                    }
                    _ => {
                        let l = (c..chars.len()).find(|&i| chars[i] == o)?;
                        let rr = (l + 1..chars.len()).find(|&i| chars[i] == o)?;
                        (l, rr)
                    }
                };
                if inner {
                    if rr == l + 1 {
                        return None;
                    }
                    Some(chr(l + 1, rr - 1))
                } else {
                    Some(chr(l, rr))
                }
            }
            '(' | ')' | 'b' | '[' | ']' | '{' | '}' | 'B' | '<' | '>' => {
                let (open, close) = match o {
                    '(' | ')' | 'b' => ('(', ')'),
                    '[' | ']' => ('[', ']'),
                    '{' | '}' | 'B' => ('{', '}'),
                    _ => ('<', '>'),
                };
                let mut depth = 0;
                let mut l = None;
                for i in (0..=c).rev() {
                    if chars[i] == close && i != c {
                        depth += 1;
                    } else if chars[i] == open {
                        if depth == 0 {
                            l = Some(i);
                            break;
                        }
                        depth -= 1;
                    }
                }
                let l = l?;
                let mut depth = 0;
                let mut rr = None;
                for (i, &x) in chars.iter().enumerate().skip(l + 1) {
                    if x == open {
                        depth += 1;
                    } else if x == close {
                        if depth == 0 {
                            rr = Some(i);
                            break;
                        }
                        depth -= 1;
                    }
                }
                let rr = rr?;
                if inner {
                    if rr == l + 1 {
                        return None;
                    }
                    Some(chr(l + 1, rr - 1))
                } else {
                    Some(chr(l, rr))
                }
            }
            'p' => {
                let blank = |i: usize| doc.row(i).text.trim().is_empty();
                let b0 = blank(r);
                let mut a = r;
                while a > 0 && blank(a - 1) == b0 {
                    a -= 1;
                }
                let mut b = r;
                while b + 1 < doc.len() && blank(b + 1) == b0 {
                    b += 1;
                }
                if !inner {
                    while b + 1 < doc.len() && blank(b + 1) != b0 {
                        b += 1;
                    }
                }
                Some(line(a, b))
            }
            'm' => {
                let (a, b) = if inner {
                    doc.body_range(r)?
                } else {
                    doc.msg_range(r)
                };
                Some(line(a, b))
            }
            'c' => {
                let at = if doc.row(r).code.is_some() {
                    r
                } else {
                    (r..doc.len())
                        .find(|&i| doc.row(i).code.is_some())
                        .or_else(|| (0..r).rev().find(|&i| doc.row(i).code.is_some()))?
                };
                let (a, b) = doc.code_range(at)?;
                if inner {
                    let (a, b) = (
                        a + usize::from(doc.row(a).kind == RowKind::Fence),
                        if doc.row(b).kind == RowKind::Fence && b > a {
                            b - 1
                        } else {
                            b
                        },
                    );
                    if a > b {
                        return None;
                    }
                    Some(line(a, b))
                } else {
                    Some(line(a, b))
                }
            }
            _ => None,
        }
    }

    fn yank_rows(
        &mut self,
        doc: &Doc,
        n: usize,
        reg: Option<char>,
        src: &dyn Fn(usize) -> Option<String>,
    ) -> TOut {
        let r2 = (self.row + n - 1).min(doc.len() - 1);
        let sel = Sel {
            kind: VKind::Line,
            r1: self.row,
            c1: 0,
            r2,
            c2: 0,
        };
        self.yank(doc, sel, reg, src)
    }

    fn yank(
        &mut self,
        doc: &Doc,
        sel: Sel,
        reg: Option<char>,
        src: &dyn Fn(usize) -> Option<String>,
    ) -> TOut {
        let text = extract(doc, sel, src);
        self.visual = None;
        // Vim leaves the cursor at the start of what was yanked.
        let col = if sel.kind == VKind::Line {
            if (sel.r1..=sel.r2).contains(&self.row) {
                self.col
            } else {
                first_nonblank(doc, sel.r1)
            }
        } else {
            sel.c1
        };
        self.row = sel.r1.max(self.row.min(sel.r1));
        if sel.kind != VKind::Line {
            self.row = sel.r1;
        }
        self.col = col;
        self.want = col;
        TOut::Yank(Yank {
            text,
            linewise: sel.kind == VKind::Line,
            reg,
        })
    }

    fn search_jump(&mut self, doc: &Doc, pat: &str, word: bool, fwd: bool, n: usize) -> TOut {
        let mut p = (self.row, self.col);
        for _ in 0..n {
            match find_next(doc, p, pat, word, fwd) {
                Some(q) => p = q,
                None => return TOut::Error(format!("Pattern not found: {pat}")),
            }
        }
        self.set(doc, p.0, p.1);
        TOut::Handled
    }

    fn prompt_key(&mut self, doc: &Doc, k: KeyEvent) -> TOut {
        let Some(mut p) = self.prompt.take() else {
            return TOut::Handled;
        };
        let restore = |s: &mut Self, p: &Prompt| {
            s.row = p.origin.0;
            s.col = p.origin.1;
            s.top = p.origin.2;
        };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => {
                restore(self, &p);
                return TOut::Handled;
            }
            KeyCode::Backspace if p.text.is_empty() => {
                restore(self, &p);
                return TOut::Handled;
            }
            KeyCode::Enter => {
                restore(self, &p);
                let pat = if p.text.is_empty() {
                    match &self.search {
                        Some(s) => s.pat.clone(),
                        None => return TOut::Handled,
                    }
                } else {
                    p.text.clone()
                };
                self.search = Some(Search {
                    pat: pat.clone(),
                    fwd: p.fwd,
                    word: false,
                });
                self.hl = true;
                let out = self.search_jump(doc, &pat, false, p.fwd, 1);
                self.remember(doc);
                return out;
            }
            KeyCode::Backspace => {
                p.text.pop();
            }
            KeyCode::Char('u') if ctrl => p.text.clear(),
            KeyCode::Char(c) if !ctrl => p.text.push(c),
            _ => {}
        }
        // Incremental search: show the first match from where we started.
        restore(self, &p);
        if let Some(q) = find_next(doc, (p.origin.0, p.origin.1), &p.text, false, p.fwd) {
            self.row = q.0;
            self.col = q.1;
        }
        self.prompt = Some(p);
        TOut::Handled
    }

    /// `]m`/`[m`, `]c`/`[c` for actions.
    pub fn jump(&mut self, doc: &Doc, code: bool, fwd: bool, n: usize) -> bool {
        if doc.is_empty() {
            return false;
        }
        self.clamp(doc);
        let r = if code {
            code_jump(doc, self.row, fwd, n)
        } else {
            msg_jump(doc, self.row, fwd, n)
        };
        match r {
            Some(r) => {
                let c = first_nonblank(doc, r);
                self.set(doc, r, c);
                self.remember(doc);
                true
            }
            None => false,
        }
    }

    /// Scroll the view by `n` rows (mouse wheel, scroll actions), dragging
    /// the cursor along as Vim does.
    pub fn scroll_view(&mut self, doc: &Doc, n: usize, up: bool) {
        if doc.is_empty() {
            return;
        }
        let maxt = self.max_top(doc);
        self.top = if up {
            self.top.saturating_sub(n)
        } else {
            (self.top + n).min(maxt)
        };
        self.cursor_into_view(doc);
        self.remember(doc);
    }

    /// Cursor to the first (`top`) or last row.
    pub fn goto_end(&mut self, doc: &Doc, top: bool) {
        if doc.is_empty() {
            return;
        }
        let r = if top { 0 } else { doc.len() - 1 };
        let c = first_nonblank(doc, r);
        self.set(doc, r, c);
        self.remember(doc);
    }

    pub fn start_search(&mut self, fwd: bool) {
        self.pending.clear();
        self.prompt = Some(Prompt {
            fwd,
            text: String::new(),
            origin: (self.row, self.col, self.top),
        });
    }

    /// Leave visual mode, the prompt and any half-typed command.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.visual = None;
        if let Some(p) = self.prompt.take() {
            self.row = p.origin.0;
            self.col = p.origin.1;
            self.top = p.origin.2;
        }
    }
}

/// Next/previous paragraph boundary (an empty row), as `{` / `}`.
fn para(doc: &Doc, r: usize, fwd: bool) -> usize {
    let blank = |i: usize| doc.row(i).text.trim().is_empty();
    let last = doc.len() - 1;
    let mut i = r;
    if fwd {
        while i < last && blank(i) {
            i += 1;
        }
        while i < last && !blank(i) {
            i += 1;
        }
    } else {
        while i > 0 && blank(i) {
            i -= 1;
        }
        while i > 0 && !blank(i) {
            i -= 1;
        }
    }
    i
}

/// The header row of the next/previous message.
fn msg_jump(doc: &Doc, r: usize, fwd: bool, n: usize) -> Option<usize> {
    let heads: Vec<usize> = (0..doc.len())
        .filter(|&i| doc.row(i).kind == RowKind::Header)
        .collect();
    let pos = if fwd {
        heads.iter().filter(|&&h| h > r).nth(n - 1)
    } else {
        heads.iter().rev().filter(|&&h| h < r).nth(n - 1)
    };
    pos.copied()
}

/// The first content row of the next/previous code block.
fn code_jump(doc: &Doc, r: usize, fwd: bool, n: usize) -> Option<usize> {
    let mut starts = vec![];
    let mut i = 0;
    while i < doc.len() {
        if doc.row(i).code.is_some() {
            let (a, b) = doc.code_range(i)?;
            let first = if doc.row(a).kind == RowKind::Fence && a < b {
                a + 1
            } else {
                a
            };
            starts.push((a, b, first));
            i = b + 1;
        } else {
            i += 1;
        }
    }
    let cur = starts.iter().position(|&(a, b, _)| (a..=b).contains(&r));
    let pick = if fwd {
        let from = cur.map_or_else(
            || starts.iter().position(|s| s.0 > r).unwrap_or(starts.len()),
            |c| c + 1,
        );
        starts.get(from + n - 1)
    } else {
        let before = match cur {
            Some(c) if r > starts[c].2 => c + 1,
            Some(c) => c,
            None => starts.iter().filter(|s| s.1 < r).count(),
        };
        before.checked_sub(n).and_then(|i| starts.get(i))
    };
    pick.map(|s| s.2)
}

/// The text a selection yanks: chrome-free, wrapped rows rejoined, and the
/// original source of a message when exactly one message is selected.
pub fn extract(doc: &Doc, sel: Sel, src: &dyn Fn(usize) -> Option<String>) -> String {
    if sel.kind == VKind::Line && doc.row(sel.r1).msg == doc.row(sel.r2).msg {
        let r = (sel.r1, sel.r2);
        let whole = doc.msg_range(sel.r1);
        let body = doc.body_range(sel.r1);
        let in_code = doc.row(sel.r1).code.is_some() || doc.row(sel.r2).code.is_some();
        if (r == whole || Some(r) == body) && !in_code {
            if let Some(s) = src(doc.row(sel.r1).msg) {
                return s;
            }
        }
    }
    if sel.kind == VKind::Block {
        return (sel.r1..=sel.r2)
            .filter(|&r| !matches!(doc.row(r).kind, RowKind::Header | RowKind::Meta))
            .map(|r| {
                doc.chars(r)
                    .iter()
                    .skip(sel.c1)
                    .take(sel.c2 + 1 - sel.c1)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut out = String::new();
    let mut started = false;
    for r in sel.r1..=sel.r2 {
        let row = doc.row(r);
        if matches!(row.kind, RowKind::Header | RowKind::Meta) {
            continue;
        }
        let piece: String = if sel.kind == VKind::Char && (r == sel.r1 || r == sel.r2) {
            let chars = doc.chars(r);
            let a = if r == sel.r1 { sel.c1 } else { 0 };
            let b = if r == sel.r2 {
                (sel.c2 + 1).min(chars.len())
            } else {
                chars.len()
            };
            chars
                .get(a.min(b)..b)
                .map_or(String::new(), |s| s.iter().collect())
        } else {
            row.src.clone().unwrap_or_else(|| row.text.clone())
        };
        if started {
            if row.cont {
                if row.space {
                    out.push(' ');
                }
            } else {
                out.push('\n');
            }
        }
        out.push_str(&piece);
        started = true;
    }
    out
}

/// The source of the message at `row` (or, with `last`, of the last message
/// that has one at or before `row`).
pub fn message_text(
    doc: &Doc,
    row: usize,
    src: &dyn Fn(usize) -> Option<String>,
) -> Option<String> {
    if doc.is_empty() {
        return None;
    }
    let row = row.min(doc.len() - 1);
    (0..=row).rev().find_map(|r| {
        let m = doc.row(r).msg;
        if doc.row(r).kind != RowKind::Header {
            return None;
        }
        src(m).filter(|s| !s.trim().is_empty())
    })
}

/// The contents (no fences) of the code block at `row`, else the nearest one
/// after it, else the last one before it.
pub fn code_text(doc: &Doc, row: usize, src: &dyn Fn(usize) -> Option<String>) -> Option<String> {
    if doc.is_empty() {
        return None;
    }
    let row = row.min(doc.len() - 1);
    let at = if doc.row(row).code.is_some() {
        row
    } else {
        (row..doc.len())
            .find(|&i| doc.row(i).code.is_some())
            .or_else(|| (0..row).rev().find(|&i| doc.row(i).code.is_some()))?
    };
    let (mut a, mut b) = doc.code_range(at)?;
    if doc.row(a).kind == RowKind::Fence {
        a += 1;
    }
    if b >= a && doc.row(b).kind == RowKind::Fence {
        b = b.checked_sub(1)?;
    }
    if a > b {
        return Some(String::new());
    }
    Some(extract(
        doc,
        Sel {
            kind: VKind::Line,
            r1: a,
            c1: 0,
            r2: b,
            c2: 0,
        },
        src,
    ))
}

/// The OSC 52 sequence that puts `text` on the system clipboard of the
/// terminal (and of the machine it runs on, over SSH too).
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows from a compact spec: one row per line, prefixed with the kind
    /// (`H` header, `T` text, `F` fence, `C` code, `B` blank, `~` a soft-wrap
    /// continuation of the previous text row) and the message number.
    pub fn rows(spec: &str) -> Vec<Row> {
        let mut code = 0;
        let mut in_code = false;
        spec.lines()
            .map(|l| {
                let (head, text) = l.split_at(2);
                let kind = head.as_bytes()[0] as char;
                let msg = (head.as_bytes()[1] - b'0') as usize;
                let mut r = Row {
                    text: text.to_string(),
                    msg,
                    chrome: 2,
                    ..Default::default()
                };
                match kind {
                    'H' => r.kind = RowKind::Header,
                    'B' => r.kind = RowKind::Blank,
                    'F' => {
                        if !in_code {
                            code += 1;
                        }
                        r.kind = RowKind::Fence;
                        r.code = Some(code);
                        r.src = Some(if in_code {
                            "```".into()
                        } else {
                            format!("```{}", text.trim_start_matches("┌─ "))
                        });
                        in_code = !in_code;
                    }
                    'C' => {
                        r.kind = RowKind::Code;
                        r.code = Some(code);
                    }
                    '~' => {
                        r.cont = true;
                        r.space = true;
                    }
                    _ => {}
                }
                r
            })
            .collect()
    }

    const DOC: &str = "H0You
T0hello world, how are
~0you today?
B0
H1Assistant mock
T1Sure: use (a, b) and \"quoted text\".
F1┌─ rust
C1fn main() {
C1    println!(\"hi\");
C1}
F1└─
T1The end.
B1";

    fn src(m: usize) -> Option<String> {
        Some(match m {
            0 => "hello world, how are you today?".into(),
            _ => "Sure: use (a, b) and \"quoted text\".\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nThe end.".into(),
        })
    }

    fn keys(st: &mut TState, doc: &Doc, s: &str) -> Vec<TOut> {
        let mut out = vec![];
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            let k = if c == '^' {
                let n = chars.next().unwrap();
                KeyEvent::new(KeyCode::Char(n), KeyModifiers::CONTROL)
            } else if c == '\u{1b}' {
                KeyEvent::from(KeyCode::Esc)
            } else if c == '\n' {
                KeyEvent::from(KeyCode::Enter)
            } else {
                KeyEvent::from(KeyCode::Char(c))
            };
            let o = st.handle(doc, k, &src);
            if o != TOut::Handled {
                out.push(o);
            }
        }
        out
    }

    fn yanked(o: &[TOut]) -> String {
        match o.last() {
            Some(TOut::Yank(y)) => y.text.clone(),
            other => panic!("no yank: {other:?}"),
        }
    }

    fn st() -> TState {
        TState {
            h: 6,
            ..Default::default()
        }
    }

    #[test]
    fn marks_jump_back_and_survive_other_motions() {
        let rows = rows(DOC);
        let doc = Doc::new(&rows);
        let mut s = st();
        s.row = 1;
        s.col = 6;
        keys(&mut s, &doc, "ma");
        keys(&mut s, &doc, "gg");
        assert_eq!((s.row, s.col), (0, 0));
        keys(&mut s, &doc, "`a");
        assert_eq!((s.row, s.col), (1, 6));
        keys(&mut s, &doc, "G");
        keys(&mut s, &doc, "``");
        assert_eq!(
            (s.row, s.col),
            (1, 6),
            "`` returns to where the jump started"
        );
        keys(&mut s, &doc, "gg");
        keys(&mut s, &doc, "'a");
        assert_eq!(s.row, 1);
        keys(&mut s, &doc, "'z");
        assert_eq!(s.row, 1, "an unknown mark does nothing");
    }

    #[test]
    fn motions_over_wrapped_rows() {
        let rows = rows(DOC);
        let doc = Doc::new(&rows);
        let mut s = st();
        s.row = 1;
        keys(&mut s, &doc, "w");
        assert_eq!((s.row, s.col), (1, 6)); // "world"
        keys(&mut s, &doc, "3w");
        assert_eq!((s.row, s.col), (1, 17)); // world , how are
        keys(&mut s, &doc, "$");
        assert_eq!((s.row, s.col), (1, 19));
        keys(&mut s, &doc, "w");
        assert_eq!((s.row, s.col), (2, 0), "w crosses the soft wrap");
        keys(&mut s, &doc, "e");
        assert_eq!((s.row, s.col), (2, 2));
        keys(&mut s, &doc, "b");
        assert_eq!((s.row, s.col), (2, 0));
        keys(&mut s, &doc, "b");
        assert_eq!((s.row, s.col), (1, 17));
        keys(&mut s, &doc, "G");
        assert_eq!(s.row, 12);
        keys(&mut s, &doc, "gg");
        assert_eq!((s.row, s.col), (0, 0));
        keys(&mut s, &doc, "5G");
        assert_eq!(s.row, 4);
        keys(&mut s, &doc, "jf(");
        assert_eq!((s.row, s.col), (5, 10));
        keys(&mut s, &doc, "f\";");
        assert_eq!(s.col, 33);
        keys(&mut s, &doc, ",");
        assert_eq!(s.col, 21);
        keys(&mut s, &doc, "0tb");
        assert_eq!(s.col, 13);
        keys(&mut s, &doc, "}");
        assert_eq!(s.row, 12);
        keys(&mut s, &doc, "{");
        assert_eq!(s.row, 3);
        // H/M/L with top = 2, h = 6 -> rows 2..=7
        s.top = 2;
        keys(&mut s, &doc, "H");
        assert_eq!(s.row, 2);
        keys(&mut s, &doc, "L");
        assert_eq!(s.row, 7);
        keys(&mut s, &doc, "M");
        assert_eq!(s.row, 4);
        // Ctrl-e scrolls and drags the cursor into view
        s.top = 0;
        s.row = 0;
        keys(&mut s, &doc, "^e^e");
        assert_eq!((s.top, s.row), (2, 2));
        keys(&mut s, &doc, "^d");
        assert_eq!((s.top, s.row), (5, 5));
        keys(&mut s, &doc, "^u^y");
        assert_eq!(s.top, 1);
        assert!(s.row >= 1 && s.row < 7);
    }

    #[test]
    fn message_and_code_block_jumps() {
        let rows = rows(DOC);
        let doc = Doc::new(&rows);
        let mut s = st();
        keys(&mut s, &doc, "]m");
        assert_eq!(s.row, 4);
        keys(&mut s, &doc, "]c");
        assert_eq!(s.row, 7, "first code line");
        keys(&mut s, &doc, "[c");
        assert_eq!(s.row, 7, "no earlier block: stays");
        keys(&mut s, &doc, "G[c");
        assert_eq!(s.row, 7);
        keys(&mut s, &doc, "[m");
        assert_eq!(s.row, 4);
        keys(&mut s, &doc, "[m");
        assert_eq!(s.row, 0);
        assert!(s.jump(&doc, false, true, 1));
        assert_eq!(s.row, 4);
        assert!(!s.jump(&doc, true, false, 1));
    }

    #[test]
    fn yanks_strip_chrome_and_use_sources() {
        let rows = rows(DOC);
        let doc = Doc::new(&rows);
        let mut s = st();
        s.row = 1;
        // a whole message: its original source
        assert_eq!(yanked(&keys(&mut s, &doc, "yim")), src(0).unwrap());
        assert_eq!(yanked(&keys(&mut s, &doc, "yam")), src(0).unwrap());
        // linewise rows across the soft wrap rejoin the logical line
        s.row = 1;
        assert_eq!(
            yanked(&keys(&mut s, &doc, "yj")),
            "hello world, how are you today?"
        );
        // code block contents, without fences; with fences: original markdown
        s.row = 8;
        assert_eq!(
            yanked(&keys(&mut s, &doc, "yic")),
            "fn main() {\n    println!(\"hi\");\n}"
        );
        s.row = 8;
        assert_eq!(
            yanked(&keys(&mut s, &doc, "yac")),
            "```rust\nfn main() {\n    println!(\"hi\");\n}\n```"
        );
        // ic from outside a block finds the next one
        s.row = 4;
        assert!(yanked(&keys(&mut s, &doc, "yic")).starts_with("fn main"));
        // visual charwise across messages: headers are skipped
        s.row = 2;
        s.col = 4;
        let y = yanked(&keys(&mut s, &doc, "vjjj0ey"));
        assert_eq!(y, "today?\n\nSure");
        // text objects inside a row
        s.row = 5;
        s.col = 12;
        assert_eq!(yanked(&keys(&mut s, &doc, "yi(")), "a, b");
        s.col = 25;
        assert_eq!(yanked(&keys(&mut s, &doc, "yi\"")), "quoted text");
        assert_eq!(yanked(&keys(&mut s, &doc, "ya\"")), "\"quoted text\"");
        s.col = 0;
        assert_eq!(yanked(&keys(&mut s, &doc, "yiw")), "Sure");
        assert_eq!(yanked(&keys(&mut s, &doc, "yaw")), "Sure");
        s.col = 6;
        assert_eq!(yanked(&keys(&mut s, &doc, "yaw")), "use ");
        s.col = 0;
        assert_eq!(yanked(&keys(&mut s, &doc, "ye")), "Sure");
        assert_eq!(yanked(&keys(&mut s, &doc, "yw")), "Sure");
        assert_eq!(
            yanked(&keys(&mut s, &doc, "y$")),
            "Sure: use (a, b) and \"quoted text\"."
        );
        // block selection
        s.row = 7;
        s.col = 0;
        assert_eq!(yanked(&keys(&mut s, &doc, "^vljjy")), "fn\n\n}");
        // registers
        s.row = 11;
        let o = keys(&mut s, &doc, "\"ayy");
        assert!(
            matches!(&o[0], TOut::Yank(Yank { reg: Some('a'), linewise: true, text, .. }) if text == "The end.")
        );
        // V over a whole message = its source; ip = the paragraph rows
        s.row = 4;
        assert_eq!(yanked(&keys(&mut s, &doc, "Vjjjjjjjy")), src(1).unwrap());
        s.row = 1;
        assert_eq!(
            yanked(&keys(&mut s, &doc, "vipy")),
            "hello world, how are you today?"
        );
        assert!(s.visual.is_none());
    }

    #[test]
    fn search_smart_case_and_star() {
        let rows = rows(DOC);
        let doc = Doc::new(&rows);
        let mut s = st();
        assert_eq!(find_all("Foo foo FOO", "foo", false).len(), 3);
        assert_eq!(find_all("Foo foo FOO", "Foo", false), vec![(0, 3)]);
        assert_eq!(find_all("main mainly", "main", true), vec![(0, 4)]);
        // incremental: the cursor follows the typed pattern, Esc restores
        keys(&mut s, &doc, "/mai");
        assert_eq!(s.prompt.as_ref().unwrap().text, "mai");
        assert_eq!((s.row, s.col), (7, 3));
        assert_eq!(s.hl_pattern(), Some(("mai", false)));
        keys(&mut s, &doc, "\u{1b}");
        assert_eq!((s.row, s.col), (0, 0));
        assert!(s.prompt.is_none());
        let o = keys(&mut s, &doc, "/THE\n");
        assert!(matches!(&o[..], [TOut::Error(e)] if e.contains("not found")));
        keys(&mut s, &doc, "/the\n");
        assert_eq!((s.row, s.col), (11, 0), "smart-case: 'the' matches 'The'");
        assert!(s.hl);
        keys(&mut s, &doc, "n");
        assert_eq!((s.row, s.col), (11, 0), "wraps around to the only match");
        keys(&mut s, &doc, "/o\n");
        let first = (s.row, s.col);
        keys(&mut s, &doc, "nN");
        assert_eq!((s.row, s.col), first);
        keys(&mut s, &doc, "?hello\n");
        assert_eq!((s.row, s.col), (1, 0));
        // * searches the whole word under the cursor
        s.row = 7;
        s.col = 3;
        keys(&mut s, &doc, "*");
        assert_eq!(s.search.as_ref().unwrap().pat, "main");
        assert!(s.search.as_ref().unwrap().word);
        keys(&mut s, &doc, "\u{1b}");
        assert!(!s.hl);
        assert_eq!(keys(&mut s, &doc, "\u{1b}"), vec![TOut::Unhandled]);
    }

    #[test]
    fn cursor_stays_put_while_the_transcript_grows() {
        let mut rs = rows(DOC);
        let mut s = st();
        s.row = 5;
        s.col = 4;
        {
            let doc = Doc::new(&rs);
            s.remember(&doc);
        }
        // streaming appends rows below: nothing moves
        let more = rows("H2Assistant mock\nT2streaming text\nT2more");
        let doc = Doc { a: &rs, b: &more };
        s.clamp(&doc);
        assert_eq!((s.row, s.col), (5, 4));
        // re-wrapped at another width: same message, same offset
        rs.insert(1, rs[1].clone());
        let doc = Doc::new(&rs);
        s.reanchor(&doc);
        assert_eq!(s.row, 6);
        assert_eq!(doc.row(s.row).msg, 1);
    }

    #[test]
    fn osc52_encoding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64("héllo\n".as_bytes()), "aMOpbGxvCg==");
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07");
    }
}
