//! Word wrapping by display width (unicode-aware), used for exact scroll math.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn tokens(s: &str) -> Vec<&str> {
    let mut v = Vec::new();
    let mut start = 0;
    let mut prev: Option<bool> = None;
    for (i, c) in s.char_indices() {
        let ws = c.is_whitespace();
        if let Some(p) = prev {
            if p != ws {
                v.push(&s[start..i]);
                start = i;
            }
        }
        prev = Some(ws);
    }
    if start < s.len() {
        v.push(&s[start..]);
    }
    v
}

/// Wrap a single logical line (no '\n') to `width` columns.
/// Leading indentation is kept; words longer than the width are hard-split.
pub fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let line = line.replace('\t', "    ");
    let line = line.trim_end_matches('\r');
    if line.width() <= width {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let mut first = true;
    for tok in tokens(line) {
        let tw = tok.width();
        if tok.starts_with(char::is_whitespace) {
            if cur_w == 0 && !first {
                continue; // drop whitespace at the start of wrapped rows
            }
            if cur_w + tw <= width {
                cur.push_str(tok);
                cur_w += tw;
            } else {
                out.push(cur.trim_end().to_string());
                cur.clear();
                cur_w = 0;
            }
            first = false;
            continue;
        }
        first = false;
        if cur_w + tw <= width {
            cur.push_str(tok);
            cur_w += tw;
            continue;
        }
        if cur_w > 0 {
            out.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0;
        }
        if tw <= width {
            cur.push_str(tok);
            cur_w = tw;
        } else {
            for ch in tok.chars() {
                let cw = ch.width().unwrap_or(0);
                if cur_w + cw > width && cur_w > 0 {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                cur.push(ch);
                cur_w += cw;
            }
        }
    }
    if !cur.is_empty() || out.is_empty() {
        out.push(cur.trim_end().to_string());
    }
    out
}

/// `wrap_line`, plus for each row whether it continues the previous row
/// after a space that wrapping removed (for rejoining wrapped text).
pub fn wrap_line_joined(line: &str, width: usize) -> Vec<(String, bool)> {
    let rows = wrap_line(line, width);
    let src: Vec<char> = line.replace('\t', "    ").chars().collect();
    let mut at = 0usize;
    let mut out = Vec::with_capacity(rows.len());
    for (i, row) in rows.into_iter().enumerate() {
        let mut space = false;
        if i > 0 {
            while at < src.len() && src[at].is_whitespace() {
                at += 1;
                space = true;
            }
        }
        at += row.chars().count();
        out.push((row, space));
    }
    out
}

/// Wrap multi-line text.
#[cfg_attr(not(test), allow(dead_code))]
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    text.split('\n').flat_map(|l| wrap_line(l, width)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_line_untouched() {
        assert_eq!(wrap_line("hello world", 20), vec!["hello world"]);
    }

    #[test]
    fn wraps_on_words() {
        assert_eq!(
            wrap_line("the quick brown fox jumps", 10),
            vec!["the quick", "brown fox", "jumps"]
        );
    }

    #[test]
    fn hard_splits_long_words() {
        assert_eq!(wrap_line("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn keeps_indent_and_counts_wide_chars() {
        assert_eq!(wrap_line("    code here", 8), vec!["    code", "here"]);
        // CJK chars are 2 columns wide.
        assert_eq!(
            wrap_line("日本語テキスト", 6),
            vec!["日本語", "テキス", "ト"]
        );
    }

    #[test]
    fn every_row_fits() {
        let text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore";
        for w in 1..40 {
            for row in wrap_text(text, w) {
                assert!(row.width() <= w, "row {row:?} exceeds {w}");
            }
        }
    }

    #[test]
    fn joined_rows_know_their_spaces() {
        let v = wrap_line_joined("the quick brown abcdefghij", 5);
        assert_eq!(
            v,
            vec![
                ("the".to_string(), false),
                ("quick".into(), true),
                ("brown".into(), true),
                ("abcde".into(), true),
                ("fghij".into(), false),
            ]
        );
    }

    #[test]
    fn multiline_and_empty() {
        assert_eq!(wrap_text("a\n\nb", 10), vec!["a", "", "b"]);
        assert_eq!(wrap_text("", 10), vec![""]);
    }
}
