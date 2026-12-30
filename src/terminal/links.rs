//! OSC 8 hyperlink table and URL helpers.

use super::fasthash::FxHashMap as HashMap;

pub const MAX_URI_LEN: usize = 2048;
pub const MAX_LINKS: usize = 4096;

#[derive(Debug, Default)]
pub struct LinkTable {
    /// `(id param, uri)` of every link; link id = index + 1.
    entries: Vec<(String, String)>,
    /// Hash of `(id, uri)` -> link ids sharing it, so lookups never allocate.
    keys: HashMap<u64, Vec<u16>>,
}

fn key_hash(id: &str, uri: &str) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    let mut h = super::fasthash::FxBuild::default().build_hasher();
    id.hash(&mut h);
    uri.hash(&mut h);
    h.finish()
}

pub enum Interned {
    Id(u16),
    /// Table is full: caller must wipe link ids from every cell, then call `clear`.
    Full,
}

impl LinkTable {
    /// Returns the id (>= 1) for a link, creating it if needed.
    pub fn intern(&mut self, id_param: &str, uri: &str) -> Interned {
        let hash = key_hash(id_param, uri);
        if let Some(ids) = self.keys.get(&hash) {
            for &id in ids {
                let (i, u) = &self.entries[id as usize - 1];
                if i == id_param && u == uri {
                    return Interned::Id(id);
                }
            }
        }
        if self.entries.len() >= MAX_LINKS {
            return Interned::Full;
        }
        self.entries.push((id_param.to_string(), uri.to_string()));
        let id = self.entries.len() as u16; // 1-based
        self.keys.entry(hash).or_default().push(id);
        Interned::Id(id)
    }

    pub fn get(&self, id: u16) -> Option<&str> {
        if id == 0 {
            return None;
        }
        self.entries.get(id as usize - 1).map(|(_, u)| u.as_str())
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.keys.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Parses the OSC 8 `params` field ("id=foo:bar=baz") and returns the `id` value, if any.
pub fn parse_id_param(params: &str) -> &str {
    params
        .split(':')
        .find_map(|kv| kv.strip_prefix("id="))
        .unwrap_or("")
}

/// Only schemes that are safe to hand to the desktop's URL opener.
pub fn is_safe_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.len() > MAX_URI_LEN || uri.chars().any(|c| c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "mailto" | "ftp" | "file"
    )
}

/// Finds an `http(s)://` URL covering char index `at` in `line` (for plain-text URL detection).
/// Returns the half-open char range of the URL.
pub fn url_at(line: &[char], at: usize) -> Option<(usize, usize)> {
    if at >= line.len() {
        return None;
    }
    let is_url_char = |c: char| {
        !c.is_whitespace()
            && !c.is_control()
            && !matches!(c, '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^')
    };
    if !is_url_char(line[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && is_url_char(line[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < line.len() && is_url_char(line[end]) {
        end += 1;
    }
    // Locate a scheme inside [start, end) that precedes `at`.
    let text: String = line[start..end].iter().collect();
    let lower = text.to_ascii_lowercase();
    let mut best: Option<usize> = None;
    for scheme in ["https://", "http://"] {
        let mut from = 0;
        while let Some(p) = lower[from..].find(scheme) {
            let idx = from + p;
            // Convert byte offset to char offset (lower may differ in bytes only for non-ASCII).
            let char_idx = text[..idx].chars().count();
            if start + char_idx <= at {
                best = Some(best.map_or(char_idx, |b| b.max(char_idx)));
            }
            from = idx + scheme.len();
        }
    }
    let s = start + best?;
    let mut e = end;
    // Trim punctuation that usually ends a sentence rather than a URL.
    while e > s {
        let c = line[e - 1];
        if matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | ']' ) {
            e -= 1;
        } else if c == ')' {
            let opens = line[s..e].iter().filter(|&&x| x == '(').count();
            let closes = line[s..e].iter().filter(|&&x| x == ')').count();
            if closes > opens { e -= 1 } else { break }
        } else {
            break;
        }
    }
    let url: String = line[s..e].iter().collect();
    let scheme_len = if url.to_ascii_lowercase().starts_with("https://") { 8 } else { 7 };
    if at < e && e - s > scheme_len {
        Some((s, e))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> { s.chars().collect() }

    #[test]
    fn intern_dedups_and_is_one_based() {
        let mut t = LinkTable::default();
        let Interned::Id(a) = t.intern("", "https://a.example") else { panic!() };
        let Interned::Id(b) = t.intern("", "https://b.example") else { panic!() };
        let Interned::Id(a2) = t.intern("", "https://a.example") else { panic!() };
        assert_eq!((a, b, a2), (1, 2, 1));
        assert_eq!(t.get(1), Some("https://a.example"));
        assert_eq!(t.get(0), None);
        assert_eq!(t.get(99), None);
    }

    #[test]
    fn same_uri_different_id_param_are_distinct() {
        let mut t = LinkTable::default();
        let Interned::Id(a) = t.intern("x", "https://a.example") else { panic!() };
        let Interned::Id(b) = t.intern("y", "https://a.example") else { panic!() };
        assert_ne!(a, b);
    }

    #[test]
    fn table_reports_full() {
        let mut t = LinkTable::default();
        for i in 0..MAX_LINKS {
            assert!(matches!(t.intern("", &format!("https://e/{i}")), Interned::Id(_)));
        }
        assert!(matches!(t.intern("", "https://overflow"), Interned::Full));
        t.clear();
        assert!(matches!(t.intern("", "https://overflow"), Interned::Id(1)));
    }

    #[test]
    fn id_param_parsing() {
        assert_eq!(parse_id_param("id=abc"), "abc");
        assert_eq!(parse_id_param("foo=bar:id=xyz:baz=1"), "xyz");
        assert_eq!(parse_id_param(""), "");
        assert_eq!(parse_id_param("foo=bar"), "");
    }

    #[test]
    fn safe_uri_policy() {
        for ok in ["https://example.com/a?b=c", "http://x.y", "mailto:a@b.c", "FTP://h/f", "file:///tmp/x"] {
            assert!(is_safe_uri(ok), "{ok}");
        }
        for bad in ["javascript:alert(1)", "data:text/html,x", "", "https", "ssh://h", "vscode://x", "https://a\nb", "http:", "x-evil://cmd", "  https://a.b"] {
            assert!(!is_safe_uri(bad), "{bad:?}");
        }
        assert!(!is_safe_uri(&format!("https://{}", "a".repeat(MAX_URI_LEN))));
    }

    #[test]
    fn plain_url_detection() {
        let l = chars("see https://example.com/path?q=1, ok");
        let (s, e) = url_at(&l, 10).unwrap();
        assert_eq!(l[s..e].iter().collect::<String>(), "https://example.com/path?q=1");
        assert!(url_at(&l, 0).is_none());
        assert!(url_at(&l, l.len() - 1).is_none());
        // click on the scheme itself works too
        assert!(url_at(&l, 4).is_some());
    }

    #[test]
    fn plain_url_trims_parens_and_punctuation() {
        let l = chars("(https://a.example/x_(y)).");
        let (s, e) = url_at(&l, 5).unwrap();
        assert_eq!(l[s..e].iter().collect::<String>(), "https://a.example/x_(y)");
        let l = chars("go to http://a.b/c!");
        let (s, e) = url_at(&l, 8).unwrap();
        assert_eq!(l[s..e].iter().collect::<String>(), "http://a.b/c");
    }

    #[test]
    fn plain_url_rejects_non_http_and_bare_scheme() {
        assert!(url_at(&chars("ftp://x.y/z"), 6).is_none());
        assert!(url_at(&chars("https://"), 3).is_none());
        assert!(url_at(&chars("nothing here"), 3).is_none());
        assert!(url_at(&chars(""), 0).is_none());
    }

    #[test]
    fn plain_url_two_urls_on_a_line_pick_the_clicked_one() {
        let l = chars("https://a.example https://b.example");
        let (s, e) = url_at(&l, 22).unwrap();
        assert_eq!(l[s..e].iter().collect::<String>(), "https://b.example");
    }
}
