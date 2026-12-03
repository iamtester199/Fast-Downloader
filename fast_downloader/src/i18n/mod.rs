//! One file per language. `t` picks that file; a missing phrase falls back to English.
//!
//! App: `en.rs`, `th.rs`.
//! Extension: `browser_extension/_locales/en`, `browser_extension/_locales/th`.

mod en;
mod th;

use crate::settings::Locale;

pub fn t(locale: Locale, key: &'static str) -> &'static str {
    let translated = match locale {
        Locale::En => en::get(key),
        Locale::Th => th::get(key),
    };
    translated.or_else(|| en::get(key)).unwrap_or(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_title_localized() {
        assert_eq!(t(Locale::En, "app_title"), "FastDownloader");
        assert_eq!(t(Locale::Th, "app_title"), "FastDownloader");
        assert_ne!(t(Locale::Th, "merging"), "merging");
        assert_eq!(t(Locale::Th, "settings"), "ตั้งค่า");
    }

    #[test]
    fn every_language_has_the_same_keys_in_the_same_order() {
        let en_keys: Vec<_> = en::STRINGS.iter().map(|(k, _)| *k).collect();
        let th_keys: Vec<_> = th::STRINGS.iter().map(|(k, _)| *k).collect();
        assert_eq!(en_keys, th_keys, "add the new phrase to every language file");
        assert!(!en_keys.is_empty());
        for key in en_keys {
            assert!(en::get(key).is_some());
            assert!(th::get(key).is_some());
            assert_ne!(t(Locale::En, key), key);
            assert_ne!(t(Locale::Th, key), key);
        }
    }

    #[test]
    fn unknown_phrase_falls_back_to_english_then_the_key() {
        assert_eq!(t(Locale::Th, "not_a_phrase"), "not_a_phrase");
    }
}
