//! Incremental Server-Sent Events parser (byte-oriented, chunk-boundary safe).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct SseParser {
    pending: Vec<u8>,
    data: String,
    has_data: bool,
    event: Option<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw bytes; returns every event completed by this chunk.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.pending.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.pending[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let mut line = &self.pending[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            // Splitting on '\n' never cuts a UTF-8 sequence, so this is lossless for valid input.
            let line = String::from_utf8_lossy(line).into_owned();
            self.process_line(&line, &mut out);
            start = end + 1;
        }
        self.pending.drain(..start);
        out
    }

    /// Flush a trailing event at end-of-stream (servers that omit the final blank line).
    pub fn finish(&mut self) -> Option<SseEvent> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            let line = String::from_utf8_lossy(&rest);
            let line = line.trim_end_matches('\r').to_string();
            self.process_line(&line, &mut out);
        }
        self.process_line("", &mut out);
        out.pop()
    }

    fn process_line(&mut self, line: &str, out: &mut Vec<SseEvent>) {
        if line.is_empty() {
            if self.has_data {
                out.push(SseEvent {
                    event: self.event.take(),
                    data: std::mem::take(&mut self.data),
                });
                self.has_data = false;
            } else {
                self.event = None;
            }
            return;
        }
        if line.starts_with(':') {
            return; // comment / keep-alive
        }
        let (field, value) = match line.find(':') {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(' ').unwrap_or(v))
            }
            None => (line, ""),
        };
        match field {
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            "event" => self.event = Some(value.to_string()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_events() {
        let mut p = SseParser::new();
        let ev = p.push(b"data: hello\n\ndata: world\n\n");
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].data, "hello");
        assert_eq!(ev[1].data, "world");
    }

    #[test]
    fn split_across_chunks_and_crlf() {
        let mut p = SseParser::new();
        assert!(p.push(b"event: message_start\r\nda").is_empty());
        assert!(p.push(b"ta: {\"a\":").is_empty());
        let ev = p.push(b"1}\r\n\r\n");
        assert_eq!(
            ev,
            vec![SseEvent {
                event: Some("message_start".into()),
                data: "{\"a\":1}".into()
            }]
        );
    }

    #[test]
    fn utf8_split_mid_codepoint() {
        let mut p = SseParser::new();
        let bytes = "data: héllo ✓\n\n".as_bytes();
        let (a, b) = bytes.split_at(8); // inside 'é'
        assert!(p.push(a).is_empty());
        let ev = p.push(b);
        assert_eq!(ev[0].data, "héllo ✓");
    }

    #[test]
    fn multiline_data_comments_and_no_space() {
        let mut p = SseParser::new();
        let ev = p.push(b": ping\ndata:a\ndata: b\n\n");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].data, "a\nb");
    }

    #[test]
    fn finish_flushes_unterminated() {
        let mut p = SseParser::new();
        assert!(p.push(b"data: [DONE]").is_empty());
        assert_eq!(p.finish().unwrap().data, "[DONE]");
        assert!(p.finish().is_none());
    }

    #[test]
    fn event_without_data_is_dropped() {
        let mut p = SseParser::new();
        assert!(p.push(b"event: ping\n\n").is_empty());
        let ev = p.push(b"data: x\n\n");
        assert_eq!(ev[0].event, None);
    }
}
