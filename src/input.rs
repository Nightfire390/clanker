//! Multi-line text input with a byte-indexed cursor (always on a char boundary).

use unicode_width::UnicodeWidthChar;

#[derive(Debug, Default, Clone)]
pub struct Input {
    pub text: String,
    pub cursor: usize,
}

impl Input {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn set(&mut self, s: &str) {
        self.text = s.to_string();
        self.cursor = self.text.len();
    }
    pub fn insert_char(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }
    pub fn insert_str(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }
    fn prev_boundary(&self) -> Option<usize> {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
    }
    fn next_boundary(&self) -> Option<usize> {
        self.text[self.cursor..]
            .chars()
            .next()
            .map(|c| self.cursor + c.len_utf8())
    }
    pub fn backspace(&mut self) {
        if let Some(p) = self.prev_boundary() {
            self.text.replace_range(p..self.cursor, "");
            self.cursor = p;
        }
    }
    pub fn delete(&mut self) {
        if let Some(n) = self.next_boundary() {
            self.text.replace_range(self.cursor..n, "");
        }
    }
    pub fn left(&mut self) {
        if let Some(p) = self.prev_boundary() {
            self.cursor = p;
        }
    }
    pub fn right(&mut self) {
        if let Some(n) = self.next_boundary() {
            self.cursor = n;
        }
    }
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }
    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }
    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }
    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }
    pub fn kill_to_line_start(&mut self) {
        let s = self.line_start();
        self.text.replace_range(s..self.cursor, "");
        self.cursor = s;
    }
    pub fn delete_word_back(&mut self) {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end_matches(|c: char| c.is_whitespace());
        let start = trimmed.rfind(|c: char| c.is_whitespace()).map_or(0, |i| {
            i + trimmed[i..].chars().next().map_or(1, char::len_utf8)
        });
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn line_count(&self) -> usize {
        self.text.split('\n').count()
    }
    /// Move cursor to the previous logical line. Returns false if already on the first.
    pub fn up(&mut self) -> bool {
        let start = self.line_start();
        if start == 0 {
            return false;
        }
        let col = self.text[start..self.cursor].chars().count();
        let prev_end = start - 1;
        let prev_start = self.text[..prev_end].rfind('\n').map_or(0, |i| i + 1);
        self.cursor = advance(&self.text, prev_start, prev_end, col);
        true
    }
    /// Move cursor to the next logical line. Returns false if already on the last.
    pub fn down(&mut self) -> bool {
        let end = self.line_end();
        if end >= self.text.len() {
            return false;
        }
        let col = self.text[self.line_start()..self.cursor].chars().count();
        let next_start = end + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map_or(self.text.len(), |i| next_start + i);
        self.cursor = advance(&self.text, next_start, next_end, col);
        true
    }

    /// Lay out only the lines around the cursor: up to `max_rows` logical
    /// lines before and after it (enough to fill an input `max_rows` high).
    /// Returns rows, the cursor (row, col) within them, and the byte offset
    /// of the first row. Keeps huge drafts cheap to draw.
    pub fn layout_window(
        &self,
        width: usize,
        max_rows: usize,
    ) -> (Vec<String>, (usize, usize), usize) {
        let k = max_rows.max(1);
        let t = &self.text;
        let mut s = t[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        for _ in 0..k {
            if s == 0 {
                break;
            }
            s = t[..s - 1].rfind('\n').map_or(0, |i| i + 1);
        }
        let mut e = self.cursor;
        let mut whole = true;
        for _ in 0..=k {
            match t[e..].find('\n') {
                Some(i) => {
                    e += i + 1;
                    whole = false;
                }
                None => {
                    e = t.len();
                    whole = true;
                    break;
                }
            }
        }
        if !whole {
            e -= 1;
        }
        if s == 0 && e == t.len() {
            let (r, c) = self.layout(width);
            return (r, c, 0);
        }
        let sub = Input {
            text: t[s..e].to_string(),
            cursor: self.cursor - s,
        };
        let (r, c) = sub.layout(width);
        (r, c, s)
    }

    /// Word-wrap the text to `width` columns: a word that does not fit moves
    /// whole to the next row, and only a word wider than `width` is split by
    /// characters. Returns rows and the cursor (row, col).
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let rows = self.visual_rows(width);
        let cursor = self.cursor.min(self.text.len());
        let mut cur = (0, 0);
        for (i, r) in rows.iter().enumerate() {
            if r.start <= cursor && cursor < r.end {
                cur = (i, col_of(&self.text[r.start..cursor]));
                break;
            }
            if cursor == r.end {
                // End of a row: stay on it unless it is full and the text
                // goes on (the next character starts the next row).
                let full = col_of(&self.text[r.start..r.end]) >= width.max(1);
                if cursor < self.text.len() && !r.newline_end && !full {
                    cur = (i, col_of(&self.text[r.start..cursor]));
                } else if cursor < self.text.len() && !r.newline_end {
                    continue;
                } else if full && (!r.newline_end || cursor == self.text.len()) {
                    cur = (i + 1, 0);
                } else {
                    cur = (i, col_of(&self.text[r.start..cursor]));
                }
                break;
            }
        }
        let mut out: Vec<String> = rows
            .iter()
            .map(|r| self.text[r.start..r.end].to_string())
            .collect();
        if cur.0 >= out.len() {
            out.push(String::new());
        }
        (out, cur)
    }

    /// Visual rows of the whole text, as byte ranges.
    fn visual_rows(&self, width: usize) -> Vec<VRow> {
        let width = width.max(1);
        let t = &self.text;
        let mut rows = Vec::new();
        let mut offset = 0;
        for line in t.split('\n') {
            wrap_logical(t, offset, offset + line.len(), width, &mut rows);
            offset += line.len() + 1;
        }
        rows
    }
}

#[derive(Debug, Clone, Copy)]
struct VRow {
    start: usize,
    end: usize,
    /// The row ends at an explicit newline (or the end of the text).
    newline_end: bool,
}

fn col_of(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Wrap the logical line `t[start..end]` into visual rows.
fn wrap_logical(t: &str, start: usize, end: usize, width: usize, rows: &mut Vec<VRow>) {
    let line = &t[start..end];
    let mut row_start = start;
    let mut w = 0usize; // width of the current row so far
    // Start of the word currently being scanned (byte offset), if in a word.
    let mut word_start: Option<usize> = None;
    let mut word_w = 0usize;
    let push = |rows: &mut Vec<VRow>, s: usize, e: usize| {
        rows.push(VRow {
            start: s,
            end: e,
            newline_end: false,
        })
    };
    for (i, ch) in line.char_indices() {
        let at = start + i;
        let cw = ch.width().unwrap_or(0);
        let space = ch == ' ' || ch == '\t';
        if !space && word_start.is_none() {
            word_start = Some(at);
            word_w = 0;
        }
        if space {
            word_start = None;
        }
        if w + cw > width && w > 0 {
            match word_start {
                // Move the whole word down if it started on this row and
                // there is something before it.
                Some(ws) if !space && ws > row_start => {
                    push(rows, row_start, ws);
                    row_start = ws;
                    w = word_w;
                }
                _ => {
                    push(rows, row_start, at);
                    row_start = at;
                    w = 0;
                    if !space {
                        word_start = Some(at);
                        word_w = 0;
                    }
                }
            }
        }
        w += cw;
        if !space {
            word_w += cw;
        }
    }
    rows.push(VRow {
        start: row_start,
        end,
        newline_end: true,
    });
}

fn advance(text: &str, start: usize, end: usize, col: usize) -> usize {
    text[start..end]
        .char_indices()
        .nth(col)
        .map_or(end, |(i, _)| start + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_and_unicode() {
        let mut i = Input::default();
        for c in "héllo".chars() {
            i.insert_char(c);
        }
        i.left();
        i.left();
        i.backspace(); // removes 'l'
        assert_eq!(i.text, "hélo");
        i.home();
        i.delete();
        assert_eq!(i.text, "élo");
        i.end();
        i.insert_str(" wörld");
        i.delete_word_back();
        assert_eq!(i.text, "élo ");
    }

    #[test]
    fn up_down_keep_column() {
        let mut i = Input::default();
        i.set("abcdef\nxy\nlonger line");
        assert!(i.up());
        assert_eq!(&i.text[..i.cursor], "abcdef\nxy");
        assert!(i.up());
        assert_eq!(&i.text[..i.cursor], "ab");
        assert!(!i.up());
        assert!(i.down());
        assert!(i.down());
        assert!(!i.down());
        assert_eq!(i.line_count(), 3);
    }

    #[test]
    fn layout_cursor_positions() {
        let mut i = Input::default();
        i.set("abcd\nef");
        let (rows, cur) = i.layout(3);
        assert_eq!(rows, vec!["abc", "d", "ef"]);
        assert_eq!(cur, (2, 2));
        i.cursor = 3; // before 'd'
        assert_eq!(i.layout(3).1, (1, 0));
        i.set("abc");
        let (rows, cur) = i.layout(3);
        assert_eq!(rows, vec!["abc", ""]);
        assert_eq!(cur, (1, 0));
        i.clear();
        assert_eq!(i.layout(10), (vec![String::new()], (0, 0)));
    }
}

#[cfg(test)]
mod word_wrap_tests {
    use super::*;

    fn lay(text: &str, cursor: usize, width: usize) -> (Vec<String>, (usize, usize)) {
        let i = Input {
            text: text.into(),
            cursor,
        };
        i.layout(width)
    }

    #[test]
    fn word_moves_whole_to_next_row() {
        let t = "hello brave world";
        let (rows, cur) = lay(t, t.len(), 12);
        assert_eq!(rows, vec!["hello brave ", "world"]);
        assert_eq!(cur, (1, 5));
        // Cursor right after the moved word's first letters.
        assert_eq!(lay(t, 12, 12).1, (1, 0)); // at 'w'
        assert_eq!(lay(t, 11, 12).1, (0, 11)); // on the space before it
        assert_eq!(lay(t, 13, 12).1, (1, 1));
    }

    #[test]
    fn typing_past_width_moves_word_and_cursor_follows() {
        let mut i = Input::default();
        for c in "hello brave worl".chars() {
            i.insert_char(c);
        }
        assert_eq!(i.layout(12).0, vec!["hello brave ", "worl"]);
        i.insert_char('d');
        let (rows, cur) = i.layout(12);
        assert_eq!(rows, vec!["hello brave ", "world"]);
        assert_eq!(cur, (1, 5));
    }

    #[test]
    fn trailing_spaces_at_wrap_boundary() {
        let t = "abcde   ";
        let (rows, _) = lay(t, 0, 6);
        assert_eq!(rows.concat(), t);
        assert!(rows.iter().all(|r| col_of(r) <= 6), "{rows:?}");
        let t = "abcd efgh   xy";
        let (rows, _) = lay(t, 0, 7);
        assert_eq!(rows.concat(), t);
        assert!(rows.iter().all(|r| col_of(r) <= 7), "{rows:?}");
    }

    #[test]
    fn empty_lines_and_explicit_newlines() {
        let (rows, cur) = lay("", 0, 5);
        assert_eq!((rows, cur), (vec![String::new()], (0, 0)));
        let (rows, cur) = lay("ab\n\ncd ef", 4, 5);
        assert_eq!(rows, vec!["ab", "", "cd ef"]);
        assert_eq!(cur, (2, 0));
        let (rows, cur) = lay("ab\n", 3, 5);
        assert_eq!(rows, vec!["ab", ""]);
        assert_eq!(cur, (1, 0));
    }

    #[test]
    fn long_unbroken_word_splits_by_character() {
        let t = "see https://example.com/very/long/path now";
        let (rows, _) = lay(t, 0, 10);
        assert_eq!(rows.concat(), t);
        assert!(rows.iter().all(|r| col_of(r) <= 10), "{rows:?}");
        assert_eq!(rows[0], "see ");
        let t = "abcdefghijklmno";
        let (rows, cur) = lay(t, t.len(), 5);
        assert_eq!(rows, vec!["abcde", "fghij", "klmno", ""]);
        assert_eq!(cur, (3, 0));
    }

    #[test]
    fn wide_and_multibyte_characters() {
        let t = "日本 語のテキスト emoji 😀😀 end";
        for width in [4usize, 6, 9, 12] {
            let (rows, _) = lay(t, 0, width);
            assert_eq!(rows.concat(), t);
            for r in &rows {
                assert!(col_of(r) <= width.max(2), "w={width} {rows:?}");
            }
            // Every cursor position maps onto a row and a column inside it.
            for (b, _) in t.char_indices().chain(std::iter::once((t.len(), ' '))) {
                let (rows, (r, c)) = lay(t, b, width);
                assert!(r < rows.len(), "b={b} w={width}");
                assert!(c <= col_of(&rows[r]) + 1, "b={b} w={width} {rows:?} {c}");
            }
        }
        let (rows, _) = lay("héllo wörld", 0, 7);
        assert_eq!(rows, vec!["héllo ", "wörld"]);
    }

    #[test]
    fn cursor_at_every_offset_is_consistent_with_rows() {
        let t = "the quick brown fox jumps over the lazy dog";
        let width = 10;
        let (rows, _) = lay(t, 0, width);
        assert_eq!(rows.concat(), t);
        let mut start = 0;
        let mut spans = vec![];
        for r in &rows {
            spans.push((start, start + r.len()));
            start += r.len();
        }
        for b in 0..=t.len() {
            let (_, (r, c)) = lay(t, b, width);
            let (s, e) = spans[r.min(spans.len() - 1)];
            if r < spans.len() {
                assert!(
                    s <= b && b <= e,
                    "b={b} row={r} span={s}..{e} rows={rows:?}"
                );
                assert_eq!(c, col_of(&t[s..b.max(s)]));
            }
        }
    }

    #[test]
    fn window_matches_full_layout_with_word_wrap() {
        let mut i = Input::default();
        i.set("alpha beta gamma delta\nsecond line with several words here\nthird one");
        for c in 0..=i.text.len() {
            if !i.text.is_char_boundary(c) {
                continue;
            }
            i.cursor = c;
            let (full, fc) = i.layout(11);
            let (win, wc, base) = i.layout_window(11, 3);
            let start = fc.0 - wc.0;
            assert_eq!(&full[start..start + win.len()], &win[..], "cursor {c}");
            assert_eq!(fc.1, wc.1);
            assert!(base <= c);
        }
    }
}
