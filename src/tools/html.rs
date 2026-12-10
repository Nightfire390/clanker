//! Minimal, dependency-free HTML → readable text conversion.

const SKIP: &[&str] = &[
    "script", "style", "noscript", "svg", "template", "head", "iframe",
];
const BLOCK: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "nav",
    "aside",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "table",
    "tr",
    "blockquote",
    "pre",
    "hr",
    "form",
    "figure",
    "figcaption",
    "dl",
    "dt",
    "dd",
    "address",
    "details",
    "summary",
    "body",
    "html",
];

pub fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open_end = start + lower[start..].find('>')? + 1;
    let close = open_end + lower[open_end..].find("</title")?;
    let t = decode_entities(html[open_end..close].trim());
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

pub fn html_to_text(html: &str) -> String {
    // ASCII lowercasing preserves byte offsets, so indices are shared.
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() / 3);
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < html.len() {
        if lower[i..].starts_with("<!--") {
            i = lower[i..].find("-->").map_or(html.len(), |p| i + p + 3);
            continue;
        }
        if bytes[i] == b'<' {
            let next = bytes.get(i + 1).copied().unwrap_or(b' ');
            if next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?' {
                let Some(rel) = html[i..].find('>') else {
                    break;
                };
                let end = i + rel;
                let tag = &lower[i + 1..end];
                let closing = tag.starts_with('/');
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                i = end + 1;
                if !closing && SKIP.contains(&name.as_str()) && !tag.ends_with('/') {
                    let close = format!("</{name}");
                    i = match lower[i..].find(&close) {
                        Some(p) => {
                            let j = i + p;
                            lower[j..].find('>').map_or(html.len(), |q| j + q + 1)
                        }
                        None => html.len(),
                    };
                    continue;
                }
                match name.as_str() {
                    "br" => out.push('\n'),
                    "li" if !closing => out.push_str("\n• "),
                    "td" | "th" => {
                        if !out.ends_with(char::is_whitespace) {
                            out.push(' ');
                        }
                    }
                    n if BLOCK.contains(&n) => out.push('\n'),
                    _ => {}
                }
                continue;
            }
        }
        let clen = html[i..].chars().next().map_or(1, char::len_utf8);
        let next_tag = html[i + clen..]
            .find('<')
            .map_or(html.len(), |p| i + clen + p);
        let chunk = decode_entities(&html[i..next_tag]);
        let mut last_space = out.ends_with(' ') || out.ends_with('\n') || out.is_empty();
        for c in chunk.chars() {
            if c.is_whitespace() {
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            } else {
                out.push(c);
                last_space = false;
            }
        }
        i = next_tag;
    }
    // Normalise lines: trim, and collapse runs of blank lines.
    let mut result = String::with_capacity(out.len());
    let mut blank = 0;
    for line in out.lines() {
        let l = line.trim();
        if l.is_empty() {
            blank += 1;
            if blank == 1 && !result.is_empty() {
                result.push('\n');
            }
        } else {
            blank = 0;
            result.push_str(l);
            result.push('\n');
        }
    }
    result.trim().to_string()
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let semi = rest[..rest.len().min(12)].find(';');
        let decoded = semi.and_then(|semi| {
            let ent = &rest[1..semi];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "mdash" => Some('—'),
                "ndash" => Some('–'),
                "hellip" => Some('…'),
                "copy" => Some('©'),
                "reg" => Some('®'),
                "trade" => Some('™'),
                "lsquo" => Some('‘'),
                "rsquo" => Some('’'),
                "ldquo" => Some('“'),
                "rdquo" => Some('”'),
                "middot" => Some('·'),
                "bull" => Some('•'),
                _ => {
                    let num = ent.strip_prefix('#')?;
                    let code = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => num.parse().ok()?,
                    };
                    char::from_u32(code)
                }
            }?;
            Some((c, semi))
        });
        match decoded {
            Some((c, semi)) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<!DOCTYPE html><html><head><title>Test &amp; Page</title>
<style>body{color:red}</style><script>var x = "<p>not text</p>";</script></head>
<body><h1>Hello&nbsp;World</h1><!-- hidden comment --><p>First   para with <b>bold</b> and
<a href="/x">a link</a>.</p><ul><li>one</li><li>two &#x2713;</li></ul>
<p>1 < 2 &unknown; done</p><table><tr><td>a</td><td>b</td></tr></table></body></html>"#;

    #[test]
    fn converts_page() {
        let t = html_to_text(PAGE);
        assert!(t.contains("Hello World"), "{t}");
        assert!(t.contains("First para with bold and a link."), "{t}");
        assert!(t.contains("• one"));
        assert!(t.contains("• two ✓"));
        assert!(t.contains("1 < 2 &unknown; done"), "{t}");
        assert!(t.contains("a b"));
        assert!(!t.contains("color:red"));
        assert!(!t.contains("not text"));
        assert!(!t.contains("hidden comment"));
        assert!(!t.contains("Test & Page")); // head skipped
    }

    #[test]
    fn title() {
        assert_eq!(extract_title(PAGE).as_deref(), Some("Test & Page"));
        assert_eq!(extract_title("<p>none</p>"), None);
    }

    #[test]
    fn entities() {
        assert_eq!(
            decode_entities("a &lt;b&gt; &#65;&#x42; &amp"),
            "a <b> AB &amp"
        );
    }

    #[test]
    fn unterminated_tags_do_not_panic() {
        let _ = html_to_text("<p>text<script>never closed");
        let _ = html_to_text("<div");
        let _ = html_to_text("é<");
    }
}
