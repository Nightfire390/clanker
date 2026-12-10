//! Vim-style key notation (`<C-d>`, `<leader>ff`, `gT`) and multi-key mapping
//! resolution with a timeout, as in Vim's `timeoutlen`.
//!
//! Resolution rules (Vim's): keys accumulate while they are a strict prefix of
//! some mapping. A complete match that is not also a prefix fires at once; an
//! ambiguous one (`g` mapped and `gt` mapped) fires when the timeout expires or
//! the next key rules the longer one out. When nothing matches, the longest
//! mapped prefix fires and the rest is re-resolved; unmapped keys fall through
//! to the editor one at a time.

use crate::keys::{KeyBinding, normalize};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::{Duration, Instant};

/// Editor modes a mapping applies to. `e` is the standard (non-vim) editor;
/// `n`, `i`, `v`, `c` are Vim's normal, insert, visual and command-line modes.
/// `*` in the API expands to all of them.
pub const MODES: &[(char, &str)] = &[
    ('e', "standard editor"),
    ('n', "vim normal"),
    ('i', "vim insert"),
    ('v', "vim visual"),
    ('c', "vim command-line"),
    ('t', "transcript"),
    ('T', "transcript visual"),
    ('p', "custom pane (any; \"pane:<mode>\" for one)"),
];

/// Long mode names accepted by `h.api.keymap.set` besides the letters.
pub const MODE_NAMES: &[(&str, char)] = &[
    ("standard", 'e'),
    ("normal", 'n'),
    ("insert", 'i'),
    ("visual", 'v'),
    ("cmdline", 'c'),
    ("transcript", 't'),
    ("transcript_visual", 'T'),
    ("pane", 'p'),
];

fn key_name(name: &str) -> Option<KeyCode> {
    let l = name.to_ascii_lowercase();
    Some(match l.as_str() {
        "cr" | "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "bs" | "backspace" => KeyCode::Backspace,
        "del" | "delete" => KeyCode::Delete,
        "ins" | "insert" => KeyCode::Insert,
        "space" => KeyCode::Char(' '),
        "lt" => KeyCode::Char('<'),
        "gt" => KeyCode::Char('>'),
        "bar" => KeyCode::Char('|'),
        "bslash" => KeyCode::Char('\\'),
        "minus" => KeyCode::Char('-'),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        _ if l.len() > 1 && l.starts_with('f') => {
            let n: u8 = l[1..].parse().ok()?;
            if !(1..=24).contains(&n) {
                return None;
            }
            KeyCode::F(n)
        }
        _ if name.chars().count() == 1 => KeyCode::Char(name.chars().next()?),
        _ => return None,
    })
}

/// Parse one `<...>` body such as `C-d`, `S-Tab`, `A-x`, `CR`.
fn parse_special(body: &str) -> Option<KeyBinding> {
    let mut mods = KeyModifiers::NONE;
    let mut rest = body;
    loop {
        let b = rest.as_bytes();
        if b.len() > 2 && b[1] == b'-' {
            match b[0].to_ascii_lowercase() {
                b'c' => mods |= KeyModifiers::CONTROL,
                b's' => mods |= KeyModifiers::SHIFT,
                b'a' | b'm' => mods |= KeyModifiers::ALT,
                _ => return None,
            }
            rest = &rest[2..];
        } else {
            break;
        }
    }
    let mut code = key_name(rest)?;
    if let KeyCode::Char(c) = code {
        // <C-D> means the same as <C-d> (as in Vim); <S-a> is "A".
        if mods.contains(KeyModifiers::CONTROL) || mods.contains(KeyModifiers::ALT) {
            code = KeyCode::Char(c.to_ascii_lowercase());
        }
    }
    let (code, mods) = normalize(code, mods);
    Some(KeyBinding { code, mods })
}

/// Parse a left- or right-hand side in Vim notation. `leader` replaces
/// `<leader>` / `<Leader>`.
pub fn parse(s: &str, leader: &[KeyBinding]) -> Result<Vec<KeyBinding>, String> {
    let mut out = vec![];
    let mut i = 0;
    let chars: Vec<char> = s.chars().collect();
    while i < chars.len() {
        let c = chars[i];
        if c == '<' {
            if let Some(j) = chars[i + 1..].iter().position(|&x| x == '>') {
                let body: String = chars[i + 1..i + 1 + j].iter().collect();
                if body.eq_ignore_ascii_case("leader") {
                    out.extend_from_slice(leader);
                    i += j + 2;
                    continue;
                }
                if let Some(k) = parse_special(&body) {
                    out.push(k);
                    i += j + 2;
                    continue;
                }
                if body.len() > 1 {
                    return Err(format!("unknown key <{body}> in '{s}'"));
                }
            }
        }
        let (code, mods) = normalize(KeyCode::Char(c), KeyModifiers::NONE);
        out.push(KeyBinding { code, mods });
        i += 1;
    }
    if out.is_empty() {
        return Err("empty key sequence".into());
    }
    Ok(out)
}

/// Canonical Vim notation for one key.
pub fn notation1(k: &KeyBinding) -> String {
    let mut m = String::new();
    if k.mods.contains(KeyModifiers::CONTROL) {
        m.push_str("C-");
    }
    if k.mods.contains(KeyModifiers::ALT) {
        m.push_str("A-");
    }
    let shift = k.mods.contains(KeyModifiers::SHIFT);
    let name = match k.code {
        KeyCode::Char(c) if c.is_ascii_alphabetic() && shift && m.is_empty() => {
            return c.to_ascii_uppercase().to_string();
        }
        KeyCode::Char(c) if shift && c.is_ascii_alphabetic() => {
            m.push_str("S-");
            c.to_string()
        }
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char('<') => "lt".into(),
        KeyCode::Char(c) if m.is_empty() && !shift => return c.to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "CR".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::Backspace => "BS".into(),
        KeyCode::Delete => "Del".into(),
        KeyCode::Insert => "Insert".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::F(n) => format!("F{n}"),
        other => format!("{other:?}"),
    };
    if shift && !matches!(k.code, KeyCode::Char(c) if c.is_ascii_alphabetic()) {
        m.push_str("S-");
    }
    format!("<{m}{name}>")
}

pub fn notation(keys: &[KeyBinding]) -> String {
    keys.iter().map(notation1).collect()
}

/// Compact display for hints: the leader shown as `␣` when it is Space.
pub fn display(keys: &[KeyBinding]) -> String {
    let n = keys.len();
    keys.iter()
        .map(|k| {
            if k.code == KeyCode::Char(' ') && k.mods.is_empty() && n > 1 {
                "␣".to_string()
            } else if let (KeyCode::Char(c), true) =
                (k.code, (k.mods - KeyModifiers::SHIFT).is_empty())
            {
                // Plain characters as typed (`i`, `Y`), not "I".
                c.to_string()
            } else if n == 1 {
                k.short()
            } else {
                notation1(k)
            }
        })
        .collect()
}

/// What a resolved key does.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The mapping at this index (into the slice given to `feed`/`tick`) fired.
    Mapped(usize),
    /// An unmapped key, for the editor.
    Key(KeyEvent),
}

#[derive(Debug, Default)]
pub struct Resolver {
    pending: Vec<KeyEvent>,
    since: Option<Instant>,
}

fn prefix_matches(lhs: &[KeyBinding], keys: &[KeyEvent]) -> bool {
    lhs.len() >= keys.len() && keys.iter().zip(lhs).all(|(e, b)| b.matches(e))
}

impl Resolver {
    pub fn pending(&self) -> &[KeyEvent] {
        &self.pending
    }

    /// When the pending keys started waiting for more (which-key delay).
    pub fn since(&self) -> Option<Instant> {
        self.since
    }

    pub fn clear(&mut self) {
        self.pending.clear();
        self.since = None;
    }

    pub fn feed(&mut self, maps: &[&[KeyBinding]], k: KeyEvent, now: Instant) -> Vec<Step> {
        self.pending.push(k);
        self.resolve(maps, now, false)
    }

    /// Call periodically: fires an ambiguous or partial sequence after `timeout`.
    pub fn tick(&mut self, maps: &[&[KeyBinding]], now: Instant, timeout: Duration) -> Vec<Step> {
        match self.since {
            Some(t) if !self.pending.is_empty() && now.duration_since(t) >= timeout => {
                self.resolve(maps, now, true)
            }
            _ => vec![],
        }
    }

    /// Mappings that could still complete the pending keys: (index, keys left).
    pub fn continuations(&self, maps: &[&[KeyBinding]]) -> Vec<(usize, Vec<KeyBinding>)> {
        if self.pending.is_empty() {
            return vec![];
        }
        maps.iter()
            .enumerate()
            .filter(|(_, m)| m.len() > self.pending.len() && prefix_matches(m, &self.pending))
            .map(|(i, m)| (i, m[self.pending.len()..].to_vec()))
            .collect()
    }

    fn resolve(&mut self, maps: &[&[KeyBinding]], now: Instant, mut flush: bool) -> Vec<Step> {
        let mut out = vec![];
        while !self.pending.is_empty() {
            let n = self.pending.len();
            let longer = maps
                .iter()
                .any(|m| m.len() > n && prefix_matches(m, &self.pending));
            if longer && !flush {
                self.since = Some(now);
                return out;
            }
            flush = false;
            let hit = (1..=n).rev().find_map(|len| {
                maps.iter()
                    .position(|m| m.len() == len && prefix_matches(m, &self.pending[..len]))
                    .map(|i| (len, i))
            });
            match hit {
                Some((len, i)) => {
                    out.push(Step::Mapped(i));
                    self.pending.drain(..len);
                }
                None => out.push(Step::Key(self.pending.remove(0))),
            }
        }
        self.since = None;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Vec<KeyBinding> {
        parse(s, &parse("<Space>", &[]).unwrap()).unwrap()
    }
    fn ev(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn notation_round_trips() {
        for s in [
            "<C-d>",
            "gt",
            "gT",
            "<leader>ff",
            "<Esc>",
            "<CR>",
            "<Tab>",
            "<S-Tab>",
            "<A-x>",
            "<F5>",
            "<C-w>w",
            "dd",
            "<lt>",
            "<Space>",
        ] {
            let k = p(s);
            let back = notation(&k);
            assert_eq!(p(&back), k, "{s} -> {back}");
        }
        assert_eq!(notation(&p("<leader>ff")), "<Space>ff");
        assert_eq!(notation(&p("<c-D>")), "<C-d>");
        assert_eq!(notation(&p("<S-a>")), "A");
        assert_eq!(notation(&p("<s-tab>")), "<S-Tab>");
        assert_eq!(notation(&p("<C-S-k>")), "<C-S-k>");
        assert_eq!(notation(&p("<Bslash>")), "\\");
        assert_eq!(p("<").len(), 1);
        assert_eq!(p("a<b").len(), 3);
        assert!(parse("<Banana>", &[]).is_err());
        assert!(parse("<F99>", &[]).is_err());
        assert!(parse("<X-a>", &[]).is_err());
        assert!(parse("", &[]).is_err());
        // An uppercase letter matches with or without the SHIFT flag.
        assert!(p("G")[0].matches(&KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT)));
        assert!(p("G")[0].matches(&KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE)));
        assert_eq!(display(&p("<leader>t")), "␣t");
        assert_eq!(display(&p("<C-p>")), "^P");
    }

    #[test]
    fn sequences_timeouts_and_ambiguity() {
        let gt = p("gt");
        let g_ = p("g");
        let lf = p("<leader>ff");
        let maps: Vec<&[KeyBinding]> = vec![&gt, &lf];
        let t0 = Instant::now();
        let to = Duration::from_millis(1000);
        let mut r = Resolver::default();
        // gt: waits after g, fires on t.
        assert!(r.feed(&maps, ev('g'), t0).is_empty());
        assert_eq!(r.continuations(&maps).len(), 1);
        assert_eq!(r.feed(&maps, ev('t'), t0), vec![Step::Mapped(0)]);
        // gx: no mapping -> both keys fall through, in order.
        r.feed(&maps, ev('g'), t0);
        assert_eq!(
            r.feed(&maps, ev('x'), t0),
            vec![Step::Key(ev('g')), Step::Key(ev('x'))]
        );
        // g then timeout: g falls through.
        r.feed(&maps, ev('g'), t0);
        assert!(
            r.tick(&maps, t0 + Duration::from_millis(500), to)
                .is_empty()
        );
        assert_eq!(r.tick(&maps, t0 + to, to), vec![Step::Key(ev('g'))]);
        // Ambiguous: g and gt both mapped. g alone fires on timeout...
        let maps2: Vec<&[KeyBinding]> = vec![&gt, &g_];
        r.feed(&maps2, ev('g'), t0);
        assert_eq!(r.tick(&maps2, t0 + to, to), vec![Step::Mapped(1)]);
        // ...or as soon as the next key rules gt out (and that key is re-resolved).
        r.feed(&maps2, ev('g'), t0);
        assert_eq!(
            r.feed(&maps2, ev('x'), t0),
            vec![Step::Mapped(1), Step::Key(ev('x'))]
        );
        r.feed(&maps2, ev('g'), t0);
        assert_eq!(r.feed(&maps2, ev('g'), t0), vec![Step::Mapped(1)]);
        assert_eq!(r.pending().len(), 1, "second g waits for a possible t");
        assert_eq!(r.feed(&maps2, ev('t'), t0), vec![Step::Mapped(0)]);
        // Leader sequences: <Space>f waits, <Space>ff fires.
        r.feed(&maps, ev(' '), t0);
        assert!(r.feed(&maps, ev('f'), t0).is_empty());
        assert_eq!(r.feed(&maps, ev('f'), t0), vec![Step::Mapped(1)]);
        // Partial leader sequence then timeout: all keys fall through.
        r.feed(&maps, ev(' '), t0);
        r.feed(&maps, ev('f'), t0);
        assert_eq!(
            r.tick(&maps, t0 + to, to),
            vec![Step::Key(ev(' ')), Step::Key(ev('f'))]
        );
    }
}
