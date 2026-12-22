//! UI glyphs and the ASCII glyph mode (`h.api.ui.set_option("glyphs", "ascii")`).
//!
//! In ASCII mode the frame is drawn as usual and then every cell holding one
//! of the UI's symbols (box drawing, spinners, markers, arrows) is replaced
//! with an ASCII stand-in, so built-in and config-supplied glyphs alike
//! degrade on terminals or fonts without them.

use ratatui::buffer::Buffer;

/// Named glyphs for configs (`h.api.ui.glyphs()`): name, unicode, ascii.
pub const GLYPHS: &[(&str, &str, &str)] = &[
    ("running", "⟳", "~"),
    ("idle", "●", "*"),
    ("stopped", "○", "o"),
    ("schedule", "⏰", "@"),
    ("attachment", "▤", "#"),
    ("prompt", "›", ">"),
    ("bar", "▍", "|"),
    ("bullet", "•", "*"),
    ("separator", "·", "-"),
    ("ellipsis", "…", "..."),
    ("check", "✓", "v"),
    ("cross", "✖", "x"),
    ("arrow", "→", "->"),
    ("up", "↑", "^"),
    ("down", "↓", "v"),
    ("tool", "⚙", "*"),
    ("selected", "▸", ">"),
    ("gauge_full", "█", "#"),
    ("gauge_empty", "░", "."),
];

/// The ASCII stand-in for a symbol, if it is a UI glyph.
pub fn ascii_for(sym: &str, spin: usize) -> Option<&'static str> {
    let mut it = sym.chars();
    let c = it.next()?;
    if c.is_ascii() {
        return None;
    }
    let cp = c as u32;
    if (0x2800..=0x28ff).contains(&cp) {
        return Some(["|", "/", "-", "\\"][spin % 4]);
    }
    Some(match c {
        '─' | '━' | '═' | '┄' | '┈' | '╌' | '-' => "-",
        '│' | '┃' | '║' | '┆' | '┊' | '╎' => "|",
        '\u{2500}'..='\u{257f}' => "+",
        '▏' | '▎' | '▍' | '▌' | '▋' | '▊' | '▉' | '▐' | '▕' => "|",
        '█' | '▓' | '▒' | '▤' | '▦' | '■' => "#",
        '░' => ".",
        '▀' | '▔' => "^",
        '▄' | '▁' | '▂' | '▃' => "_",
        '◆' => "*",
        '●' | '•' | '⚙' | '★' | '✱' => "*",
        '○' | '◦' => "o",
        '·' | '⋅' | '…' | '⋯' => ".",
        '›' | '→' | '↳' | '▸' | '▶' | '»' | '⟶' => ">",
        '‹' | '←' | '◂' | '◀' | '«' => "<",
        '↑' | '▲' | '▴' => "^",
        '↓' | '▼' | '▾' => "v",
        '⟳' | '↻' | '↺' => "~",
        '⏰' => "@",
        '⏹' | '◼' => "#",
        '✖' | '✗' | '✘' | '×' => "x",
        '✓' | '✔' => "v",
        '“' | '”' => "\"",
        '‘' | '’' => "'",
        '—' | '–' => "-",
        _ => return None,
    })
}

/// Replace UI glyphs in a drawn frame with ASCII.
pub fn asciify(buf: &mut Buffer, spin: usize) {
    for cell in buf.content.iter_mut() {
        if let Some(a) = ascii_for(cell.symbol(), spin) {
            if a.len() == 1 {
                cell.set_symbol(a);
            } else {
                cell.set_symbol(&a[..1]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_glyphs() {
        assert_eq!(ascii_for("╭", 0), Some("+"));
        assert_eq!(ascii_for("─", 0), Some("-"));
        assert_eq!(ascii_for("⠋", 1), Some("/"));
        assert_eq!(ascii_for("●", 0), Some("*"));
        assert_eq!(ascii_for("a", 0), None);
        assert_eq!(ascii_for("é", 0), None);
        for (_, _, a) in GLYPHS {
            assert!(a.is_ascii());
        }
    }
}
