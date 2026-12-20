use regex::Regex;
use std::sync::OnceLock;

use crate::models::game::{create_stable_hash, source_app_id, GameEntry, GameSource, LaunchModel};
use crate::platform::game_registry::{
    read_battlenet_launcher_path, read_ea_launcher_path, read_gog_launcher_path, UninstallEntry,
};

pub const EXCLUDED_NAME_TOKENS: &[&str] = &[
    "launcher",
    "redistributable",
    "runtime",
    "directx",
    "vc++",
    "visual c++",
    "sdk",
    "service",
    "anti-cheat",
    "installer",
    "uninstall",
    "helper",
    "prerequisite",
    "easy anti cheat",
    "battleye",
    "riot client",
    "riot vanguard",
    "ubisoft connect",
    "gog galaxy",
    "ea app",
    "battle.net",
    "steam client",
];

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn contains_word_token(lower_haystack: &str, lower_token: &str) -> bool {
    let (Some(first), Some(last)) = (lower_token.chars().next(), lower_token.chars().next_back())
    else {
        return false;
    };
    let first_is_word = is_word_char(first);
    let last_is_word = is_word_char(last);

    let mut offset = 0;
    while let Some(rel) = lower_haystack[offset..].find(lower_token) {
        let start = offset + rel;
        let end = start + lower_token.len();
        let prev_is_word = lower_haystack[..start]
            .chars()
            .next_back()
            .is_some_and(is_word_char);
        let next_is_word = lower_haystack[end..]
            .chars()
            .next()
            .is_some_and(is_word_char);

        if prev_is_word != first_is_word && last_is_word != next_is_word {
            return true;
        }
        offset = start + first.len_utf8();
    }
    false
}

pub fn has_token(input: &str, tokens: &[&str]) -> bool {
    let lower = input.to_lowercase();
    for &token in tokens {
        if token.is_empty() {
            continue;
        }
        if token.len() <= 3 {
            let tok_lower = if token.bytes().any(|b| b.is_ascii_uppercase()) || !token.is_ascii() {
                std::borrow::Cow::Owned(token.to_lowercase())
            } else {
                std::borrow::Cow::Borrowed(token)
            };
            if contains_word_token(&lower, &tok_lower) {
                return true;
            }
        } else if lower.contains(token) {
            return true;
        }
    }
    false
}

pub fn is_excluded_by_name(name: &str) -> bool {
    has_token(name, EXCLUDED_NAME_TOKENS)
}

fn publisher_matches(entry: &UninstallEntry, publisher_tokens: &[&str]) -> bool {
    let publisher = entry.publisher.as_deref().unwrap_or("").to_lowercase();
    let name = entry.display_name.to_lowercase();
    publisher_tokens
        .iter()
        .any(|token| publisher.contains(token) || name.contains(token))
}

fn launcher_for_source(source: GameSource) -> Option<String> {
    match source {
        GameSource::Bnet => read_battlenet_launcher_path(),
        GameSource::Ea => read_ea_launcher_path(),
        GameSource::Gog => read_gog_launcher_path(),
        _ => None,
    }
}

fn protocol_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)([a-z0-9+.-]+://[^\s"]+)"#).unwrap())
}

fn build_launch(entry: &UninstallEntry, source: GameSource) -> LaunchModel {
    if let Some(ref uninstall) = entry.uninstall_string {
        if let Some(caps) = protocol_regex().captures(uninstall.trim()) {
            if let Some(m) = caps.get(1) {
                return LaunchModel {
                    strategy: "uri".to_string(),
                    uri: Some(m.as_str().to_string()),
                    command_path: None,
                    args: Vec::new(),
                };
            }
        }
    }

    if entry.executable_path.is_none() {
        if let Some(launcher) = launcher_for_source(source) {
            return LaunchModel {
                strategy: "launcherCommand".to_string(),
                uri: None,
                command_path: Some(launcher),
                args: Vec::new(),
            };
        }
    }

    LaunchModel {
        strategy: "directExe".to_string(),
        uri: None,
        command_path: None,
        args: Vec::new(),
    }
}

pub fn scan_uninstall_by_source(
    source: GameSource,
    publisher_tokens: &[&str],
    confidence: u32,
    uninstall_entries: &[UninstallEntry],
) -> Vec<GameEntry> {
    let mut games = Vec::new();

    for entry in uninstall_entries {
        if !publisher_matches(entry, publisher_tokens) {
            continue;
        }
        if entry.display_name.is_empty() || is_excluded_by_name(&entry.display_name) {
            continue;
        }
        if entry.executable_path.is_none() && entry.raw_install_location.is_none() {
            continue;
        }

        let seed = format!(
            "{}|{}|{}",
            entry.key_path,
            entry.display_name,
            entry.raw_install_location.as_deref().unwrap_or("")
        );
        let source_id = create_stable_hash(&seed);
        let app_id = source_app_id(
            source,
            Some(&source_id),
            &format!("{}|{}", entry.key_path, entry.display_name),
        );

        let mut game = GameEntry::with_defaults(app_id, entry.display_name.clone(), source);
        game.source_id = Some(source_id);
        game.install_dir = entry.raw_install_location.clone();
        game.executable_path = entry.executable_path.clone();
        game.icon_path = entry
            .display_icon
            .clone()
            .or_else(|| entry.executable_path.clone());
        game.launch = build_launch(entry, source);
        game.confidence = confidence;
        games.push(game);
    }

    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_token_respects_word_boundaries_for_short_tokens() {
        assert!(has_token("Vulkan SDK 1.3", &["sdk"]));
        assert!(has_token("SDK", &["sdk"]));
        assert!(!has_token("Desktop", &["sdk"]));
        assert!(!has_token("sdktools", &["sdk"]));
        assert!(has_token("EA Sports FC", &["ea"]));
        assert!(!has_token("Steam", &["ea"]));
    }
}
