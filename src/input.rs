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

    /// Char-wrap the text to `width` columns. Returns rows and the cursor (row, col).
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows: Vec<String> = Vec::new();
        let mut cur = (0, 0);
        let mut offset = 0;
        for line in self.text.split('\n') {
            let mut row = String::new();
            let mut w = 0;
            let mut pos = offset;
            for ch in line.chars() {
                let cw = ch.width().unwrap_or(0);
                if w + cw > width && w > 0 {
                    rows.push(std::mem::take(&mut row));
                    w = 0;
                }
                if pos == self.cursor {
                    cur = (rows.len(), w);
                }
                row.push(ch);
                w += cw;
                pos += ch.len_utf8();
            }
            let mut extra = false;
            if pos == self.cursor {
                if w >= width {
                    cur = (rows.len() + 1, 0);
                    extra = true;
                } else {
                    cur = (rows.len(), w);
                }
            }
            rows.push(row);
            if extra {
                rows.push(String::new());
            }
            offset = pos + 1;
        }
        (rows, cur)
    }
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
