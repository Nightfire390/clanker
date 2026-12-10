//! Guarded network primitives behind `h.api.http` (SSRF-checked, size and
//! time capped). There are no built-in model tools any more: `web_search` and
//! `fetch_url` are ordinary Lua domain tools in the default config.

pub mod fetch;
pub mod html;

/// Cut `s` to at most `max` characters, noting the truncation.
pub fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        None => s.to_string(),
        Some((i, _)) => format!("{}\n[… truncated to {max} characters]", &s[..i]),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn truncation_is_char_safe() {
        assert_eq!(super::truncate_chars("héllo", 10), "héllo");
        assert!(super::truncate_chars("héllo", 2).starts_with("hé\n[…"));
    }
}
