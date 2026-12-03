//! Batch helpers: wildcard expansion, clipboard / text-list link import,
//! and site-grabber page link extraction. Pure functions (unit-tested).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WildcardKind {
    /// Replace `*` with numbers `from..=to`, zero-padded to `width` digits.
    Numbers { from: u64, to: u64, width: usize },
    /// Replace `*` with letters `from..=to` (same case as `from`).
    Letters { from: char, to: char },
}

/// Hard cap so a typo (1..99999999) cannot freeze the UI.
pub const MAX_BATCH_URLS: usize = 10_000;

pub fn expand_wildcard(pattern: &str, kind: WildcardKind) -> Vec<String> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Vec::new();
    }
    if !pattern.contains('*') {
        return vec![pattern.to_string()];
    }
    let fill = |value: &str| pattern.replace('*', value);
    match kind {
        WildcardKind::Numbers { from, to, width } => {
            let step_up = from <= to;
            let count = (from.abs_diff(to) as usize).saturating_add(1).min(MAX_BATCH_URLS);
            (0..count as u64)
                .map(|i| if step_up { from + i } else { from - i })
                .map(|n| fill(&format!("{n:0width$}")))
                .collect()
        }
        WildcardKind::Letters { from, to } => {
            if !from.is_ascii_alphabetic() || !to.is_ascii_alphabetic() {
                return Vec::new();
            }
            let base = if from.is_ascii_uppercase() { b'A' } else { b'a' };
            let a = from.to_ascii_lowercase() as u8 - b'a';
            let b = to.to_ascii_lowercase() as u8 - b'a';
            let seq: Vec<u8> = if a <= b { (a..=b).collect() } else { (b..=a).rev().collect() };
            seq.into_iter()
                .map(|i| fill(&((base + i) as char).to_string()))
                .collect()
        }
    }
}

const LINK_PREFIXES: [&str; 4] = ["https://", "http://", "ftp://", "magnet:?"];

/// Extract every http(s)/ftp/magnet link from free text (clipboard, .txt, IDM `.ef2`).
/// Header lines inside `.ef2` blocks (`referer: …`, `cookie: …`) are skipped.
pub fn parse_links(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let lower = line.trim_start().to_ascii_lowercase();
        if ["referer:", "user-agent:", "cookie:", "cookies:", "username:", "password:"]
            .iter()
            .any(|h| lower.starts_with(h))
        {
            continue;
        }
        let mut rest = line;
        loop {
            let lower_rest = rest.to_ascii_lowercase();
            let Some(start) = LINK_PREFIXES.iter().filter_map(|p| lower_rest.find(p)).min() else {
                break;
            };
            let tail = &rest[start..];
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
                .unwrap_or(tail.len());
            let link = tail[..end].trim_end_matches([',', '.', ';', ')', ']']);
            if link.len() > 8 && !out.iter().any(|l| l == link) {
                out.push(link.to_string());
            }
            rest = &tail[end.max(1)..];
        }
    }
    out
}

/// Collect absolute http(s) links from `href=` / `src=` attributes of an HTML page.
pub fn extract_page_links(base_url: &str, html: &str) -> Vec<String> {
    let Ok(base) = url::Url::parse(base_url) else {
        return Vec::new();
    };
    let lower = html.to_ascii_lowercase();
    let mut out: Vec<String> = Vec::new();
    let mut pos = 0;
    while pos < html.len() {
        let next = ["href=", "src="]
            .iter()
            .filter_map(|a| lower[pos..].find(a).map(|i| (pos + i, a.len())))
            .min();
        let Some((at, alen)) = next else { break };
        let value_start = at + alen;
        pos = value_start;
        let rest = &html[value_start..];
        let value = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
            Some(_) => rest
                .split(|c: char| c.is_whitespace() || c == '>')
                .next()
                .unwrap_or(""),
            None => "",
        };
        let value = value.trim();
        let vl = value.to_ascii_lowercase();
        if value.is_empty()
            || value.starts_with('#')
            || ["javascript:", "mailto:", "data:", "tel:"].iter().any(|p| vl.starts_with(p))
        {
            continue;
        }
        let Ok(mut abs) = base.join(&value.replace("&amp;", "&")) else { continue };
        if !matches!(abs.scheme(), "http" | "https") {
            continue;
        }
        abs.set_fragment(None);
        let s = abs.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Lowercased extension of a URL path (`"mp4"`), or empty.
pub fn url_extension(raw: &str) -> String {
    let path = url::Url::parse(raw)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| raw.split(['?', '#']).next().unwrap_or("").to_string());
    let name = path.rsplit('/').next().unwrap_or("");
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 6 => {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// Site-grabber type filters.
#[derive(Debug, Clone, Default)]
pub struct GrabFilter {
    pub video: bool,
    pub audio: bool,
    pub archives: bool,
    pub images: bool,
    /// Extra comma/space separated extensions (`"pdf, exe"`).
    pub custom: String,
}

pub const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "ts", "webm", "avi", "mov", "m4v", "flv", "wmv"];
pub const AUDIO_EXTS: &[&str] = &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "wma"];
pub const ARCHIVE_EXTS: &[&str] = &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"];
pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg"];

impl GrabFilter {
    /// Short type label for the results table, or `None` when filtered out.
    pub fn classify(&self, link: &str) -> Option<&'static str> {
        let ext = url_extension(link);
        if ext.is_empty() {
            return None;
        }
        let e = ext.as_str();
        if self.video && VIDEO_EXTS.contains(&e) {
            return Some("Video");
        }
        if self.audio && AUDIO_EXTS.contains(&e) {
            return Some("Audio");
        }
        if self.archives && ARCHIVE_EXTS.contains(&e) {
            return Some("Archive");
        }
        if self.images && IMAGE_EXTS.contains(&e) {
            return Some("Image");
        }
        let custom = self
            .custom
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
            .any(|s| !s.is_empty() && s == e);
        custom.then_some("Custom")
    }
}

/// Same registrable host check used by "Stay within same domain".
pub fn same_host(a: &str, b: &str) -> bool {
    let host = |s: &str| {
        url::Url::parse(s)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_ascii_lowercase()))
    };
    matches!((host(a), host(b)), (Some(x), Some(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_numeric_wildcard_zero_pad() {
        let urls = expand_wildcard(
            "https://ex.com/part_*.rar",
            WildcardKind::Numbers { from: 1, to: 3, width: 3 },
        );
        assert_eq!(
            urls,
            vec![
                "https://ex.com/part_001.rar",
                "https://ex.com/part_002.rar",
                "https://ex.com/part_003.rar",
            ]
        );
    }

    #[test]
    fn expand_numeric_reverse_range_and_no_pad() {
        let urls = expand_wildcard("a*b", WildcardKind::Numbers { from: 10, to: 8, width: 0 });
        assert_eq!(urls, vec!["a10b", "a9b", "a8b"]);
    }

    #[test]
    fn expand_letters() {
        let urls = expand_wildcard("x_*.zip", WildcardKind::Letters { from: 'a', to: 'c' });
        assert_eq!(urls, vec!["x_a.zip", "x_b.zip", "x_c.zip"]);
        let upper = expand_wildcard("*", WildcardKind::Letters { from: 'Y', to: 'z' });
        assert_eq!(upper, vec!["Y", "Z"]);
    }

    #[test]
    fn expand_without_star_returns_pattern_once() {
        let urls = expand_wildcard("https://ex.com/f.bin", WildcardKind::Numbers { from: 1, to: 5, width: 1 });
        assert_eq!(urls, vec!["https://ex.com/f.bin"]);
        assert!(expand_wildcard("   ", WildcardKind::Numbers { from: 1, to: 2, width: 1 }).is_empty());
    }

    #[test]
    fn expand_is_capped() {
        let urls = expand_wildcard("*", WildcardKind::Numbers { from: 0, to: 10_000_000, width: 0 });
        assert_eq!(urls.len(), MAX_BATCH_URLS);
    }

    #[test]
    fn parse_links_from_clipboard_text() {
        let text = "see https://a.com/x.zip, and\n\"http://b.org/y.iso\" magnet:?xt=urn:btih:abc&dn=z\n\
                    ftp://c.net/f.bin junk https://a.com/x.zip <https://d.io/q?x=1>";
        assert_eq!(
            parse_links(text),
            vec![
                "https://a.com/x.zip",
                "http://b.org/y.iso",
                "magnet:?xt=urn:btih:abc&dn=z",
                "ftp://c.net/f.bin",
                "https://d.io/q?x=1",
            ]
        );
    }

    #[test]
    fn parse_links_ef2_format() {
        let ef2 = "<\r\nhttps://ex.com/a.zip\r\nreferer: https://ex.com/\r\n>\r\n<\r\nhttps://ex.com/b.zip\r\n>\r\n";
        assert_eq!(parse_links(ef2), vec!["https://ex.com/a.zip", "https://ex.com/b.zip"]);
    }

    #[test]
    fn grab_filter_classifies_by_extension() {
        let f = GrabFilter { video: true, archives: true, custom: "pdf, .EXE".into(), ..Default::default() };
        assert_eq!(f.classify("https://a.com/v/clip.MKV?x=1"), Some("Video"));
        assert_eq!(f.classify("https://a.com/a.7z"), Some("Archive"));
        assert_eq!(f.classify("https://a.com/doc.pdf"), Some("Custom"));
        assert_eq!(f.classify("https://a.com/setup.exe"), Some("Custom"));
        assert_eq!(f.classify("https://a.com/song.mp3"), None);
        assert_eq!(f.classify("https://a.com/page"), None);
        assert!(same_host("https://www.ex.com/a", "http://ex.com/b"));
        assert!(!same_host("https://ex.com/a", "https://cdn.ex.com/b"));
    }

    #[test]
    fn extract_page_links_resolves_relative() {
        let html = r##"<a href="/files/a.mp4">A</a> <a href='b.zip'>B</a>
            <img src="//cdn.ex.com/p.png"> <a href="https://other.org/c.mp3">C</a>
            <a href="#top">top</a> <a href="javascript:void(0)">x</a> <a href="/files/a.mp4">dup</a>"##;
        assert_eq!(
            extract_page_links("https://ex.com/dir/page.html", html),
            vec![
                "https://ex.com/files/a.mp4",
                "https://ex.com/dir/b.zip",
                "https://cdn.ex.com/p.png",
                "https://other.org/c.mp3",
            ]
        );
    }
}
