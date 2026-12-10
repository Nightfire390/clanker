//! A Vim editing engine for the input box: normal, insert, visual (charwise
//! and linewise) modes; counts; motions; the d/c/y operators with motions and
//! text objects; registers; undo/redo; `.` repeat. Pure: it edits an
//! [`Input`] and reports what the frontend should do next. Key mappings are
//! resolved before keys reach it (see `keymap.rs`).

use crate::input::Input;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
    /// Blockwise visual (`Ctrl-v`).
    VisualBlock,
    /// The `:` command line (edited by the frontend).
    Command,
    /// The `/` or `?` search prompt (edited here).
    Search,
}

impl Mode {
    /// The keymap mode letter (`h.api.keymap.set`).
    pub fn map_mode(self) -> char {
        match self {
            Mode::Normal => 'n',
            Mode::Insert => 'i',
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => 'v',
            Mode::Command | Mode::Search => 'c',
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
            Mode::VisualBlock => "V-BLOCK",
            Mode::Command => "COMMAND",
            Mode::Search => "SEARCH",
        }
    }
}

/// What the frontend should do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Handled,
    /// Not an editor key (the frontend may use it, e.g. PageUp).
    Unhandled,
    /// `:` was typed: open the command line.
    Cmdline,
    /// `k`/`j` (or Up/Down in insert mode) at the first/last line: the frontend
    /// may move through input history.
    Edge {
        up: bool,
    },
    /// Esc in normal mode with nothing pending.
    EscIdle,
    /// `q{reg}`: the frontend starts collecting the typed keys.
    MacroRecord(char),
    /// `q`: recording stops; the frontend hands the keys to `store_macro`.
    MacroStop(char),
    /// `{count}@{reg}`: the frontend replays the register through its key pipeline.
    MacroPlay(char, usize),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Register {
    pub text: String,
    pub linewise: bool,
    /// A blockwise yank: `text` has one line per block row.
    pub block: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Tok {
    Ch(char),
    Ctrl(char),
    Esc,
    Enter,
    Bs,
    Del,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Other,
}

fn tok(k: &KeyEvent) -> Tok {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    match k.code {
        KeyCode::Char(c) if ctrl && !alt => Tok::Ctrl(c.to_ascii_lowercase()),
        KeyCode::Char(c) if !alt => {
            if k.modifiers.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase() {
                Tok::Ch(c.to_ascii_uppercase())
            } else {
                Tok::Ch(c)
            }
        }
        KeyCode::Esc => Tok::Esc,
        KeyCode::Enter => Tok::Enter,
        KeyCode::Backspace => Tok::Bs,
        KeyCode::Delete => Tok::Del,
        KeyCode::Left => Tok::Left,
        KeyCode::Right => Tok::Right,
        KeyCode::Up => Tok::Up,
        KeyCode::Down => Tok::Down,
        KeyCode::Home => Tok::Home,
        KeyCode::End => Tok::End,
        _ => Tok::Other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordF(bool),
    WordB(bool),
    WordE(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    Goto(bool),
    Find(char, char),
    RepeatFind(bool),
    NextLine,
    PrevLine,
    /// `` `x `` (true) or `'x` (false).
    Mark(bool, char),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    M(Motion),
    Obj(bool, char),
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Motion(Motion),
    Op(char, Target),
    Obj(bool, char),
    Simple(char),
    Arg(char, char),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cmd {
    reg: Option<char>,
    count: Option<usize>,
    kind: Kind,
}

enum Parse {
    Incomplete,
    Invalid,
    Done(Cmd),
}

enum MParse {
    Incomplete,
    No,
    Yes(Motion, usize),
}

fn motion_at(t: &[Tok], i: usize) -> MParse {
    use Motion::*;
    let next = |j: usize| t.get(j).copied();
    let m = match t[i] {
        Tok::Ch('h') | Tok::Left | Tok::Bs => Left,
        Tok::Ch('l') | Tok::Right | Tok::Ch(' ') => Right,
        Tok::Ch('j') | Tok::Down => Down,
        Tok::Ch('k') | Tok::Up => Up,
        Tok::Ch('w') => WordF(false),
        Tok::Ch('W') => WordF(true),
        Tok::Ch('b') => WordB(false),
        Tok::Ch('B') => WordB(true),
        Tok::Ch('e') => WordE(false),
        Tok::Ch('E') => WordE(true),
        Tok::Ch('0') | Tok::Home => LineStart,
        Tok::Ch('^') => FirstNonBlank,
        Tok::Ch('$') | Tok::End => LineEnd,
        Tok::Ch('G') => Goto(false),
        Tok::Ch('+') | Tok::Enter => NextLine,
        Tok::Ch('-') => PrevLine,
        Tok::Ch(';') => RepeatFind(false),
        Tok::Ch(',') => RepeatFind(true),
        Tok::Ch('g') => match next(i + 1) {
            None => return MParse::Incomplete,
            Some(Tok::Ch('g')) => return MParse::Yes(Goto(true), i + 2),
            Some(_) => return MParse::No,
        },
        Tok::Ch(k @ ('`' | '\'')) => match next(i + 1) {
            None => return MParse::Incomplete,
            Some(Tok::Ch(c)) => return MParse::Yes(Mark(k == '`', c), i + 2),
            Some(_) => return MParse::No,
        },
        Tok::Ch(k @ ('f' | 't' | 'F' | 'T')) => match next(i + 1) {
            None => return MParse::Incomplete,
            Some(Tok::Ch(c)) => return MParse::Yes(Find(k, c), i + 2),
            Some(_) => return MParse::No,
        },
        _ => return MParse::No,
    };
    MParse::Yes(m, i + 1)
}

fn count_at(t: &[Tok], i: &mut usize) -> Option<usize> {
    let mut n: Option<usize> = None;
    while let Some(Tok::Ch(c)) = t.get(*i) {
        match c.to_digit(10) {
            Some(d) if d > 0 || n.is_some() => {
                n = Some((n.unwrap_or(0) * 10 + d as usize).min(9999));
                *i += 1;
            }
            _ => break,
        }
    }
    n
}

const OBJ_CHARS: &str = "wW\"'`()b[]{}B<>";

fn parse(t: &[Tok], visual: bool, recording: bool) -> Parse {
    let mut i = 0;
    let mut reg = None;
    if t.first() == Some(&Tok::Ch('"')) {
        match t.get(1) {
            None => return Parse::Incomplete,
            Some(Tok::Ch(c)) if c.is_ascii_alphanumeric() || *c == '"' => reg = Some(*c),
            _ => return Parse::Invalid,
        }
        i = 2;
    }
    let c1 = count_at(t, &mut i);
    let Some(&first) = t.get(i) else {
        return Parse::Incomplete;
    };
    let done = |kind| {
        Parse::Done(Cmd {
            reg,
            count: c1,
            kind,
        })
    };
    match motion_at(t, i) {
        MParse::Incomplete => return Parse::Incomplete,
        MParse::Yes(m, j) if j == t.len() => return done(Kind::Motion(m)),
        MParse::Yes(..) => return Parse::Invalid,
        MParse::No => {}
    }
    let arg = |k: char| match t.get(i + 1) {
        None => Parse::Incomplete,
        Some(Tok::Ch(c)) => Parse::Done(Cmd {
            reg,
            count: c1,
            kind: Kind::Arg(k, *c),
        }),
        _ => Parse::Invalid,
    };
    if visual {
        return match first {
            Tok::Ch(k @ ('i' | 'a')) => match t.get(i + 1) {
                None => Parse::Incomplete,
                Some(Tok::Ch(o)) if OBJ_CHARS.contains(*o) => done(Kind::Obj(k == 'i', *o)),
                _ => Parse::Invalid,
            },
            Tok::Ch('r') => arg('r'),
            Tok::Esc => done(Kind::Simple('\x1b')),
            Tok::Ctrl('c') | Tok::Ctrl('[') => done(Kind::Simple('\x1b')),
            Tok::Ctrl('v') => done(Kind::Simple('\x16')),
            Tok::Ch(c) if "vVodxXDyYcsSCRuU~JpP:IAO".contains(c) => done(Kind::Simple(c)),
            Tok::Del => done(Kind::Simple('x')),
            _ => Parse::Invalid,
        };
    }
    match first {
        Tok::Ch(op @ ('d' | 'c' | 'y')) => {
            let mut j = i + 1;
            let c2 = count_at(t, &mut j);
            let Some(&n) = t.get(j) else {
                return Parse::Incomplete;
            };
            let count = match (c1, c2) {
                (None, None) => None,
                (a, b) => Some((a.unwrap_or(1) * b.unwrap_or(1)).min(9999)),
            };
            let op_cmd = |target| {
                Parse::Done(Cmd {
                    reg,
                    count,
                    kind: Kind::Op(op, target),
                })
            };
            if n == Tok::Ch(op) {
                return op_cmd(Target::Line);
            }
            if let Tok::Ch(k @ ('i' | 'a')) = n {
                return match t.get(j + 1) {
                    None => Parse::Incomplete,
                    Some(Tok::Ch(o)) if OBJ_CHARS.contains(*o) => op_cmd(Target::Obj(k == 'i', *o)),
                    _ => Parse::Invalid,
                };
            }
            match motion_at(t, j) {
                MParse::Incomplete => Parse::Incomplete,
                MParse::Yes(m, e) if e == t.len() => op_cmd(Target::M(m)),
                _ => Parse::Invalid,
            }
        }
        Tok::Ch('r') => arg('r'),
        Tok::Ch('m') => arg('m'),
        Tok::Ch('@') => arg('@'),
        Tok::Ch('q') if recording => done(Kind::Simple('q')),
        Tok::Ch('q') => arg('q'),
        Tok::Ctrl('v') => done(Kind::Simple('\x16')),
        Tok::Ctrl('r') => done(Kind::Simple('R')),
        Tok::Del => done(Kind::Simple('x')),
        Tok::Esc => done(Kind::Simple('\x1b')),
        Tok::Ch(c) if "xXDCsSYpPu.iaIAoO~JvV:/?nN".contains(c) => done(Kind::Simple(c)),
        _ => Parse::Invalid,
    }
}

fn blank(c: char) -> bool {
    c.is_whitespace()
}

fn class(c: char, big: bool) -> u8 {
    if blank(c) {
        0
    } else if big || c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// The text as chars with a char-index cursor.
struct Buf {
    c: Vec<char>,
    cur: usize,
}

impl Buf {
    fn from(i: &Input) -> Self {
        if i.text.is_ascii() {
            // Fast path for big ASCII drafts.
            return Buf {
                c: i.text.bytes().map(char::from).collect(),
                cur: i.cursor,
            };
        }
        Buf {
            c: i.text.chars().collect(),
            cur: i.text[..i.cursor].chars().count(),
        }
    }
    /// Store only the cursor (the text is unchanged).
    fn store_cursor(&self, i: &mut Input) {
        let cur = self.cur.min(self.c.len());
        i.cursor = if i.text.is_ascii() {
            cur
        } else {
            self.c[..cur].iter().map(|c| c.len_utf8()).sum()
        };
    }
    fn store(&self, i: &mut Input) {
        i.text = self.c.iter().collect();
        i.cursor = self.c[..self.cur.min(self.c.len())]
            .iter()
            .map(|c| c.len_utf8())
            .sum();
    }
    fn len(&self) -> usize {
        self.c.len()
    }
    fn ls(&self, i: usize) -> usize {
        self.c[..i.min(self.len())]
            .iter()
            .rposition(|&c| c == '\n')
            .map_or(0, |p| p + 1)
    }
    fn le(&self, i: usize) -> usize {
        let i = i.min(self.len());
        self.c[i..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(self.len(), |p| i + p)
    }
    fn line_of(&self, i: usize) -> usize {
        self.c[..i.min(self.len())]
            .iter()
            .filter(|&&c| c == '\n')
            .count()
    }
    fn nlines(&self) -> usize {
        self.c.iter().filter(|&&c| c == '\n').count() + 1
    }
    fn line_start(&self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        let mut seen = 0;
        for (i, &c) in self.c.iter().enumerate() {
            if c == '\n' {
                seen += 1;
                if seen == n {
                    return i + 1;
                }
            }
        }
        self.len()
    }
    fn fnb(&self, ls: usize) -> usize {
        let le = self.le(ls);
        (ls..le).find(|&i| !blank(self.c[i])).unwrap_or(le)
    }
    fn empty_line_at(&self, i: usize) -> bool {
        (i == self.len() || self.c[i] == '\n') && (i == 0 || self.c[i - 1] == '\n')
    }
    fn next_word(&self, pos: usize, big: bool) -> usize {
        let n = self.len();
        if pos >= n {
            return n;
        }
        let mut i = pos;
        let cl = class(self.c[i], big);
        if cl != 0 {
            while i < n && class(self.c[i], big) == cl {
                i += 1;
            }
        }
        while i < n && blank(self.c[i]) {
            if i != pos && self.empty_line_at(i) {
                return i;
            }
            i += 1;
        }
        i
    }
    fn prev_word(&self, pos: usize, big: bool) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut i = pos - 1;
        while i > 0 && blank(self.c[i]) {
            if self.empty_line_at(i) {
                return i;
            }
            i -= 1;
        }
        let cl = class(self.c[i], big);
        while i > 0 && class(self.c[i - 1], big) == cl && cl != 0 {
            i -= 1;
        }
        i
    }
    fn word_end(&self, pos: usize, big: bool) -> usize {
        let n = self.len();
        let mut i = pos + 1;
        while i < n && blank(self.c[i]) {
            i += 1;
        }
        if i >= n {
            return n.saturating_sub(1);
        }
        let cl = class(self.c[i], big);
        while i + 1 < n && class(self.c[i + 1], big) == cl {
            i += 1;
        }
        i
    }
    fn col_in(&self, line: usize, col: usize, normal: bool) -> usize {
        let ls = self.line_start(line);
        let le = self.le(ls);
        let max = if normal && le > ls { le - 1 } else { le };
        (ls + col).min(max)
    }
    /// Char range of whole lines `l1..=l2` (without the final newline).
    fn lines_range(&self, l1: usize, l2: usize) -> (usize, usize) {
        let s = self.line_start(l1);
        (s, self.le(self.line_start(l2)))
    }
    fn text(&self, s: usize, e: usize) -> String {
        self.c[s..e].iter().collect()
    }
    fn remove(&mut self, s: usize, e: usize) {
        self.c.drain(s..e);
    }
    fn insert(&mut self, at: usize, s: &str) {
        let at = at.min(self.len());
        self.c.splice(at..at, s.chars());
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MKind {
    Exclusive,
    Inclusive,
    Linewise,
}

pub struct Vim {
    pub mode: Mode,
    pending: Vec<KeyEvent>,
    anchor: usize,
    regs: HashMap<char, Register>,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    last_find: Option<(char, char)>,
    last_change: Vec<KeyEvent>,
    recording: Option<Vec<KeyEvent>>,
    insert_start: usize,
    insert_count: usize,
    insert_open: Option<bool>,
    replaying: bool,
    marks: HashMap<char, usize>,
    /// Remembered column for vertical motions across short lines.
    want: Option<usize>,
    macro_rec: Option<char>,
    last_macro: Option<char>,
    /// A motion or search failed since the last `take_failed` (aborts macros).
    failed: bool,
    block_eol: bool,
    block_ins: Option<BlockIns>,
    search: String,
    search_fwd: bool,
    prompt: String,
    prompt_fwd: bool,
    message: Option<String>,
}

/// A pending `I`/`A`/`c` on a visual block: applied to the other rows on Esc.
#[derive(Debug, Clone, Copy)]
struct BlockIns {
    l1: usize,
    l2: usize,
    col: usize,
    append: bool,
    eol: bool,
    /// Where the cursor returns to (block top-left column).
    home: usize,
}

impl Default for Vim {
    fn default() -> Self {
        Self::new(Mode::Insert)
    }
}

impl Vim {
    pub fn new(mode: Mode) -> Self {
        Vim {
            mode,
            pending: vec![],
            anchor: 0,
            regs: HashMap::new(),
            undo: vec![],
            redo: vec![],
            last_find: None,
            last_change: vec![],
            recording: None,
            insert_start: 0,
            insert_count: 1,
            insert_open: None,
            replaying: false,
            marks: HashMap::new(),
            want: None,
            macro_rec: None,
            last_macro: None,
            failed: false,
            block_eol: false,
            block_ins: None,
            search: String::new(),
            search_fwd: true,
            prompt: String::new(),
            prompt_fwd: true,
            message: None,
        }
    }

    /// Save recorded keys in a register (uppercase appends), as Vim does.
    pub fn store_macro(&mut self, reg: char, keys: &[KeyEvent]) {
        let text = encode_keys(keys);
        let name = reg.to_ascii_lowercase();
        let e = self.regs.entry(name).or_default();
        if reg.is_ascii_uppercase() {
            e.text.push_str(&text);
        } else {
            *e = Register {
                text,
                ..Default::default()
            };
        }
        e.linewise = false;
        e.block = false;
    }

    /// The keys of a register, for `@{reg}`.
    pub fn macro_keys(&self, reg: char) -> Option<Vec<KeyEvent>> {
        let r = self.regs.get(&reg.to_ascii_lowercase())?;
        (!r.text.is_empty()).then(|| decode_keys(&r.text))
    }

    /// Did a motion or search fail since last asked? (A failing key aborts a macro.)
    pub fn take_failed(&mut self) -> bool {
        std::mem::take(&mut self.failed)
    }

    /// A one-off message for the frontend (`pattern not found`).
    pub fn take_message(&mut self) -> Option<String> {
        self.message.take()
    }

    /// The search prompt being typed: (forward, text).
    pub fn search_prompt(&self) -> Option<(bool, &str)> {
        (self.mode == Mode::Search).then_some((self.prompt_fwd, self.prompt.as_str()))
    }

    pub fn clear_marks(&mut self) {
        self.marks.clear();
    }

    /// Visual selection as byte ranges (several for a block).
    pub fn selection_ranges(&self, input: &Input) -> Vec<(usize, usize)> {
        if self.mode != Mode::VisualBlock {
            return self.selection(input).into_iter().collect();
        }
        let b = Buf::from(input);
        let (l1, l2, c1, c2) = self.block_geom(&b);
        let byte = |i: usize| -> usize { b.c[..i.min(b.len())].iter().map(|c| c.len_utf8()).sum() };
        (l1..=l2)
            .map(|l| block_span(&b, l, c1, c2, self.block_eol))
            .filter(|(s, e)| e > s)
            .map(|(s, e)| (byte(s), byte(e)))
            .collect()
    }

    fn block_geom(&self, b: &Buf) -> (usize, usize, usize, usize) {
        let a = self.anchor.min(b.len());
        let (la, lc) = (b.line_of(a), b.line_of(b.cur));
        let (ca, cc) = (a - b.ls(a), b.cur - b.ls(b.cur));
        (la.min(lc), la.max(lc), ca.min(cc), ca.max(cc))
    }

    /// Keys of a normal/visual command still being typed (e.g. `2d`).
    pub fn pending_keys(&self) -> &[KeyEvent] {
        &self.pending
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn register(&self, r: char) -> Option<&Register> {
        self.regs.get(&r)
    }

    /// Visual selection as a byte range of `input.text` (end exclusive).
    pub fn selection(&self, input: &Input) -> Option<(usize, usize)> {
        if !matches!(
            self.mode,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        ) {
            return None;
        }
        let b = Buf::from(input);
        let (s, e) = self.visual_range(&b);
        let byte = |i: usize| -> usize { b.c[..i.min(b.len())].iter().map(|c| c.len_utf8()).sum() };
        Some((byte(s), byte(e)))
    }

    /// Switch mode from outside (e.g. after submitting, or leaving `:`).
    pub fn set_mode(&mut self, m: Mode, input: &mut Input) {
        self.pending.clear();
        self.mode = m;
        if m == Mode::Normal {
            let mut b = Buf::from(input);
            self.clamp(&mut b);
            b.store(input);
        }
    }

    pub fn handle(&mut self, input: &mut Input, k: KeyEvent) -> Outcome {
        let before = input.text.clone();
        let was_insert = self.mode == Mode::Insert;
        let out = self.handle_inner(input, k);
        if input.text != before {
            self.after_edit(&before, &input.text, was_insert);
        }
        out
    }

    /// Keep marks on the text they were set on: positions after an edit shift,
    /// positions inside a replaced region collapse to its start. Also sets the
    /// `[` and `]` marks to the changed region.
    fn after_edit(&mut self, old: &str, new: &str, in_insert: bool) {
        // Common prefix/suffix on bytes (cheap for huge drafts), snapped to
        // char boundaries, then converted to the char indices marks use.
        let (ob, nb) = (old.as_bytes(), new.as_bytes());
        let mut pb = ob.iter().zip(nb).take_while(|(a, b)| a == b).count();
        while !old.is_char_boundary(pb) {
            pb -= 1;
        }
        let max_s = (ob.len() - pb).min(nb.len() - pb);
        let mut sb = ob
            .iter()
            .rev()
            .zip(nb.iter().rev())
            .take(max_s)
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(ob.len() - sb) || !new.is_char_boundary(nb.len() - sb) {
            sb -= 1;
        }
        let p = old[..pb].chars().count();
        let old_end = p + old[pb..ob.len() - sb].chars().count();
        let new_end = p + new[pb..nb.len() - sb].chars().count();
        for v in self.marks.values_mut() {
            if *v >= old_end {
                *v = *v + new_end - old_end;
            } else if *v > p {
                *v = p;
            }
        }
        // One insert is one change: `[ stays at where it began.
        let start = if in_insert {
            self.marks.get(&'[').map_or(p, |&m| m.min(p))
        } else {
            p
        };
        self.marks.insert('[', start);
        self.marks.insert(']', new_end.saturating_sub(1).max(p));
    }

    fn handle_inner(&mut self, input: &mut Input, k: KeyEvent) -> Outcome {
        match self.mode {
            Mode::Insert => {
                self.want = None;
                self.insert_key(input, k)
            }
            Mode::Command => Outcome::Unhandled,
            Mode::Search => self.search_key(input, k),
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                let t = tok(&k);
                if self.pending.is_empty() && self.mode == Mode::Normal {
                    match t {
                        Tok::Other | Tok::Ctrl(_) if t != Tok::Ctrl('r') && t != Tok::Ctrl('v') => {
                            return Outcome::Unhandled;
                        }
                        _ => {}
                    }
                }
                self.pending.push(k);
                let toks: Vec<Tok> = self.pending.iter().map(tok).collect();
                match parse(&toks, self.mode != Mode::Normal, self.macro_rec.is_some()) {
                    Parse::Incomplete => Outcome::Handled,
                    Parse::Invalid => {
                        self.pending.clear();
                        Outcome::Handled
                    }
                    Parse::Done(cmd) => {
                        let keys = std::mem::take(&mut self.pending);
                        if self.mode == Mode::Normal {
                            self.exec(input, cmd, keys)
                        } else {
                            self.exec_visual(input, cmd)
                        }
                    }
                }
            }
        }
    }

    fn snapshot(&mut self, input: &Input) {
        self.undo.push((input.text.clone(), input.cursor));
        if self.undo.len() > 500 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn clamp(&self, b: &mut Buf) {
        b.cur = b.cur.min(b.len());
        if self.mode == Mode::Normal
            || matches!(
                self.mode,
                Mode::Visual | Mode::VisualLine | Mode::VisualBlock
            )
        {
            let ls = b.ls(b.cur);
            let le = b.le(b.cur);
            if b.cur >= le && le > ls {
                b.cur = le - 1;
            }
        }
    }

    /// Store text yanked elsewhere (the transcript) like a yank of ours.
    pub fn yank_external(&mut self, reg: Option<char>, text: String, linewise: bool) {
        self.set_reg(reg, text, linewise, true);
    }

    fn set_reg(&mut self, reg: Option<char>, text: String, linewise: bool, yank: bool) {
        self.set_reg_kind(reg, text, linewise, false, yank);
    }

    fn set_reg_kind(
        &mut self,
        reg: Option<char>,
        text: String,
        linewise: bool,
        block: bool,
        yank: bool,
    ) {
        let r = Register {
            text,
            linewise,
            block,
        };
        if let Some(name) = reg.filter(|c| *c != '"') {
            if name.is_ascii_uppercase() {
                let e = self.regs.entry(name.to_ascii_lowercase()).or_default();
                if e.linewise || linewise {
                    if !e.text.is_empty() {
                        e.text.push('\n');
                    }
                    e.linewise = true;
                }
                e.text.push_str(&r.text);
                let e = e.clone();
                self.regs.insert('"', e);
                return;
            }
            self.regs.insert(name, r.clone());
        } else if yank {
            self.regs.insert('0', r.clone());
        }
        self.regs.insert('"', r);
    }

    /// Evaluate a motion from `b.cur`.
    fn eval(
        &mut self,
        b: &Buf,
        m: Motion,
        count: Option<usize>,
        for_op: bool,
    ) -> Option<(usize, MKind)> {
        use Motion::*;
        let n = count.unwrap_or(1).max(1);
        let cur = b.cur;
        let ls = b.ls(cur);
        let le = b.le(cur);
        let line = b.line_of(cur);
        Some(match m {
            Left => (cur.saturating_sub(n).max(ls), MKind::Exclusive),
            Right => {
                let lim = if for_op {
                    le
                } else {
                    le.saturating_sub(1).max(ls)
                };
                ((cur + n).min(lim), MKind::Exclusive)
            }
            Up | Down => {
                let target = if m == Up {
                    line.checked_sub(n)?
                } else {
                    let t = line + n;
                    if t >= b.nlines() {
                        return None;
                    }
                    t
                };
                let col = self.want.unwrap_or(cur - ls);
                (b.col_in(target, col, !for_op), MKind::Linewise)
            }
            WordF(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = b.next_word(p, big);
                }
                (p, MKind::Exclusive)
            }
            WordB(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = b.prev_word(p, big);
                }
                (p, MKind::Exclusive)
            }
            WordE(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = b.word_end(p, big);
                }
                (p, MKind::Inclusive)
            }
            LineStart => (ls, MKind::Exclusive),
            FirstNonBlank => (b.fnb(ls), MKind::Exclusive),
            LineEnd => {
                let l = (line + n - 1).min(b.nlines() - 1);
                let s = b.line_start(l);
                let e = b.le(s);
                (if e > s { e - 1 } else { s }, MKind::Inclusive)
            }
            Goto(first) => {
                let l = match count {
                    Some(c) => (c - 1).min(b.nlines() - 1),
                    None if first => 0,
                    None => b.nlines() - 1,
                };
                (b.fnb(b.line_start(l)), MKind::Linewise)
            }
            NextLine | PrevLine => {
                let t = if m == NextLine {
                    let t = line + n;
                    if t >= b.nlines() {
                        return None;
                    }
                    t
                } else {
                    line.checked_sub(n)?
                };
                (b.fnb(b.line_start(t)), MKind::Linewise)
            }
            Mark(exact, c) => {
                let Some(&idx) = self.marks.get(&mname(c)) else {
                    self.failed = true;
                    return None;
                };
                let idx = idx.min(b.len());
                if exact {
                    (idx, MKind::Exclusive)
                } else {
                    (b.fnb(b.ls(idx)), MKind::Linewise)
                }
            }
            Find(k, c) => {
                self.last_find = Some((k, c));
                return find(b, k, c, n);
            }
            RepeatFind(rev) => {
                let (k, c) = self.last_find?;
                let k = if rev {
                    match k {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    k
                };
                // `;` after `t` must not stick on the char right before the target.
                let r = find(b, k, c, n)?;
                if r.0 == cur && (k == 't' || k == 'T') {
                    return find(b, k, c, n + 1);
                }
                return Some(r);
            }
        })
    }

    fn exec(&mut self, input: &mut Input, cmd: Cmd, keys: Vec<KeyEvent>) -> Outcome {
        let mut b = Buf::from(input);
        let before = input.text.clone();
        let vertical = matches!(cmd.kind, Kind::Motion(Motion::Up | Motion::Down));
        if !vertical {
            self.want = None;
        }
        let n = cmd.count.unwrap_or(1).max(1);
        let mut change = false;
        let mut to_insert = false;
        let mut out = Outcome::Handled;
        match cmd.kind {
            Kind::Motion(m) => match self.eval(&b, m, cmd.count, false) {
                Some((t, _)) => {
                    if matches!(m, Motion::Goto(_) | Motion::Mark(..)) {
                        self.marks.insert('\'', b.cur);
                    }
                    if vertical && self.want.is_none() {
                        self.want = Some(b.cur - b.ls(b.cur));
                    }
                    b.cur = t;
                }
                None if matches!(m, Motion::Up | Motion::Down) => {
                    self.failed = true;
                    return Outcome::Edge {
                        up: m == Motion::Up,
                    };
                }
                None => self.failed = true,
            },
            Kind::Op(op, target) => {
                change = op != 'y';
                let Some((s, e, lw)) = self.op_range(&b, op, target, cmd.count) else {
                    self.failed = true;
                    return Outcome::Handled;
                };
                self.snapshot(input);
                to_insert = self.apply_op(&mut b, op, s, e, lw, cmd.reg);
            }
            Kind::Obj(..) => {}
            Kind::Arg('r', c) => {
                let le = b.le(b.cur);
                if b.cur + n <= le {
                    self.snapshot(input);
                    for i in b.cur..b.cur + n {
                        b.c[i] = c;
                    }
                    b.cur += n - 1;
                    change = true;
                }
            }
            Kind::Arg('m', c) => {
                if c.is_ascii_alphabetic() || "'`[]<>".contains(c) {
                    self.marks.insert(mname(c), b.cur);
                }
            }
            Kind::Arg('q', c) => {
                if c.is_ascii_alphanumeric() || c == '"' {
                    self.macro_rec = Some(c);
                    out = Outcome::MacroRecord(c);
                }
            }
            Kind::Arg('@', c) => {
                let reg = if c == '@' { self.last_macro } else { Some(c) };
                if let Some(r) = reg {
                    self.last_macro = Some(r);
                    out = Outcome::MacroPlay(r, n);
                }
            }
            Kind::Arg(..) => {}
            Kind::Simple(c) => match c {
                '\x1b' => out = Outcome::EscIdle,
                'q' => out = Outcome::MacroStop(self.macro_rec.take().unwrap_or('"')),
                '\x16' => {
                    self.anchor = b.cur;
                    self.mode = Mode::VisualBlock;
                    self.block_eol = false;
                }
                '/' | '?' => {
                    self.mode = Mode::Search;
                    self.prompt.clear();
                    self.prompt_fwd = c == '/';
                }
                'n' | 'N' => {
                    let fwd = self.search_fwd == (c == 'n');
                    for _ in 0..n {
                        if !self.search_from(&mut b, fwd) {
                            self.failed = true;
                            break;
                        }
                    }
                }
                'x' | 'X' | 'D' | 'C' | 's' | 'S' | 'Y' => {
                    let ls = b.ls(b.cur);
                    let le = b.le(b.cur);
                    let (op, s, e, lw) = match c {
                        'x' => ('d', b.cur, (b.cur + n).min(le), false),
                        'X' => ('d', b.cur.saturating_sub(n).max(ls), b.cur, false),
                        's' => ('c', b.cur, (b.cur + n).min(le), false),
                        'D' | 'C' => {
                            let l = (b.line_of(b.cur) + n - 1).min(b.nlines() - 1);
                            let e = b.le(b.line_start(l));
                            (if c == 'D' { 'd' } else { 'c' }, b.cur, e, false)
                        }
                        _ => {
                            let l1 = b.line_of(b.cur);
                            let l2 = (l1 + n - 1).min(b.nlines() - 1);
                            let (s, e) = b.lines_range(l1, l2);
                            (if c == 'S' { 'c' } else { 'y' }, s, e, true)
                        }
                    };
                    if s == e && !lw && op != 'c' {
                        return Outcome::Handled;
                    }
                    change = op != 'y';
                    self.snapshot(input);
                    to_insert = self.apply_op(&mut b, op, s, e, lw, cmd.reg);
                }
                'p' | 'P' => {
                    let r = self.regs.get(&cmd.reg.unwrap_or('"')).cloned();
                    if let Some(r) = r {
                        self.snapshot(input);
                        if r.block {
                            put_block(&mut b, &r, n, c == 'p');
                        } else {
                            put(&mut b, &r, n, c == 'p');
                        }
                        change = true;
                    }
                }
                'u' => {
                    for _ in 0..n {
                        if let Some((t, cur)) = self.undo.pop() {
                            self.redo.push((input.text.clone(), input.cursor));
                            input.text = t;
                            input.cursor = cur;
                        }
                    }
                    b = Buf::from(input);
                }
                'R' => {
                    for _ in 0..n {
                        if let Some((t, cur)) = self.redo.pop() {
                            self.undo.push((input.text.clone(), input.cursor));
                            input.text = t;
                            input.cursor = cur;
                        }
                    }
                    b = Buf::from(input);
                }
                '.' => {
                    if self.replaying || self.last_change.is_empty() {
                        return Outcome::Handled;
                    }
                    let mut keys = self.last_change.clone();
                    if let Some(cn) = cmd.count {
                        let mut i = 0;
                        if matches!(keys.first().map(tok), Some(Tok::Ch('"'))) {
                            i = 2;
                        }
                        while matches!(keys.get(i).map(tok), Some(Tok::Ch(d)) if d.is_ascii_digit() && !(d == '0' && i == 0))
                        {
                            keys.remove(i);
                        }
                        for (j, d) in cn.to_string().chars().enumerate() {
                            keys.insert(i + j, KeyEvent::new(KeyCode::Char(d), KeyModifiers::NONE));
                        }
                    }
                    self.replaying = true;
                    for k in keys {
                        self.handle(input, k);
                    }
                    self.replaying = false;
                    return Outcome::Handled;
                }
                'i' | 'a' | 'I' | 'A' | 'o' | 'O' => {
                    self.snapshot(input);
                    let ls = b.ls(b.cur);
                    let le = b.le(b.cur);
                    self.insert_open = None;
                    match c {
                        'a' if le > ls => b.cur = (b.cur + 1).min(le),
                        'I' => b.cur = b.fnb(ls),
                        'A' => b.cur = le,
                        'o' => {
                            b.insert(le, "\n");
                            b.cur = le + 1;
                            self.insert_open = Some(true);
                        }
                        'O' => {
                            b.insert(ls, "\n");
                            b.cur = ls;
                            self.insert_open = Some(false);
                        }
                        _ => {}
                    }
                    change = true;
                    to_insert = true;
                    self.insert_count = n;
                }
                '~' => {
                    let le = b.le(b.cur);
                    if b.cur < le {
                        self.snapshot(input);
                        let e = (b.cur + n).min(le);
                        for i in b.cur..e {
                            b.c[i] = toggle(b.c[i]);
                        }
                        b.cur = e;
                        change = true;
                    }
                }
                'J' => {
                    let l = b.line_of(b.cur);
                    if l + 1 < b.nlines() {
                        self.snapshot(input);
                        let times = n.max(2) - 1;
                        for _ in 0..times {
                            if !join(&mut b) {
                                break;
                            }
                        }
                        change = true;
                    }
                }
                'v' | 'V' => {
                    self.anchor = b.cur;
                    self.mode = if c == 'v' {
                        Mode::Visual
                    } else {
                        Mode::VisualLine
                    };
                }
                ':' => out = Outcome::Cmdline,
                _ => {}
            },
        }
        if to_insert {
            self.mode = Mode::Insert;
            self.insert_start = b.cur;
        }
        self.clamp(&mut b);
        if change {
            b.store(input);
        } else {
            // Motions, yanks, undo/redo (b was reloaded): the text is as is.
            b.store_cursor(input);
        }
        if change && !self.replaying {
            if to_insert {
                self.recording = Some(keys);
            } else {
                self.last_change = keys;
            }
        }
        if change && !to_insert && input.text == before {
            // Nothing actually changed: drop the undo entry.
            self.undo.pop();
        }
        out
    }

    fn op_range(
        &mut self,
        b: &Buf,
        op: char,
        target: Target,
        count: Option<usize>,
    ) -> Option<(usize, usize, bool)> {
        let n = count.unwrap_or(1).max(1);
        match target {
            Target::Line => {
                let l1 = b.line_of(b.cur);
                let l2 = (l1 + n - 1).min(b.nlines() - 1);
                let (s, e) = b.lines_range(l1, l2);
                Some((s, e, true))
            }
            Target::Obj(inner, o) => obj_range(b, inner, o).map(|(s, e)| (s, e, false)),
            Target::M(m) => {
                // `cw` on a word acts like `ce` (Vim's special case).
                let m = match m {
                    Motion::WordF(big) if op == 'c' && b.cur < b.len() && !blank(b.c[b.cur]) => {
                        let (t, _) = self.eval(b, Motion::WordE(big), count, true)?;
                        return Some((b.cur, (t + 1).min(b.len()), false));
                    }
                    m => m,
                };
                let (t, kind) = self.eval(b, m, count, true)?;
                let (lo, hi) = (b.cur.min(t), b.cur.max(t));
                match kind {
                    MKind::Linewise => {
                        let (s, e) = b.lines_range(b.line_of(lo), b.line_of(hi));
                        Some((s, e, true))
                    }
                    MKind::Inclusive => Some((lo, (hi + 1).min(b.len()), false)),
                    MKind::Exclusive => {
                        let mut hi = hi;
                        // `dw` on the last word of a line stops at the line end.
                        if matches!(m, Motion::WordF(_)) {
                            let le = b.le(lo);
                            if hi > le && le > lo {
                                hi = le;
                            }
                        }
                        Some((lo, hi, false))
                    }
                }
            }
        }
    }

    /// Apply operator `op` to `s..e`. Returns true when entering insert mode.
    fn apply_op(
        &mut self,
        b: &mut Buf,
        op: char,
        s: usize,
        e: usize,
        lw: bool,
        reg: Option<char>,
    ) -> bool {
        let text = b.text(s, e);
        self.set_reg(reg, text, lw, op == 'y');
        match op {
            'y' => {
                if !lw {
                    b.cur = s.min(b.cur);
                }
                false
            }
            'd' => {
                if lw {
                    let (ds, de) = if e < b.len() {
                        (s, e + 1)
                    } else if s > 0 {
                        (s - 1, e)
                    } else {
                        (s, e)
                    };
                    b.remove(ds, de);
                    let at = ds.min(b.len());
                    let ls = b.ls(at);
                    b.cur = b.fnb(ls);
                } else {
                    b.remove(s, e);
                    b.cur = s;
                }
                false
            }
            _ => {
                b.remove(s, e);
                b.cur = s;
                true
            }
        }
    }

    fn visual_range(&self, b: &Buf) -> (usize, usize) {
        let (lo, hi) = (self.anchor.min(b.cur), self.anchor.max(b.cur));
        if self.mode == Mode::VisualLine {
            let (s, e) = b.lines_range(b.line_of(lo), b.line_of(hi));
            (s, e)
        } else {
            (lo, (hi + 1).min(b.len()))
        }
    }

    /// Blockwise visual commands. `None`: not block-specific, use the generic path.
    fn exec_block(&mut self, input: &mut Input, b: &mut Buf, cmd: &Cmd) -> Option<Outcome> {
        let (l1, l2, c1, c2) = self.block_geom(b);
        let eol = self.block_eol;
        let at = |b: &Buf, l: usize, c: usize| {
            let ls = b.line_start(l);
            (ls + c).min(b.le(ls))
        };
        let mut out = Outcome::Handled;
        let mut leave = true;
        match cmd.kind {
            Kind::Arg('r', ch) => {
                self.snapshot(input);
                for l in l1..=l2 {
                    let (s, e) = block_span(b, l, c1, c2, eol);
                    for i in s..e {
                        b.c[i] = ch;
                    }
                }
                b.cur = at(b, l1, c1);
            }
            Kind::Simple(c) => match c {
                'y' | 'd' | 'x' | 'c' | 's' | 'D' | 'C' => {
                    let eol = eol || matches!(c, 'D' | 'C');
                    let lines: Vec<String> = (l1..=l2)
                        .map(|l| {
                            let (s, e) = block_span(b, l, c1, c2, eol);
                            b.text(s, e)
                        })
                        .collect();
                    self.set_reg_kind(cmd.reg, lines.join("\n"), false, true, c == 'y');
                    if c != 'y' {
                        self.snapshot(input);
                        for l in (l1..=l2).rev() {
                            let (s, e) = block_span(b, l, c1, c2, eol);
                            b.remove(s, e);
                        }
                    }
                    b.cur = at(b, l1, c1);
                    if matches!(c, 'c' | 's' | 'C') {
                        self.start_block_insert(
                            b,
                            BlockIns {
                                l1,
                                l2,
                                col: c1,
                                append: c == 'C',
                                eol: c == 'C',
                                home: c1,
                            },
                        );
                        leave = false;
                    }
                }
                'I' | 'A' => {
                    self.snapshot(input);
                    let ls = b.line_start(l1);
                    let col = if c == 'I' { c1 } else { c2 + 1 };
                    if c == 'A' && !eol {
                        let len = b.le(ls) - ls;
                        if len < col {
                            let le = b.le(ls);
                            b.insert(le, &" ".repeat(col - len));
                        }
                        b.cur = ls + col;
                    } else if c == 'A' {
                        b.cur = b.le(ls);
                    } else {
                        b.cur = at(b, l1, c1);
                    }
                    self.start_block_insert(
                        b,
                        BlockIns {
                            l1,
                            l2,
                            col,
                            append: c == 'A',
                            eol: c == 'A' && eol,
                            home: c1,
                        },
                    );
                    leave = false;
                }
                'o' => {
                    std::mem::swap(&mut self.anchor, &mut b.cur);
                    leave = false;
                }
                'O' => {
                    let (a, cu) = (self.anchor.min(b.len()), b.cur);
                    let (ca, cc) = (a - b.ls(a), cu - b.ls(cu));
                    self.anchor = at(b, b.line_of(a), cc);
                    b.cur = at(b, b.line_of(cu), ca);
                    leave = false;
                }
                '~' | 'u' | 'U' => {
                    self.snapshot(input);
                    for l in l1..=l2 {
                        let (s, e) = block_span(b, l, c1, c2, eol);
                        for i in s..e {
                            b.c[i] = match c {
                                'u' => b.c[i].to_lowercase().next().unwrap_or(b.c[i]),
                                'U' => b.c[i].to_uppercase().next().unwrap_or(b.c[i]),
                                _ => toggle(b.c[i]),
                            };
                        }
                    }
                    b.cur = at(b, l1, c1);
                }
                '\x16' | '\x1b' => {}
                'v' | 'V' => {
                    self.mode = if c == 'v' {
                        Mode::Visual
                    } else {
                        Mode::VisualLine
                    };
                    leave = false;
                }
                ':' => out = Outcome::Cmdline,
                _ => return None,
            },
            _ => return None,
        }
        if leave {
            self.mode = Mode::Normal;
            self.block_eol = false;
        }
        Some(out)
    }

    fn start_block_insert(&mut self, b: &Buf, bi: BlockIns) {
        self.mode = Mode::Insert;
        self.insert_start = b.cur;
        self.insert_count = 1;
        self.insert_open = None;
        self.block_ins = Some(bi);
        self.block_eol = false;
    }

    /// Search for the last pattern from the cursor (smart-case, wraps).
    fn search_from(&mut self, b: &mut Buf, fwd: bool) -> bool {
        let n = b.len();
        let pat: Vec<char> = self.search.chars().collect();
        if n == 0 || pat.is_empty() || pat.len() > n {
            return false;
        }
        let ci = !pat.iter().any(|c| c.is_uppercase());
        let low = |c: &char| c.to_lowercase().next().unwrap_or(*c);
        let (hay, pat): (Vec<char>, Vec<char>) = if ci {
            (b.c.iter().map(low).collect(), pat.iter().map(low).collect())
        } else {
            (b.c.clone(), pat)
        };
        for off in 1..=n {
            let i = if fwd {
                (b.cur + off) % n
            } else {
                (b.cur + n - off % n) % n
            };
            if i + pat.len() <= n && hay[i..i + pat.len()] == pat[..] {
                self.marks.insert('\'', b.cur);
                b.cur = i;
                return true;
            }
        }
        false
    }

    fn search_key(&mut self, input: &mut Input, k: KeyEvent) -> Outcome {
        match tok(&k) {
            Tok::Esc | Tok::Ctrl('c') | Tok::Ctrl('[') => {
                self.mode = Mode::Normal;
                self.prompt.clear();
            }
            Tok::Enter => {
                let p = std::mem::take(&mut self.prompt);
                if !p.is_empty() {
                    self.search = p;
                    self.search_fwd = self.prompt_fwd;
                }
                self.mode = Mode::Normal;
                let mut b = Buf::from(input);
                if !self.search_from(&mut b, self.search_fwd) {
                    self.failed = true;
                    self.message = Some(format!("pattern not found: {}", self.search));
                }
                self.clamp(&mut b);
                b.store(input);
            }
            Tok::Bs | Tok::Ctrl('h') => {
                if self.prompt.pop().is_none() {
                    self.mode = Mode::Normal;
                }
            }
            Tok::Ctrl('u') => self.prompt.clear(),
            Tok::Ch(c) => self.prompt.push(c),
            _ => {}
        }
        Outcome::Handled
    }

    fn exec_visual(&mut self, input: &mut Input, cmd: Cmd) -> Outcome {
        if !matches!(cmd.kind, Kind::Motion(Motion::Up | Motion::Down)) {
            self.want = None;
        }
        let mut b = Buf::from(input);
        self.anchor = self.anchor.min(b.len());
        let (mlo, mhi) = (self.anchor.min(b.cur), self.anchor.max(b.cur));
        if self.mode == Mode::VisualBlock {
            if let Some(out) = self.exec_block(input, &mut b, &cmd) {
                if !matches!(
                    self.mode,
                    Mode::Visual | Mode::VisualLine | Mode::VisualBlock
                ) {
                    self.marks.insert('<', mlo);
                    self.marks.insert('>', mhi);
                }
                self.clamp(&mut b);
                b.store(input);
                return out;
            }
        }
        let lw = self.mode == Mode::VisualLine;
        let mut out = Outcome::Handled;
        let mut leave = false;
        match cmd.kind {
            Kind::Motion(m) => {
                if let Some((t, _)) = self.eval(&b, m, cmd.count, false) {
                    if matches!(m, Motion::Goto(_) | Motion::Mark(..)) {
                        self.marks.insert('\'', b.cur);
                    }
                    if matches!(m, Motion::Up | Motion::Down) && self.want.is_none() {
                        self.want = Some(b.cur - b.ls(b.cur));
                    }
                    b.cur = t;
                } else {
                    self.failed = true;
                }
                if self.mode == Mode::VisualBlock {
                    match m {
                        Motion::Up
                        | Motion::Down
                        | Motion::Goto(_)
                        | Motion::NextLine
                        | Motion::PrevLine => {}
                        Motion::LineEnd => self.block_eol = true,
                        _ => self.block_eol = false,
                    }
                }
            }
            Kind::Obj(inner, o) => {
                if let Some((s, e)) = obj_range(&b, inner, o) {
                    if e > s {
                        self.anchor = s;
                        b.cur = e - 1;
                        self.mode = Mode::Visual;
                    }
                }
            }
            Kind::Arg('r', c) => {
                let (s, e) = self.visual_range(&b);
                self.snapshot(input);
                for i in s..e {
                    if b.c[i] != '\n' {
                        b.c[i] = c;
                    }
                }
                b.cur = s;
                leave = true;
            }
            Kind::Simple(c) => match c {
                '\x1b' => leave = true,
                '\x16' => {
                    self.mode = Mode::VisualBlock;
                    self.block_eol = false;
                }
                'v' | 'V' => {
                    let m = if c == 'v' {
                        Mode::Visual
                    } else {
                        Mode::VisualLine
                    };
                    if self.mode == m {
                        leave = true;
                    } else {
                        self.mode = m;
                    }
                }
                'o' => std::mem::swap(&mut self.anchor, &mut b.cur),
                ':' => {
                    leave = true;
                    out = Outcome::Cmdline;
                }
                'd' | 'x' | 'X' | 'D' | 'y' | 'Y' | 'c' | 's' | 'S' | 'C' | 'R' => {
                    let line_op = lw || matches!(c, 'X' | 'D' | 'Y' | 'S' | 'C' | 'R');
                    let (s, e) = if line_op {
                        let (lo, hi) = (self.anchor.min(b.cur), self.anchor.max(b.cur));
                        b.lines_range(b.line_of(lo), b.line_of(hi))
                    } else {
                        self.visual_range(&b)
                    };
                    let op = match c {
                        'y' | 'Y' => 'y',
                        'c' | 's' | 'S' | 'C' | 'R' => 'c',
                        _ => 'd',
                    };
                    if op != 'y' {
                        self.snapshot(input);
                    }
                    let ins = self.apply_op(&mut b, op, s, e, line_op, cmd.reg);
                    if op == 'y' {
                        b.cur = s;
                    }
                    self.mode = Mode::Normal;
                    if ins {
                        self.mode = Mode::Insert;
                        self.insert_start = b.cur;
                        self.insert_count = 1;
                        self.insert_open = None;
                    }
                }
                '~' | 'u' | 'U' => {
                    let (s, e) = self.visual_range(&b);
                    self.snapshot(input);
                    for i in s..e {
                        b.c[i] = match c {
                            'u' => b.c[i].to_lowercase().next().unwrap_or(b.c[i]),
                            'U' => b.c[i].to_uppercase().next().unwrap_or(b.c[i]),
                            _ => toggle(b.c[i]),
                        };
                    }
                    b.cur = s;
                    leave = true;
                }
                'J' => {
                    let (lo, hi) = (self.anchor.min(b.cur), self.anchor.max(b.cur));
                    let lines = b.line_of(hi) - b.line_of(lo);
                    self.snapshot(input);
                    b.cur = lo;
                    for _ in 0..lines.max(1) {
                        if !join(&mut b) {
                            break;
                        }
                    }
                    leave = true;
                }
                'p' | 'P' => {
                    if let Some(r) = self.regs.get(&cmd.reg.unwrap_or('"')).cloned() {
                        let (s, e) = self.visual_range(&b);
                        self.snapshot(input);
                        let old = b.text(s, e);
                        b.remove(s, e);
                        b.cur = s;
                        if r.linewise && !lw {
                            b.insert(s, &format!("\n{}\n", r.text));
                            b.cur = s + 1;
                        } else {
                            b.insert(s, &r.text);
                            b.cur = (s + r.text.chars().count()).saturating_sub(1);
                        }
                        if c == 'p' {
                            self.set_reg(None, old, lw, false);
                        }
                    }
                    leave = true;
                }
                _ => {}
            },
            _ => {}
        }
        if leave {
            self.mode = Mode::Normal;
        }
        if !matches!(
            self.mode,
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock
        ) {
            self.marks.insert('<', mlo);
            self.marks.insert('>', mhi);
        }
        self.clamp(&mut b);
        b.store(input);
        out
    }

    fn insert_key(&mut self, input: &mut Input, k: KeyEvent) -> Outcome {
        let t = tok(&k);
        if let Some(r) = &mut self.recording {
            r.push(k);
        }
        match t {
            Tok::Esc | Tok::Ctrl('[') | Tok::Ctrl('c') => {
                let mut b = Buf::from(input);
                if self.insert_count > 1 && b.cur >= self.insert_start {
                    let typed = b.text(self.insert_start, b.cur);
                    let piece = match self.insert_open {
                        Some(_) => format!("\n{typed}"),
                        None => typed,
                    };
                    for _ in 1..self.insert_count {
                        let at = b.cur;
                        b.insert(at, &piece);
                        b.cur += piece.chars().count();
                    }
                }
                self.insert_count = 1;
                let mut home = None;
                if let Some(bi) = self.block_ins.take() {
                    if b.cur >= self.insert_start {
                        let typed = b.text(self.insert_start, b.cur);
                        if !typed.is_empty() && !typed.contains('\n') {
                            for l in (bi.l1 + 1..=bi.l2).rev() {
                                if l >= b.nlines() {
                                    continue;
                                }
                                let ls = b.line_start(l);
                                let le = b.le(ls);
                                let len = le - ls;
                                if bi.append {
                                    if bi.eol {
                                        b.insert(le, &typed);
                                    } else {
                                        if len < bi.col {
                                            b.insert(le, &" ".repeat(bi.col - len));
                                        }
                                        b.insert(ls + bi.col, &typed);
                                    }
                                } else if len >= bi.col {
                                    b.insert(ls + bi.col, &typed);
                                }
                            }
                        }
                    }
                    let ls = b.line_start(bi.l1);
                    home = Some((ls + bi.home).min(b.le(ls)));
                }
                if let Some(h) = home {
                    b.cur = h;
                } else {
                    let ls = b.ls(b.cur);
                    if b.cur > ls {
                        b.cur -= 1;
                    }
                }
                self.mode = Mode::Normal;
                self.clamp(&mut b);
                b.store(input);
                if let Some(r) = self.recording.take() {
                    if !self.replaying {
                        self.last_change = r;
                    }
                }
                return Outcome::Handled;
            }
            Tok::Enter => input.insert_char('\n'),
            Tok::Ch(c) => input.insert_char(c),
            Tok::Bs | Tok::Ctrl('h') => input.backspace(),
            Tok::Del => input.delete(),
            Tok::Left => input.left(),
            Tok::Right => input.right(),
            Tok::Home => input.home(),
            Tok::End => input.end(),
            Tok::Ctrl('w') => input.delete_word_back(),
            Tok::Ctrl('u') => input.kill_to_line_start(),
            Tok::Up => {
                if !input.up() {
                    return Outcome::Edge { up: true };
                }
            }
            Tok::Down => {
                if !input.down() {
                    return Outcome::Edge { up: false };
                }
            }
            _ => {
                if let Some(r) = &mut self.recording {
                    r.pop();
                }
                return Outcome::Unhandled;
            }
        }
        Outcome::Handled
    }
}

/// Marks are stored once for `` ` `` and `'`.
fn mname(c: char) -> char {
    if c == '`' { '\'' } else { c }
}

/// The chars of block row `line`: columns `c1..=c2` (or to the end of the line).
fn block_span(b: &Buf, line: usize, c1: usize, c2: usize, eol: bool) -> (usize, usize) {
    let ls = b.line_start(line);
    let le = b.le(ls);
    let s = (ls + c1).min(le);
    let e = if eol { le } else { (ls + c2 + 1).min(le) };
    (s, e.max(s))
}

/// Put a blockwise register: each row goes into the next line at one column.
fn put_block(b: &mut Buf, r: &Register, n: usize, after: bool) {
    let rows: Vec<&str> = r.text.split('\n').collect();
    let width = rows.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let line0 = b.line_of(b.cur);
    let ls = b.ls(b.cur);
    let col = b.cur - ls + usize::from(after && b.le(b.cur) > ls);
    for (i, row) in rows.iter().enumerate() {
        let l = line0 + i;
        while l >= b.nlines() {
            let len = b.len();
            b.insert(len, "\n");
        }
        let ls = b.line_start(l);
        let le = b.le(ls);
        let len = le - ls;
        if len < col {
            b.insert(le, &" ".repeat(col - len));
        }
        let le = b.le(ls);
        let more = le > ls + col;
        let mut piece = String::new();
        for _ in 0..n {
            piece.push_str(row);
            if more || n > 1 {
                piece.push_str(&" ".repeat(width - row.chars().count()));
            }
        }
        b.insert(ls + col, &piece);
    }
    let ls = b.line_start(line0);
    b.cur = (ls + col).min(b.le(ls));
}

/// Keys as register text in Vim notation (`ihello<Esc>`).
pub fn encode_keys(keys: &[KeyEvent]) -> String {
    keys.iter()
        .map(|k| {
            let s = crate::keymap::notation1(&crate::keys::KeyBinding {
                code: k.code,
                mods: k.modifiers,
            });
            if s == "<Space>" { " ".to_string() } else { s }
        })
        .collect()
}

/// The inverse of [`encode_keys`]; text that is not valid notation is typed literally.
pub fn decode_keys(s: &str) -> Vec<KeyEvent> {
    let s = s.replace('\n', "<CR>");
    match crate::keymap::parse(&s, &[]) {
        Ok(v) => v
            .into_iter()
            .map(|b| KeyEvent::new(b.code, b.mods))
            .collect(),
        Err(_) => s
            .chars()
            .map(|c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
            .collect(),
    }
}

fn toggle(c: char) -> char {
    if c.is_uppercase() {
        c.to_lowercase().next().unwrap_or(c)
    } else {
        c.to_uppercase().next().unwrap_or(c)
    }
}

/// Join the cursor's line with the next (Vim's `J`). False at the last line.
fn join(b: &mut Buf) -> bool {
    let le = b.le(b.cur);
    if le >= b.len() {
        return false;
    }
    let mut e = le + 1;
    while e < b.len() && (b.c[e] == ' ' || b.c[e] == '\t') {
        e += 1;
    }
    let next_empty = e >= b.len() || b.c[e] == '\n';
    let ends_blank = le > b.ls(le) && blank(b.c[le - 1]);
    b.remove(le, e);
    if !next_empty && !ends_blank && le > b.ls(le) {
        b.insert(le, " ");
    }
    b.cur = le;
    true
}

fn put(b: &mut Buf, r: &Register, n: usize, after: bool) {
    let text = if r.linewise {
        vec![r.text.as_str(); n].join("\n")
    } else {
        r.text.repeat(n)
    };
    if r.linewise {
        if after {
            let le = b.le(b.cur);
            b.insert(le, &format!("\n{text}"));
            b.cur = b.fnb(le + 1);
        } else {
            let ls = b.ls(b.cur);
            b.insert(ls, &format!("{text}\n"));
            b.cur = b.fnb(ls);
        }
    } else {
        let ls = b.ls(b.cur);
        let le = b.le(b.cur);
        let at = if after && le > ls { b.cur + 1 } else { b.cur };
        b.insert(at, &text);
        b.cur = (at + text.chars().count()).saturating_sub(1);
    }
}

fn find(b: &Buf, k: char, c: char, n: usize) -> Option<(usize, MKind)> {
    let cur = b.cur;
    let ls = b.ls(cur);
    let le = b.le(cur);
    match k {
        'f' | 't' => {
            let p = (cur + 1..le).filter(|&i| b.c[i] == c).nth(n - 1)?;
            Some((if k == 't' { p - 1 } else { p }, MKind::Inclusive))
        }
        _ => {
            let p = (ls..cur).rev().filter(|&i| b.c[i] == c).nth(n - 1)?;
            Some((if k == 'T' { p + 1 } else { p }, MKind::Exclusive))
        }
    }
}

fn obj_range(b: &Buf, inner: bool, o: char) -> Option<(usize, usize)> {
    let cur = b.cur;
    let ls = b.ls(cur);
    let le = b.le(cur);
    let trailing = |s: usize, e: usize| -> (usize, usize) {
        let mut e2 = e;
        while e2 < le && (b.c[e2] == ' ' || b.c[e2] == '\t') {
            e2 += 1;
        }
        if e2 > e {
            return (s, e2);
        }
        let mut s2 = s;
        while s2 > ls && (b.c[s2 - 1] == ' ' || b.c[s2 - 1] == '\t') {
            s2 -= 1;
        }
        (s2, e)
    };
    match o {
        'w' | 'W' => {
            if cur >= le {
                return None;
            }
            let big = o == 'W';
            let cl = class(b.c[cur], big);
            let mut s = cur;
            while s > ls && class(b.c[s - 1], big) == cl {
                s -= 1;
            }
            let mut e = cur + 1;
            while e < le && class(b.c[e], big) == cl {
                e += 1;
            }
            Some(if inner || cl == 0 {
                (s, e)
            } else {
                trailing(s, e)
            })
        }
        '"' | '\'' | '`' => {
            let qs: Vec<usize> = (ls..le).filter(|&i| b.c[i] == o).collect();
            let pairs: Vec<(usize, usize)> = qs
                .chunks(2)
                .filter(|p| p.len() == 2)
                .map(|p| (p[0], p[1]))
                .collect();
            let (a, z) = pairs
                .iter()
                .find(|(a, z)| *a <= cur && cur <= *z)
                .or_else(|| pairs.iter().find(|(a, _)| *a > cur))
                .copied()?;
            Some(if inner {
                (a + 1, z)
            } else {
                trailing(a, z + 1)
            })
        }
        _ => {
            let (open, close) = match o {
                '(' | ')' | 'b' => ('(', ')'),
                '[' | ']' => ('[', ']'),
                '{' | '}' | 'B' => ('{', '}'),
                _ => ('<', '>'),
            };
            let n = b.len();
            let start = if cur < n && b.c[cur] == open {
                cur
            } else {
                let mut depth = 0usize;
                let mut i = if cur < n && b.c[cur] == close {
                    cur
                } else {
                    cur + 1
                };
                loop {
                    if i == 0 {
                        return None;
                    }
                    i -= 1;
                    if b.c[i] == close && i != cur {
                        depth += 1;
                    } else if b.c[i] == open {
                        if depth == 0 {
                            break i;
                        }
                        depth -= 1;
                    }
                }
            };
            let mut depth = 0usize;
            let mut end = None;
            for i in start + 1..n {
                if b.c[i] == open {
                    depth += 1;
                } else if b.c[i] == close {
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                    depth -= 1;
                }
            }
            let end = end?;
            Some(if inner {
                (start + 1, end)
            } else {
                (start, end + 1)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `keys` (Vim notation) in normal mode on `text` with the cursor at
    /// the `|` marker; returns the text with `|` at the new cursor.
    fn run(v: &mut Vim, text: &str, keys: &str) -> String {
        let cur = text.find('|').expect("cursor marker");
        let mut input = Input {
            text: text.replacen('|', "", 1),
            cursor: cur,
        };
        for k in crate::keymap::parse(keys, &[]).unwrap() {
            v.handle(&mut input, KeyEvent::new(k.code, k.mods));
        }
        let mut t = input.text.clone();
        t.insert(input.cursor, '|');
        t
    }
    fn n(text: &str, keys: &str) -> String {
        run(&mut Vim::new(Mode::Normal), text, keys)
    }

    #[test]
    fn motions() {
        assert_eq!(n("|hello world foo", "w"), "hello |world foo");
        assert_eq!(n("|hello world foo", "2w"), "hello world |foo");
        assert_eq!(n("hello world |foo", "b"), "hello |world foo");
        assert_eq!(n("|hello world", "e"), "hell|o world");
        assert_eq!(n("|foo.bar baz", "w"), "foo|.bar baz");
        assert_eq!(n("|foo.bar baz", "W"), "foo.bar |baz");
        assert_eq!(n("  ab|cd", "0"), "|  abcd");
        assert_eq!(n("  ab|cd", "^"), "  |abcd");
        assert_eq!(n("|abcd", "$"), "abc|d");
        assert_eq!(n("ab|cd", "3l"), "abc|d");
        assert_eq!(n("abc|d", "h"), "ab|cd");
        assert_eq!(n("one\ntw|o\nthree", "k"), "on|e\ntwo\nthree");
        assert_eq!(n("one\ntw|o\nthree", "j"), "one\ntwo\nth|ree");
        assert_eq!(n("one\ntwo\nthr|ee", "gg"), "|one\ntwo\nthree");
        assert_eq!(n("|one\ntwo\n  three", "G"), "one\ntwo\n  |three");
        assert_eq!(n("|one\ntwo\nthree", "2G"), "one\n|two\nthree");
        assert_eq!(n("|a,b,c,d", "f,"), "a|,b,c,d");
        assert_eq!(n("|a,b,c,d", "2f,"), "a,b|,c,d");
        assert_eq!(n("|a,b,c,d", "t,;"), "a,|b,c,d");
        assert_eq!(n("|a,b,c,d", "f,;;,"), "a,b|,c,d");
        assert_eq!(n("a,b,c,|d", "F,"), "a,b,c|,d");
        assert_eq!(n("a,b,c,|d", "2F,"), "a,b|,c,d");
        assert_eq!(n("a,b,c,|d", "T,"), "a,b,c,|d");
        assert_eq!(n("|one\n\ntwo", "w"), "one\n|\ntwo");
    }

    #[test]
    fn operators_counts_and_text_objects() {
        assert_eq!(n("|hello world", "dw"), "|world");
        assert_eq!(n("|one two three four", "d2w"), "|three four");
        assert_eq!(n("|one two three four", "2dw"), "|three four");
        assert_eq!(n("one\n|two\nthree\nfour", "2dd"), "one\n|four");
        assert_eq!(n("one\ntwo\n|three", "dd"), "one\n|two");
        assert_eq!(n("ab|cdef", "D"), "a|b");
        assert_eq!(n("ab|cdef", "x"), "ab|def");
        assert_eq!(n("ab|cdef", "3x"), "ab|f");
        assert_eq!(n("ab|cdef", "X"), "a|cdef");
        assert_eq!(n("say hel|lo there", "diw"), "say | there");
        assert_eq!(n("say hel|lo there", "daw"), "say |there");
        assert_eq!(n("x = \"hel|lo\" + y", "di\""), "x = \"|\" + y");
        assert_eq!(n("x = \"hel|lo\" + y", "da\""), "x = |+ y");
        assert_eq!(n("f(a, (b|), c)", "di("), "f(a, (|), c)");
        assert_eq!(n("f(a, (b), |c)", "di("), "f(|)");
        assert_eq!(n("f(a, (b), |c)", "da("), "|f");
        assert_eq!(n("x[1, {a|: 2}]", "di{"), "x[1, {|}]");
        assert_eq!(n("x[1, {a|: 2}]", "ci[new<Esc>"), "x[ne|w]");
        assert_eq!(n("|hello world", "cwbye<Esc>"), "by|e world");
        assert_eq!(n("|hello world", "ccnew<Esc>"), "ne|w");
        assert_eq!(n("a|bc", "dfc"), "|a");
        assert_eq!(n("a|bcdc", "dtc"), "a|cdc");
        assert_eq!(n("one\n|two\nthree", "dj"), "|one");
        assert_eq!(n("one\ntwo\n|three", "dgg"), "|");
        assert_eq!(n("a|bc", "rX"), "a|Xc");
        assert_eq!(n("|abc", "~~"), "AB|c");
        assert_eq!(n("|one\n  two", "J"), "one| two");
        assert_eq!(n("|ab", "ix<Esc>"), "|xab");
        assert_eq!(n("|ab", "ax<Esc>"), "a|xb");
        assert_eq!(n("a|b", "Ix<Esc>"), "|xab");
        assert_eq!(n("a|b", "Ax<Esc>"), "ab|x");
        assert_eq!(n("a|b", "oc<Esc>"), "ab\n|c");
        assert_eq!(n("a|b", "Oc<Esc>"), "|c\nab");
        assert_eq!(n("|ab", "3ix<Esc>"), "xx|xab");
        assert_eq!(n("|hello world", "s<Esc>"), "|ello world");
    }

    #[test]
    fn registers_put_undo_redo_and_repeat() {
        assert_eq!(n("|one two", "yiwP"), "on|eone two");
        assert_eq!(n("|one two", "dwP"), "one| two");
        assert_eq!(n("|one\ntwo", "yyp"), "one\n|one\ntwo");
        assert_eq!(n("|one\ntwo", "ddp"), "two\n|one");
        assert_eq!(n("one\n|two", "yyP"), "one\n|two\ntwo");
        assert_eq!(n("|ab", "yl3p"), "aaa|ab");
        assert_eq!(n("|one two", "\"ayiww\"byiw\"aP"), "one on|etwo");
        assert_eq!(n("|one two", "\"ayiww\"Ayiw\"ap"), "one tonetw|owo");
        let mut v = Vim::new(Mode::Normal);
        assert_eq!(run(&mut v, "|one two three", "dwdw"), "|three");
        assert_eq!(run(&mut v, "|three", "u"), "|two three");
        assert_eq!(run(&mut v, "|two three", "u"), "|one two three");
        assert_eq!(run(&mut v, "|one two three", "<C-r>"), "|two three");
        assert_eq!(v.register('"').unwrap().text, "two ");
        // . repeats the last change, including inserted text and counts.
        assert_eq!(n("|a b c d", "dw."), "|c d");
        assert_eq!(n("|a b c d e", "dw2."), "|d e");
        assert_eq!(n("|x\ny\nz", "A!<Esc>j."), "x!\ny|!\nz");
        assert_eq!(n("|foo foo", "cwbar<Esc>w."), "bar ba|r");
        // Undo of an insert session restores in one step.
        assert_eq!(n("|ab", "ixyz<Esc>u"), "|ab");
    }

    #[test]
    fn visual_mode() {
        assert_eq!(n("|hello world", "vey"), "|hello world");
        assert_eq!(n("|hello world", "ved"), "| world");
        assert_eq!(n("|hello world", "vllc_<Esc>"), "|_lo world");
        assert_eq!(n("one\n|two\nthree", "Vjd"), "|one");
        assert_eq!(n("|one\ntwo", "Vy"), "|one\ntwo");
        assert_eq!(n("say hel|lo you", "viwU"), "say |HELLO you");
        assert_eq!(n("|abc", "vl~"), "|ABc");
        assert_eq!(n("|abcd", "vlohd"), "|cd");
        let mut v = Vim::new(Mode::Normal);
        let mut i = Input {
            text: "hello".into(),
            cursor: 0,
        };
        for c in ['v', 'l'] {
            v.handle(&mut i, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(v.mode, Mode::Visual);
        assert_eq!(v.selection(&i), Some((0, 2)));
        v.handle(&mut i, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(v.mode, Mode::Normal);
    }

    #[test]
    fn outcomes_for_the_frontend() {
        let mut v = Vim::new(Mode::Normal);
        let mut i = Input {
            text: "one\ntwo".into(),
            cursor: 0,
        };
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(v.handle(&mut i, key('k')), Outcome::Edge { up: true });
        assert_eq!(v.handle(&mut i, key(':')), Outcome::Cmdline);
        assert_eq!(
            v.handle(&mut i, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Outcome::EscIdle
        );
        assert_eq!(
            v.handle(&mut i, KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)),
            Outcome::Unhandled
        );
        // A half-typed operator is pending, then Esc cancels it.
        assert_eq!(v.handle(&mut i, key('d')), Outcome::Handled);
        assert_eq!(v.pending_keys().len(), 1);
        v.handle(&mut i, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(v.pending_keys().is_empty());
        assert_eq!(i.text, "one\ntwo");
    }

    fn ev(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn macros_registers_and_outcomes() {
        let mut v = Vim::new(Mode::Normal);
        let mut i = Input {
            text: "abc".into(),
            cursor: 0,
        };
        assert_eq!(v.handle(&mut i, ev('q')), Outcome::Handled);
        assert_eq!(v.handle(&mut i, ev('a')), Outcome::MacroRecord('a'));
        assert_eq!(v.macro_rec, Some('a'));
        // While recording, a bare q stops.
        assert_eq!(v.handle(&mut i, ev('q')), Outcome::MacroStop('a'));
        assert_eq!(v.macro_rec, None);
        // Store, encode and decode keys; uppercase appends.
        let keys = crate::keymap::parse("ihello <Esc>j", &[]).unwrap();
        let ks: Vec<KeyEvent> = keys.iter().map(|b| KeyEvent::new(b.code, b.mods)).collect();
        v.store_macro('a', &ks);
        assert_eq!(v.regs[&'a'].text, "ihello <Esc>j");
        v.store_macro('A', &ks[..1]);
        assert_eq!(v.regs[&'a'].text, "ihello <Esc>ji");
        assert_eq!(decode_keys("ihello <Esc>j"), ks);
        // @a, counts, @@
        assert_eq!(v.handle(&mut i, ev('@')), Outcome::Handled);
        assert_eq!(v.handle(&mut i, ev('a')), Outcome::MacroPlay('a', 1));
        v.handle(&mut i, ev('3'));
        v.handle(&mut i, ev('@'));
        assert_eq!(v.handle(&mut i, ev('a')), Outcome::MacroPlay('a', 3));
        v.handle(&mut i, ev('@'));
        assert_eq!(v.handle(&mut i, ev('@')), Outcome::MacroPlay('a', 1));
        // A yanked register can be played, and a macro shows up with "p.
        let mut v = Vim::new(Mode::Normal);
        assert_eq!(run(&mut v, "|dd x", "\"ayw"), "|dd x");
        assert_eq!(v.macro_keys('a').unwrap().len(), 3);
        let mut v = Vim::new(Mode::Normal);
        v.store_macro('m', &ks[..2]);
        assert_eq!(run(&mut v, "|", "\"mp"), "i|h");
    }

    #[test]
    fn marks_follow_edits_and_jump() {
        // exact and line jumps, and `` back
        assert_eq!(n("one\ntwo\nth|ree", "magg`a"), "one\ntwo\nth|ree");
        assert_eq!(n("x\n  th|ree", "magg'a"), "x\n  |three");
        assert_eq!(n("a|b\ncd\nef", "G``"), "a|b\ncd\nef");
        assert_eq!(n("a|b\ncd\nef", "Gggjj''"), "ab\ncd\n|ef");
        // marks move with the text around them
        assert_eq!(n("ab|c\nd", "maggOnew<Esc>`a"), "new\nab|c\nd");
        assert_eq!(n("ab|c\nd", "magg0xx`a"), "|c\nd");
        // an unknown mark fails the key (aborts macros)
        let mut v = Vim::new(Mode::Normal);
        assert_eq!(run(&mut v, "a|b", "`z"), "a|b");
        assert!(v.take_failed());
        assert!(!v.take_failed());
        // `[ `] after a change, `< `> after visual
        assert_eq!(n("|one two", "wcwxx<Esc>0`["), "one |xx");
        assert_eq!(n("|one two three", "wvey0`>"), "one tw|o three");
        assert_eq!(n("|one two three", "wvey0`<"), "one |two three");
    }

    #[test]
    fn visual_block() {
        assert_eq!(n("a|bc\ndef\nghi", "<C-v>jld"), "|a\nd\nghi");
        assert_eq!(n("a|bc\ndef\nghi", "<C-v>jlrx"), "a|xx\ndxx\nghi");
        assert_eq!(n("a|bc\ndef\nghi", "<C-v>jjIX<Esc>"), "a|Xbc\ndXef\ngXhi");
        assert_eq!(n("a|bc\ndef\nghi", "<C-v>jjAX<Esc>"), "a|bXc\ndeXf\nghXi");
        assert_eq!(n("a|bc\nd\nghij", "<C-v>jj$AX<Esc>"), "a|bcX\ndX\nghijX");
        assert_eq!(n("a|bc\ndef", "<C-v>jlcZ<Esc>"), "a|Z\ndZ");
        // short lines are skipped by I and padded by A
        assert_eq!(n("ab|c\nd\nefg", "<C-v>jjIX<Esc>"), "ab|Xc\nd\nefXg");
        assert_eq!(n("ab|c\nd\nefg", "<C-v>jjAX<Esc>"), "ab|cX\nd  X\nefgX");
        // yank, then put as a block
        let mut v = Vim::new(Mode::Normal);
        assert_eq!(run(&mut v, "a|bc\ndef", "<C-v>jly"), "a|bc\ndef");
        assert!(v.regs[&'0'].block && v.regs[&'0'].text == "bc\nef");
        assert_eq!(run(&mut v, "a|bc\ndef", "P"), "a|bcbc\ndefef");
        // o swaps corners, $ extends to the end of each line
        assert_eq!(n("|ab\ncdef", "<C-v>j$d"), "|\n");
        assert_eq!(n("a|b\ncdef", "<C-v>jod"), "|a\ncef");
        // selection ranges for the view
        let mut v = Vim::new(Mode::Normal);
        let mut i = Input {
            text: "abc\ndef".into(),
            cursor: 1,
        };
        for c in ["<C-v>", "j", "l"] {
            for k in crate::keymap::parse(c, &[]).unwrap() {
                v.handle(&mut i, KeyEvent::new(k.code, k.mods));
            }
        }
        assert_eq!(v.mode, Mode::VisualBlock);
        assert_eq!(v.selection_ranges(&i), vec![(1, 3), (5, 7)]);
    }

    #[test]
    fn search_in_the_draft() {
        assert_eq!(n("|foo bar foo", "/bar<CR>"), "foo |bar foo");
        assert_eq!(n("|foo bar foo", "/foo<CR>"), "foo bar |foo");
        assert_eq!(n("|foo bar foo", "/foo<CR>N"), "|foo bar foo");
        assert_eq!(n("|foo bar foo", "/BAR<CR>"), "|foo bar foo");
        assert_eq!(n("foo bar |foo", "?bar<CR>"), "foo |bar foo");
        assert_eq!(n("|Foo foo", "/foo<CR>"), "Foo |foo");
        assert_eq!(n("|Foo foo", "/Foo<CR>n"), "|Foo foo");
        // a miss is a failure with a message; Esc leaves the prompt
        let mut v = Vim::new(Mode::Normal);
        assert_eq!(run(&mut v, "|abc", "/zz<CR>"), "|abc");
        assert!(v.take_failed());
        assert!(v.take_message().unwrap().contains("zz"));
        assert_eq!(run(&mut v, "|abc", "/b<Esc>"), "|abc");
        assert_eq!(v.mode, Mode::Normal);
    }
}
