//! Filesystem-safe names for the download catcher and grabber.

/// Filename for grabber/group downloads — never force a fake `.mp4`.
pub fn sanitize_grab_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut s = cleaned.trim().trim_matches('.').to_string();
    const MAX: usize = 120;
    if s.chars().count() > MAX {
        s = s.chars().take(MAX).collect::<String>().trim().trim_matches('.').to_string();
    }
    if s.is_empty() {
        "download".into()
    } else {
        s
    }
}

/// Short, filesystem-safe name from page/video title.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut s = cleaned.trim().trim_matches('.').to_string();
    // Keep titles readable but not absurdly long (IDM-like).
    const MAX: usize = 72;
    if s.chars().count() > MAX {
        // Prefer keeping a real extension when truncating.
        let ext = std::path::Path::new(&s)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 8)
            .map(|e| format!(".{e}"));
        let take = MAX.saturating_sub(ext.as_ref().map(|e| e.len()).unwrap_or(0));
        let mut head: String = s.chars().take(take).collect();
        head = head.trim().trim_matches('.').to_string();
        s = match ext {
            Some(e) if !head.to_lowercase().ends_with(&e.to_lowercase()) => format!("{head}{e}"),
            _ => head,
        };
    }
    if s.is_empty() {
        return "video.mp4".into();
    }
    // Only force .mp4 when there is no extension at all (typical bare video titles).
    let has_ext = std::path::Path::new(&s)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    if has_ext {
        s
    } else {
        format!("{s}.mp4")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_and_truncates_title() {
        let long = "a".repeat(120);
        let s = sanitize_filename(&long);
        assert!(s.ends_with(".mp4"));
        assert!(s.len() < 90);
    }
}
