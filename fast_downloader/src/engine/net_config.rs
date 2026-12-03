//! Process-wide HTTP engine settings (Settings modal → HTTP Engine tab).

use std::sync::RwLock;

#[derive(Debug, Clone, Default)]
pub struct NetConfig {
    pub user_agent: String,
    pub proxy: String,
    pub site_logins: String,
}

static CONFIG: RwLock<Option<NetConfig>> = RwLock::new(None);

pub fn set(cfg: NetConfig) {
    *CONFIG.write().unwrap() = Some(cfg);
}

pub fn get() -> NetConfig {
    CONFIG.read().unwrap().clone().unwrap_or_default()
}

/// Cookie string for `url` from `domain=cookie` lines (longest matching domain wins).
pub fn cookie_for_url(rules: &str, url: &str) -> Option<String> {
    let host = url::Url::parse(url).ok()?.host_str()?.to_ascii_lowercase();
    rules
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(d, c)| (d.trim().trim_start_matches('.').to_ascii_lowercase(), c.trim()))
        .filter(|(d, c)| !d.is_empty() && !c.is_empty())
        .filter(|(d, _)| host == *d || host.ends_with(&format!(".{d}")))
        .max_by_key(|(d, _)| d.len())
        .map(|(_, c)| c.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_lookup_by_domain_suffix() {
        let rules = "# logins\nexample.com=sid=abc; theme=dark\nfiles.example.com = token=xyz\nother.org=a=b\nbroken";
        assert_eq!(cookie_for_url(rules, "https://www.example.com/f.zip").as_deref(), Some("sid=abc; theme=dark"));
        assert_eq!(cookie_for_url(rules, "https://files.example.com/f.zip").as_deref(), Some("token=xyz"));
        assert_eq!(cookie_for_url(rules, "https://notexample.com/f.zip"), None);
        assert_eq!(cookie_for_url(rules, "not a url"), None);
    }
}
