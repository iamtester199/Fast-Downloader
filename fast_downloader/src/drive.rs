//! Google Drive URL normalization + virus-scan confirm retry.

pub fn extract_drive_file_id(url: &str) -> Option<String> {
    let host_ok = url.contains("drive.google.com")
        || url.contains("docs.google.com")
        || url.contains("drive.usercontent.google.com");
    if !host_ok {
        return None;
    }

    if let Some(rest) = url.split("/file/d/").nth(1) {
        let id = rest
            .split('/')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("");
        if id.len() >= 20 {
            return Some(id.to_string());
        }
    }
    if let Some(rest) = url.split("/d/").nth(1) {
        let id = rest
            .split('/')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("");
        if id.len() >= 20 && !id.eq_ignore_ascii_case("u") {
            return Some(id.to_string());
        }
    }
    for key in ["id=", "open?id="] {
        if let Some(pos) = url.find(key) {
            let start = pos + key.len();
            let id: String = url[start..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if id.len() >= 20 {
                return Some(id);
            }
        }
    }
    None
}

/// Build a fresh Drive export URL when the browser did not give us a direct link.
pub fn fresh_drive_download_url(file_id: &str) -> String {
    format!(
        "https://drive.usercontent.google.com/download?id={file_id}&export=download&confirm=t"
    )
}

/// Keep the browser's direct download URL (including `uuid` / `at`).
/// Those tokens are what make a large-file download succeed; stripping them returns HTTP 400.
pub fn normalize_download_url(url: &str) -> String {
    if let Some(id) = extract_drive_file_id(url) {
        if url.contains("drive.usercontent.google.com/download")
            || url.contains("export=download")
            || url.contains("drive.google.com/uc?")
        {
            return url.to_string();
        }
        return fresh_drive_download_url(&id);
    }
    url.to_string()
}

pub fn is_google_drive_url(url: &str) -> bool {
    extract_drive_file_id(url).is_some()
        || url.contains("drive.google.com/uc?")
        || url.contains("drive.usercontent.google.com")
}

fn take_token(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
        .collect()
}

fn extract_query_value(html: &str, key: &str) -> Option<String> {
    let mut search_from = 0;
    while let Some(rel) = html[search_from..].find(key) {
        let pos = search_from + rel + key.len();
        let token = take_token(&html[pos..]);
        if !token.is_empty() {
            return Some(token);
        }
        search_from = pos;
    }
    None
}

fn extract_quoted_after(html: &str, marker: &str) -> Option<String> {
    let pos = html.find(marker)? + marker.len();
    let rest = &html[pos..];
    let end = rest
        .find(['"', '\'', ' ', '&', '<', '\n'])
        .unwrap_or(rest.len());
    let token = rest[..end].trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Pull a full download href out of the virus-scan HTML (modern Drive).
pub fn drive_confirm_url_from_html(html: &str, file_id: &str) -> Option<String> {
    // 1) Absolute usercontent download link
    for marker in [
        "https://drive.usercontent.google.com/download?",
        "//drive.usercontent.google.com/download?",
        "https://drive.google.com/uc?export=download",
        "/uc?export=download",
    ] {
        if let Some(idx) = html.find(marker) {
            let slice = &html[idx..];
            let end = slice
                .find(['"', '\'', ' ', '<', '\n'])
                .unwrap_or(slice.len().min(500));
            let mut href = slice[..end].replace("&amp;", "&");
            if href.starts_with("//") {
                href = format!("https:{href}");
            } else if href.starts_with("/uc?") {
                href = format!("https://drive.google.com{href}");
            }
            if href.contains(file_id) || href.contains("export=download") {
                return Some(href);
            }
        }
    }

    // 2) Form fields confirm + uuid
    let confirm = extract_query_value(html, "confirm=")
        .or_else(|| extract_quoted_after(html, "name=\"confirm\" value=\""))
        .or_else(|| extract_quoted_after(html, "name='confirm' value='"));
    let uuid = extract_query_value(html, "uuid=")
        .or_else(|| extract_quoted_after(html, "name=\"uuid\" value=\""))
        .or_else(|| extract_quoted_after(html, "name='uuid' value='"));

    let at = extract_query_value(html, "at=")
        .or_else(|| extract_quoted_after(html, "name=\"at\" value=\""))
        .or_else(|| extract_quoted_after(html, "name='at' value='"));

    if let Some(confirm) = confirm {
        let mut url = format!(
            "https://drive.usercontent.google.com/download?id={file_id}&export=download&confirm={confirm}"
        );
        if let Some(uuid) = uuid {
            url.push_str("&uuid=");
            url.push_str(&uuid);
        }
        if let Some(at) = at {
            url.push_str("&at=");
            url.push_str(&at);
        }
        return Some(url);
    }

    None
}

/// Candidate URLs to try in order when streaming a Drive file.
pub fn drive_url_candidates(original: &str) -> Vec<String> {
    let mut out = Vec::new();
    // Browser intercept URL first — it already passed Drive's confirm page.
    if original.contains("export=download") || original.contains("usercontent") {
        out.push(original.to_string());
    }
    if let Some(id) = extract_drive_file_id(original) {
        let alts = [
            fresh_drive_download_url(&id),
            format!("https://drive.google.com/uc?export=download&id={id}&confirm=t"),
            format!("https://drive.google.com/uc?id={id}&export=download"),
        ];
        for a in alts {
            if !out.iter().any(|x| x == &a) {
                out.push(a);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_file_id_from_share_link() {
        let u = "https://drive.google.com/file/d/1AbCdEfGhIjKlMnOpQrStUvWxYz123456/view?usp=sharing";
        assert_eq!(
            extract_drive_file_id(u).as_deref(),
            Some("1AbCdEfGhIjKlMnOpQrStUvWxYz123456")
        );
        assert!(normalize_download_url(u).contains("usercontent"));
    }

    #[test]
    fn keeps_usercontent_url() {
        let u = "https://drive.usercontent.google.com/download?id=1AbCdEfGhIjKlMnOpQrStUvWxYz123456&export=download&confirm=t";
        assert_eq!(normalize_download_url(u), u);
    }

    #[test]
    fn keeps_browser_confirm_tokens() {
        let u = "https://drive.usercontent.google.com/download?id=1AbCdEfGhIjKlMnOpQrStUvWxYz123456&export=download&authuser=0&confirm=t&uuid=abc&at=token";
        assert_eq!(normalize_download_url(u), u);
        let c = drive_url_candidates(u);
        assert_eq!(c.first().map(String::as_str), Some(u));
    }

    #[test]
    fn parses_usercontent_href_from_html() {
        let html = r#"<a href="https://drive.usercontent.google.com/download?id=1AbCdEfGhIjKlMnOpQrStUvWxYz123456&amp;export=download&amp;confirm=abcd&amp;uuid=1111-2222">Download</a>"#;
        let u = drive_confirm_url_from_html(html, "1AbCdEfGhIjKlMnOpQrStUvWxYz123456").unwrap();
        assert!(u.contains("usercontent"));
        assert!(u.contains("confirm=abcd"));
    }

    #[test]
    fn non_drive_unchanged() {
        let u = "https://example.com/file.zip";
        assert_eq!(normalize_download_url(u), u);
    }
}
