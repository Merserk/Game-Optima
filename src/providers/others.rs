use std::sync::OnceLock;

use regex::Regex;

use crate::models::game::{create_stable_hash, source_app_id, GameEntry, GameSource, LaunchModel};
use crate::platform::game_registry::UninstallEntry;
use crate::providers::uninstall_scanner::{has_token, is_excluded_by_name};
use crate::providers::ScanContext;

const POSITIVE_NAME_TOKENS: &[&str] = &[
    "game",
    "edition",
    "definitive",
    "remastered",
    "ultimate",
    "adventure",
    "online",
    "champions",
    "story",
    "arena",
];

const PUBLISHER_HINTS: &[&str] = &[
    "valve",
    "riot games",
    "blizzard",
    "battle.net",
    "electronic arts",
    "ea games",
    "gog.com",
    "cd projekt",
    "ubisoft",
    "epic games",
    "bethesda",
    "square enix",
    "capcom",
    "bandai namco",
    "activision",
    "sega",
    "nexon",
    "wargaming",
    "warner bros",
    "take-two",
    "rockstar",
];

const GAME_PATH_HINTS: &[&str] = &[
    "\\games\\",
    "\\steamapps\\common\\",
    "\\riot games\\",
    "\\epic games\\",
    "\\battle.net\\",
    "\\blizzard\\",
    "\\ubisoft\\",
    "\\gog galaxy\\games\\",
    "\\origin games\\",
    "\\ea games\\",
    "\\rockstar games\\",
];

fn bad_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(sdk|runtime|service|driver|redistributable)\b").unwrap())
}

fn year_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(\d{4})\b").unwrap())
}

fn has_game_like_path(entry: &UninstallEntry) -> bool {
    let install = entry
        .raw_install_location
        .as_deref()
        .or(entry.install_location.as_deref())
        .unwrap_or("")
        .to_lowercase();
    let exe = entry
        .executable_path
        .as_deref()
        .unwrap_or("")
        .to_lowercase();
    let combined = format!("{install} {exe}");
    GAME_PATH_HINTS.iter().any(|tok| combined.contains(tok))
}

fn has_publisher_hint(entry: &UninstallEntry) -> bool {
    has_token(entry.publisher.as_deref().unwrap_or(""), PUBLISHER_HINTS)
}

fn has_positive_name_hint(entry: &UninstallEntry) -> bool {
    has_token(&entry.display_name, POSITIVE_NAME_TOKENS)
}

pub fn score_registry_entry(entry: &UninstallEntry) -> i32 {
    if entry.display_name.is_empty() {
        return 0;
    }

    let mut score = 0i32;
    if is_excluded_by_name(&entry.display_name) {
        score -= 10;
    }
    if has_positive_name_hint(entry) {
        score += 2;
    }
    if has_publisher_hint(entry) {
        score += 3;
    }
    if has_game_like_path(entry) {
        score += 4;
    }
    if entry
        .raw_install_location
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false)
    {
        score += 2;
    }
    if entry
        .executable_path
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false)
    {
        score += 3;
    }
    if entry.display_name.len() <= 3 {
        score -= 2;
    }
    if bad_word_re().is_match(&entry.display_name) {
        score -= 4;
    }
    if year_re().is_match(&entry.display_name) {
        score += 1;
    }
    score
}

pub fn include_registry_fallback(entry: &UninstallEntry) -> bool {
    if entry.executable_path.is_none() {
        return false;
    }
    if is_excluded_by_name(&entry.display_name) {
        return false;
    }
    let strong_signal =
        has_publisher_hint(entry) || has_game_like_path(entry) || has_positive_name_hint(entry);
    if !strong_signal {
        return false;
    }
    let score = score_registry_entry(entry);
    if score < 10 && !has_game_like_path(entry) {
        return false;
    }
    score >= 8
}

pub fn scan_others_games(context: &ScanContext) -> Vec<GameEntry> {
    let mut games = Vec::new();

    for entry in &context.uninstall_entries {
        if !include_registry_fallback(entry) {
            continue;
        }
        let seed = format!(
            "{}|{}|{}|{}",
            entry.key_path,
            entry.display_name,
            entry.raw_install_location.as_deref().unwrap_or(""),
            entry.executable_path.as_deref().unwrap_or("")
        );
        let source_id = create_stable_hash(&seed);
        let app_id = source_app_id(GameSource::Registry, Some(&source_id), &entry.key_path);
        let score = score_registry_entry(entry).max(0) as u32;
        let confidence = (35 + score * 3).min(70);

        let mut game = GameEntry::with_defaults(app_id, entry.display_name.clone(), GameSource::Registry);
        game.source_id = Some(source_id);
        game.install_dir = entry.raw_install_location.clone();
        game.executable_path = entry.executable_path.clone();
        game.icon_path = entry
            .executable_path
            .clone()
            .or_else(|| entry.display_icon.clone());
        game.launch = LaunchModel {
            strategy: if entry.executable_path.is_some() {
                "directExe".to_string()
            } else {
                "launcherCommand".to_string()
            },
            uri: None,
            command_path: None,
            args: Vec::new(),
        };
        game.confidence = confidence;
        games.push(game);
    }

    games
}
