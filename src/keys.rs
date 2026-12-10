//! Keybinding strings ("ctrl+p", "alt+enter", "f5") for `h.api.ui.keymap`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyBinding {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

const RELEVANT: KeyModifiers = KeyModifiers::CONTROL
    .union(KeyModifiers::ALT)
    .union(KeyModifiers::SHIFT);

pub(crate) fn normalize(code: KeyCode, mods: KeyModifiers) -> (KeyCode, KeyModifiers) {
    let mut mods = mods & RELEVANT;
    let code = match code {
        KeyCode::Char(c) if c.is_ascii_uppercase() => {
            mods |= KeyModifiers::SHIFT;
            KeyCode::Char(c.to_ascii_lowercase())
        }
        KeyCode::BackTab => {
            mods |= KeyModifiers::SHIFT;
            KeyCode::Tab
        }
        c => c,
    };
    (code, mods)
}

impl KeyBinding {
    pub fn matches(&self, k: &KeyEvent) -> bool {
        let (code, mut mods) = normalize(k.code, k.modifiers);
        // Shifted symbols ("?", "!") arrive with SHIFT on some terminals only.
        if let KeyCode::Char(c) = code {
            if !c.is_ascii_alphabetic() && !self.mods.contains(KeyModifiers::SHIFT) {
                mods.remove(KeyModifiers::SHIFT);
            }
        }
        code == self.code && mods == self.mods
    }

    pub fn display(&self) -> String {
        let mut s = String::new();
        if self.mods.contains(KeyModifiers::CONTROL) {
            s.push_str("Ctrl+");
        }
        if self.mods.contains(KeyModifiers::ALT) {
            s.push_str("Alt+");
        }
        if self.mods.contains(KeyModifiers::SHIFT) {
            s.push_str("Shift+");
        }
        s.push_str(&match self.code {
            KeyCode::Char(' ') => "Space".to_string(),
            KeyCode::Char(c) => c.to_ascii_uppercase().to_string(),
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Enter => "Enter".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::Backspace => "Backspace".into(),
            KeyCode::Delete => "Del".into(),
            KeyCode::Insert => "Ins".into(),
            KeyCode::Home => "Home".into(),
            KeyCode::End => "End".into(),
            KeyCode::PageUp => "PgUp".into(),
            KeyCode::PageDown => "PgDn".into(),
            KeyCode::Up => "↑".into(),
            KeyCode::Down => "↓".into(),
            KeyCode::Left => "←".into(),
            KeyCode::Right => "→".into(),
            KeyCode::Esc => "Esc".into(),
            other => format!("{other:?}"),
        });
        s
    }

    /// Compact form for the footer: "^P", "F1", "M-x".
    pub fn short(&self) -> String {
        let d = self.display();
        if self.mods == KeyModifiers::CONTROL {
            d.replacen("Ctrl+", "^", 1)
        } else if self.mods == KeyModifiers::ALT {
            d.replacen("Alt+", "M-", 1)
        } else {
            d
        }
    }
}

pub fn parse_key(s: &str) -> Result<KeyBinding, String> {
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        return Err("empty key".into());
    }
    // "ctrl++" style: a trailing '+' is the key itself.
    let (mods_part, key_part) = if t == "+" {
        ("", "+")
    } else if let Some(stripped) = t.strip_suffix("++") {
        (stripped, "+")
    } else {
        match t.rsplit_once('+') {
            Some((m, k)) => (m, k),
            None => ("", t.as_str()),
        }
    };
    let mut mods = KeyModifiers::NONE;
    for m in mods_part.split('+').filter(|m| !m.is_empty()) {
        mods |= match m {
            "ctrl" | "control" | "c" => KeyModifiers::CONTROL,
            "alt" | "meta" | "option" | "m" | "a" => KeyModifiers::ALT,
            "shift" | "s" => KeyModifiers::SHIFT,
            other => return Err(format!("unknown modifier '{other}' in '{s}'")),
        };
    }
    let code = match key_part {
        "enter" | "return" | "cr" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "backspace" | "bs" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "insert" | "ins" => KeyCode::Insert,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "pgup" => KeyCode::PageUp,
        "pagedown" | "pgdn" => KeyCode::PageDown,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "esc" | "escape" => KeyCode::Esc,
        k if k.len() > 1 && k.starts_with('f') && k[1..].parse::<u8>().is_ok() => {
            let n: u8 = k[1..].parse().unwrap_or(0);
            if !(1..=24).contains(&n) {
                return Err(format!("no such function key '{k}'"));
            }
            KeyCode::F(n)
        }
        k if k.chars().count() == 1 => KeyCode::Char(k.chars().next().unwrap_or(' ')),
        other => return Err(format!("unknown key '{other}' in '{s}'")),
    };
    let (code, mods) = normalize(code, mods);
    Ok(KeyBinding { code, mods })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn parse_and_match() {
        let b = parse_key("Ctrl+P").unwrap();
        assert!(b.matches(&ev(KeyCode::Char('p'), KeyModifiers::CONTROL)));
        assert!(!b.matches(&ev(KeyCode::Char('p'), KeyModifiers::NONE)));
        assert_eq!(b.display(), "Ctrl+P");
        assert_eq!(b.short(), "^P");
        let b = parse_key("ctrl+shift+k").unwrap();
        assert!(b.matches(&ev(
            KeyCode::Char('K'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        assert!(b.matches(&ev(KeyCode::Char('K'), KeyModifiers::CONTROL)));
        assert!(
            parse_key("f5")
                .unwrap()
                .matches(&ev(KeyCode::F(5), KeyModifiers::NONE))
        );
        assert_eq!(parse_key("alt+enter").unwrap().display(), "Alt+Enter");
        assert!(
            parse_key("?")
                .unwrap()
                .matches(&ev(KeyCode::Char('?'), KeyModifiers::SHIFT))
        );
        assert_eq!(parse_key("ctrl++").unwrap().code, KeyCode::Char('+'));
        assert!(parse_key("hyper+x").is_err());
        assert!(parse_key("f99").is_err());
        assert!(parse_key("ctrl+banana").is_err());
    }
}
