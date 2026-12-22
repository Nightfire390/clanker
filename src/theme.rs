//! Colour themes: a set of named colour roles, defined in Lua.

use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;
use std::collections::BTreeMap;
use std::str::FromStr;

macro_rules! roles {
    ($($name:ident),* $(,)?) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct Theme {
            pub name: String,
            /// NO_COLOR mode: every role is the terminal default; selection uses reverse video.
            pub mono: bool,
            $(pub $name: Color,)*
        }

        impl Theme {
            /// A role's colour by name.
            pub fn get_role(&self, role: &str) -> Option<Color> {
                match role {
                    $(stringify!($name) => Some(self.$name),)*
                    _ => None,
                }
            }
        }

        pub const ROLES: &[&str] = &[$(stringify!($name)),*];

        impl Theme {
            fn set_role(&mut self, role: &str, c: Color) -> bool {
                match role {
                    $(stringify!($name) => { self.$name = c; true })*
                    _ => false,
                }
            }

            /// Monochrome (NO_COLOR): all roles reset.
            pub fn mono() -> Self {
                Self { name: "mono".into(), mono: true, $($name: Color::Reset,)* }
            }
        }
    };
}

roles!(
    bg,
    fg,
    text_strong,
    muted,
    border,
    border_focus,
    accent,
    accent_fg,
    header_bg,
    header_fg,
    user,
    assistant,
    system,
    tool,
    server_tool,
    error,
    warning,
    success,
    code_fg,
    code_bg,
    inline_code,
    heading,
    quote,
    selection_fg,
    selection_bg,
    status_key,
    status_fg,
    spinner,
    mode_normal,
    mode_insert,
    mode_visual,
    mode_command,
    mode_transcript,
    cursor_line,
    search_match,
    popup_bg,
    title,
    title_focus,
);

impl Default for Theme {
    fn default() -> Self {
        Self::fallback()
    }
}

impl Theme {
    /// Built into the binary so the UI works even if the Lua defaults fail.
    /// Mirrors the `default` theme in defaults/lua/clanker/defaults.lua.
    pub fn fallback() -> Self {
        let rgb = |r, g, b| Color::Rgb(r, g, b);
        Self {
            name: "default".into(),
            mono: false,
            bg: Color::Reset,
            fg: Color::Reset,
            text_strong: Color::White,
            muted: Color::DarkGray,
            border: Color::DarkGray,
            border_focus: Color::Cyan,
            accent: Color::Cyan,
            accent_fg: Color::Black,
            header_bg: rgb(0x1e, 0x1e, 0x28),
            header_fg: Color::White,
            user: Color::Cyan,
            assistant: Color::Green,
            system: Color::DarkGray,
            tool: Color::Magenta,
            server_tool: Color::LightBlue,
            error: Color::Red,
            warning: Color::Yellow,
            success: Color::Green,
            code_fg: rgb(0x8b, 0xd5, 0xca),
            code_bg: rgb(0x1c, 0x21, 0x28),
            inline_code: rgb(0x8b, 0xd5, 0xca),
            heading: Color::White,
            quote: Color::DarkGray,
            selection_fg: Color::Black,
            selection_bg: Color::Cyan,
            status_key: Color::Cyan,
            status_fg: Color::DarkGray,
            spinner: Color::Yellow,
            mode_normal: Color::Cyan,
            mode_insert: Color::Green,
            mode_visual: Color::Magenta,
            mode_command: Color::Blue,
            mode_transcript: rgb(0xd7, 0x87, 0xff),
            cursor_line: rgb(0x26, 0x2b, 0x36),
            search_match: rgb(0xff, 0x87, 0x5f),
            popup_bg: Color::Reset,
            title: Color::DarkGray,
            title_focus: Color::Cyan,
        }
    }

    /// Apply a Lua theme table (role -> colour string) on top of `base`.
    pub fn from_value(name: &str, v: &Value, base: &Theme) -> Result<Theme, String> {
        let Value::Object(m) = v else {
            return Err(format!("theme '{name}' must be a table"));
        };
        let mut t = base.clone();
        t.name = name.to_string();
        t.mono = false;
        for (role, val) in m {
            if role == "extends" || role == "name" {
                continue;
            }
            let s = match val {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err(format!("theme '{name}': {role} must be a colour string")),
            };
            let c = parse_color(&s).map_err(|e| format!("theme '{name}': {role}: {e}"))?;
            if !t.set_role(role, c) {
                return Err(format!(
                    "theme '{name}': unknown role '{role}' (roles: {})",
                    ROLES.join(", ")
                ));
            }
        }
        Ok(t)
    }

    pub fn selection(&self) -> Style {
        if self.mono {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new()
                .fg(self.selection_fg)
                .bg(self.selection_bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    pub fn base(&self) -> Style {
        Style::new().fg(self.fg).bg(self.bg)
    }

    pub fn popup(&self) -> Style {
        Style::new().fg(self.fg).bg(self.popup_bg)
    }
}

/// `#rrggbb`, `#rgb`, a colour name, a 0-255 index, or `reset`/`none`/`default`.
pub fn parse_color(s: &str) -> Result<Color, String> {
    let t = s.trim().to_ascii_lowercase();
    if matches!(t.as_str(), "reset" | "none" | "default" | "") {
        return Ok(Color::Reset);
    }
    if let Some(hex) = t.strip_prefix('#') {
        let full = match hex.len() {
            3 => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
            6 => hex.to_string(),
            _ => return Err(format!("bad hex colour '{s}' (use #rrggbb or #rgb)")),
        };
        let n = u32::from_str_radix(&full, 16).map_err(|_| format!("bad hex colour '{s}'"))?;
        return Ok(Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8));
    }
    let norm: String = t
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    let norm = match norm.as_str() {
        "grey" => "gray".to_string(),
        "darkgrey" => "darkgray".to_string(),
        "lightgrey" => "lightgray".to_string(),
        other => other.to_string(),
    };
    Color::from_str(&norm).map_err(|_| format!("unknown colour '{s}'"))
}

/// Build the theme table from Lua registrations, in order (later wins;
/// `extends = "name"` starts from an earlier theme, otherwise from `default`).
pub fn build(defs: &[(String, Value)]) -> (BTreeMap<String, Theme>, Vec<String>) {
    let mut map: BTreeMap<String, Theme> = BTreeMap::new();
    map.insert("default".into(), Theme::fallback());
    let mut errors = Vec::new();
    for (name, v) in defs {
        let base = match v.get("extends").and_then(Value::as_str) {
            Some(e) => match map.get(e) {
                Some(t) => t.clone(),
                None => {
                    errors.push(format!("theme '{name}': extends unknown theme '{e}'"));
                    continue;
                }
            },
            None => map.get("default").cloned().unwrap_or_default(),
        };
        match Theme::from_value(name, v, &base) {
            Ok(t) => {
                map.insert(name.clone(), t);
            }
            Err(e) => errors.push(e),
        }
    }
    (map, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn colours_parse() {
        assert_eq!(parse_color("#ff8000").unwrap(), Color::Rgb(255, 128, 0));
        assert_eq!(parse_color("#f80").unwrap(), Color::Rgb(255, 136, 0));
        assert_eq!(parse_color("cyan").unwrap(), Color::Cyan);
        assert_eq!(parse_color("Dark Gray").unwrap(), Color::DarkGray);
        assert_eq!(parse_color("dark_grey").unwrap(), Color::DarkGray);
        assert_eq!(parse_color("light-blue").unwrap(), Color::LightBlue);
        assert_eq!(parse_color("42").unwrap(), Color::Indexed(42));
        assert_eq!(parse_color("reset").unwrap(), Color::Reset);
        assert!(parse_color("#12345").is_err());
        assert!(parse_color("blurple").is_err());
    }

    #[test]
    fn themes_build_with_extends_and_errors() {
        let defs = vec![
            (
                "dark".to_string(),
                json!({"accent": "#010203", "code_fg": "green"}),
            ),
            (
                "child".to_string(),
                json!({"extends": "dark", "code_fg": "blue"}),
            ),
            ("typo".to_string(), json!({"acent": "red"})),
            ("badcolor".to_string(), json!({"accent": "nope"})),
            ("orphan".to_string(), json!({"extends": "missing"})),
        ];
        let (map, errs) = build(&defs);
        assert_eq!(map["child"].accent, Color::Rgb(1, 2, 3));
        assert_eq!(map["child"].code_fg, Color::Blue);
        assert_eq!(map["dark"].user, Theme::fallback().user);
        assert_eq!(errs.len(), 3, "{errs:?}");
        assert!(errs[0].contains("unknown role 'acent'"));
        assert!(errs[1].contains("unknown colour"));
        assert!(errs[2].contains("extends unknown"));
        assert!(!map.contains_key("typo"));
    }
}
