use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;

#[cfg(windows)]
use windows_sys::Win32::Globalization::{
    GetUserDefaultLocaleName, GetUserPreferredUILanguages, MUI_LANGUAGE_NAME,
};

pub const DEFAULT_LANGUAGE: &str = "en";

/// Supported UI languages in display order (matches Settings dropdown).
pub const SUPPORTED_LANGUAGES: &[(&str, &str)] = &[
    ("en", "language_en"),
    ("ar", "language_ar"),
    ("de", "language_de"),
    ("es", "language_es"),
    ("fr", "language_fr"),
    ("hi", "language_hi"),
    ("ja", "language_ja"),
    ("ko", "language_ko"),
    ("pl", "language_pl"),
    ("uk", "language_uk"),
    ("zh-CN", "language_zh_cn"),
    ("zh-TW", "language_zh_tw"),
];

type LocaleMap = HashMap<Box<str>, Box<str>>;

static LOCALES: OnceLock<RwLock<HashMap<&'static str, Arc<LocaleMap>>>> = OnceLock::new();

fn raw_locale_json(code: &'static str) -> &'static str {
    match code {
        "en" => include_str!("../../assets/locales/en.json"),
        "ar" => include_str!("../../assets/locales/ar.json"),
        "de" => include_str!("../../assets/locales/de.json"),
        "es" => include_str!("../../assets/locales/es.json"),
        "fr" => include_str!("../../assets/locales/fr.json"),
        "hi" => include_str!("../../assets/locales/hi.json"),
        "ja" => include_str!("../../assets/locales/ja.json"),
        "ko" => include_str!("../../assets/locales/ko.json"),
        "pl" => include_str!("../../assets/locales/pl.json"),
        "uk" => include_str!("../../assets/locales/uk.json"),
        "zh-CN" => include_str!("../../assets/locales/zh-CN.json"),
        "zh-TW" => include_str!("../../assets/locales/zh-TW.json"),
        _ => include_str!("../../assets/locales/en.json"),
    }
}

/// Lazily parses and caches only the requested locale instead of deserializing
/// all 12 locale JSON files into heap strings at startup.
fn load_locale(code: &'static str) -> Arc<LocaleMap> {
    let cache = LOCALES.get_or_init(|| RwLock::new(HashMap::with_capacity(2)));
    if let Some(table) = cache.read().get(code) {
        return Arc::clone(table);
    }

    let parsed: LocaleMap = serde_json::from_str(raw_locale_json(code))
        .unwrap_or_else(|e| panic!("Invalid locale JSON for {code}: {e}"));
    let arc = Arc::new(parsed);

    let mut guard = cache.write();
    Arc::clone(guard.entry(code).or_insert(arc))
}

/// Matches a BCP-47 / POSIX locale tag (e.g. `uk-UA`, `zh-Hant-TW`, `es-419`, `en_US.UTF-8`)
/// to a supported Game Optima language code, returning `None` if unsupported.
pub fn match_supported_language(tag: &str) -> Option<&'static str> {
    let stripped = tag
        .trim()
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .trim();
    if stripped.is_empty() {
        return None;
    }

    let normalized = stripped.replace('_', "-").to_ascii_lowercase();
    let mut parts = normalized.split('-').filter(|s| !s.is_empty());
    let primary = parts.next()?;

    match primary {
        "en" => Some("en"),
        "ar" => Some("ar"),
        "de" => Some("de"),
        "es" => Some("es"),
        "fr" => Some("fr"),
        "hi" => Some("hi"),
        "ja" => Some("ja"),
        "ko" => Some("ko"),
        "pl" => Some("pl"),
        "uk" => Some("uk"),
        "zh" => {
            let subtags: Vec<&str> = parts.collect();
            let is_traditional = subtags
                .iter()
                .any(|&s| matches!(s, "hant" | "tw" | "hk" | "mo"));
            if is_traditional {
                Some("zh-TW")
            } else {
                Some("zh-CN")
            }
        }
        _ => None,
    }
}

/// Resolves a language tag to a supported code, defaulting to English (US) (`"en"`).
pub fn resolve_language(language: &str) -> &'static str {
    match_supported_language(language).unwrap_or(DEFAULT_LANGUAGE)
}

/// Picks the highest-priority supported language from an ordered list of user
/// locale tags, falling back to English (US) (`"en"`) if none match.
pub fn select_best_language<'a, I>(preferred_tags: I) -> &'static str
where
    I: IntoIterator<Item = &'a str>,
{
    for tag in preferred_tags {
        if let Some(code) = match_supported_language(tag) {
            return code;
        }
    }
    DEFAULT_LANGUAGE
}

#[cfg(windows)]
fn query_windows_preferred_languages() -> Vec<String> {
    let mut tags = Vec::new();
    unsafe {
        // 1. User's ordered Windows Display Language list (BCP-47 names, double-NUL terminated)
        let mut num_langs: u32 = 0;
        let mut buf_len: u32 = 0;
        let ok_size = GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut num_langs,
            std::ptr::null_mut(),
            &mut buf_len,
        );
        if ok_size != 0 && buf_len > 1 {
            let mut buf = vec![0u16; buf_len as usize];
            let mut count = num_langs;
            let mut actual_len = buf_len;
            if GetUserPreferredUILanguages(
                MUI_LANGUAGE_NAME,
                &mut count,
                buf.as_mut_ptr(),
                &mut actual_len,
            ) != 0
            {
                let valid = (actual_len as usize).min(buf.len());
                for part in buf[..valid].split(|&c| c == 0) {
                    if !part.is_empty() {
                        tags.push(String::from_utf16_lossy(part));
                    }
                }
            }
        }

        // 2. Fallback: User default locale name (e.g. "uk-UA", "pl-PL", "en-US")
        let mut locale_buf = [0u16; 85];
        let written = GetUserDefaultLocaleName(locale_buf.as_mut_ptr(), locale_buf.len() as i32);
        if written > 1 {
            let len = ((written - 1) as usize).min(locale_buf.len());
            let loc = String::from_utf16_lossy(&locale_buf[..len]);
            if !loc.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&loc)) {
                tags.push(loc);
            }
        }
    }
    tags
}

/// Detects the current OS user's preferred UI language if supported by Game Optima;
/// otherwise defaults to English (US) (`"en"`).
pub fn detect_system_language() -> &'static str {
    #[cfg(windows)]
    {
        let tags = query_windows_preferred_languages();
        select_best_language(tags.iter().map(String::as_str))
    }

    #[cfg(not(windows))]
    {
        let mut tags = Vec::new();
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
            {
                tags.push(val);
            }
        }
        select_best_language(tags.iter().map(String::as_str))
    }
}

pub fn interpolate(template: &str, params: &[(&str, &str)]) -> String {
    if params.is_empty() {
        return template.to_string();
    }
    let mut out = template.to_string();
    for (k, v) in params {
        let needle = format!("{{{{{k}}}}}");
        if out.contains(&needle) {
            out = out.replace(&needle, v);
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct I18n {
    language: &'static str,
}

impl Default for I18n {
    fn default() -> Self {
        Self::new(DEFAULT_LANGUAGE)
    }
}

impl I18n {
    pub fn new(language: &str) -> Self {
        Self {
            language: resolve_language(language),
        }
    }

    pub fn set_language(&mut self, language: &str) {
        self.language = resolve_language(language);
    }

    pub fn language(&self) -> &'static str {
        self.language
    }

    pub fn t(&self, key: &str) -> String {
        self.t_params(key, &[])
    }

    pub fn t_params(&self, key: &str, params: &[(&str, &str)]) -> String {
        let primary = load_locale(self.language);
        if let Some(value) = primary.get(key) {
            return interpolate(value, params);
        }

        if self.language != DEFAULT_LANGUAGE {
            let fallback = load_locale(DEFAULT_LANGUAGE);
            if let Some(value) = fallback.get(key) {
                return interpolate(value, params);
            }
        }

        interpolate(key, params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_all_12_supported_languages_and_regional_bcp47_tags() {
        assert_eq!(match_supported_language("en-US"), Some("en"));
        assert_eq!(match_supported_language("en_GB.UTF-8"), Some("en"));
        assert_eq!(match_supported_language("ar-SA"), Some("ar"));
        assert_eq!(match_supported_language("ar-EG"), Some("ar"));
        assert_eq!(match_supported_language("de-DE"), Some("de"));
        assert_eq!(match_supported_language("es-ES"), Some("es"));
        assert_eq!(match_supported_language("es-419"), Some("es"));
        assert_eq!(match_supported_language("es-MX"), Some("es"));
        assert_eq!(match_supported_language("fr-CA"), Some("fr"));
        assert_eq!(match_supported_language("hi-IN"), Some("hi"));
        assert_eq!(match_supported_language("ja-JP"), Some("ja"));
        assert_eq!(match_supported_language("ko-KR"), Some("ko"));
        assert_eq!(match_supported_language("pl-PL"), Some("pl"));
        assert_eq!(match_supported_language("uk-UA"), Some("uk"));
        assert_eq!(match_supported_language("zh-CN"), Some("zh-CN"));
        assert_eq!(match_supported_language("zh-Hans-SG"), Some("zh-CN"));
        assert_eq!(match_supported_language("zh-TW"), Some("zh-TW"));
        assert_eq!(match_supported_language("zh-HK"), Some("zh-TW"));
        assert_eq!(match_supported_language("zh-Hant-TW"), Some("zh-TW"));

        // Unsupported languages return None (so fallback picks next preferred or English US)
        assert_eq!(match_supported_language("it-IT"), None);
        assert_eq!(match_supported_language("pt-BR"), None);
        assert_eq!(match_supported_language("ro-RO"), None);
        assert_eq!(match_supported_language(""), None);
    }

    #[test]
    fn selects_first_supported_user_language_or_defaults_to_english_us() {
        assert_eq!(select_best_language(["uk-UA", "en-US"]), "uk");
        assert_eq!(select_best_language(["ro-RO", "pl-PL", "en-US"]), "pl");
        assert_eq!(select_best_language(["it-IT", "pt-BR"]), "en");
        assert_eq!(select_best_language(Vec::<&str>::new()), "en");
        assert_eq!(resolve_language("unknown"), "en");
        assert_eq!(resolve_language(""), "en");
    }

    #[test]
    fn live_system_language_detection_returns_supported_code() {
        let detected = detect_system_language();
        assert!(SUPPORTED_LANGUAGES.iter().any(|(code, _)| *code == detected));
    }

    #[test]
    fn translates_and_verifies_all_12_locales_and_display_order() {
        assert_eq!(SUPPORTED_LANGUAGES.len(), 12);
        let i18n = I18n::new("en");
        assert_eq!(
            i18n.t_params("source_id", &[("source", "Steam"), ("id", "730")]),
            "Source: Steam | ID: 730"
        );
        assert_eq!(i18n.t("nonexistent_key"), "nonexistent_key");

        let expected_labels = [
            ("en", "English (US)"),
            ("ar", "العربية"),
            ("de", "Deutsch"),
            ("es", "Español"),
            ("fr", "Français"),
            ("hi", "हिन्दी"),
            ("ja", "日本語"),
            ("ko", "한국어"),
            ("pl", "Polski"),
            ("uk", "Українська"),
            ("zh-CN", "中文 (简体)"),
            ("zh-TW", "中文 (繁體)"),
        ];

        for ((code, key), (exp_code, exp_label)) in
            SUPPORTED_LANGUAGES.iter().zip(expected_labels.iter())
        {
            assert_eq!(code, exp_code);
            assert_eq!(i18n.t(key), *exp_label);
            let loc = I18n::new(code);
            assert!(!loc.t("installed_games").is_empty());
            assert_eq!(loc.t(key), *exp_label);
        }
    }
}
