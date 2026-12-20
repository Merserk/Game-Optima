use std::collections::{HashMap, HashSet};

use crate::models::config::AppConfig;
use crate::models::game::{basename_lower, normalize_path, GameEntry, LaunchModel};
use crate::platform::mft_index::{
    evict_drive_cache, get_fixed_drive_letters, invalidate_cache, refresh_drive_index,
};
use crate::providers::manual::scan_manual_games;
use crate::providers::{scan_providers_with_context, ProviderGroup, ScanContext};

#[derive(Clone, Debug)]
pub enum ScanProgressEvent {
    Drive(String),
    Games {
        drive: String,
        games: Vec<GameEntry>,
    },
}

pub fn sort_games_by_name(games: &mut [GameEntry]) {
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
}

pub fn game_fingerprint(game: &GameEntry) -> String {
    let install = normalize_path(game.install_dir.as_deref());
    let exe_base = basename_lower(game.executable_path.as_deref());
    if install.is_some() || exe_base.is_some() {
        return format!(
            "{}|{}",
            install.unwrap_or_default(),
            exe_base.unwrap_or_default()
        );
    }
    format!(
        "{}|{}|{}",
        game.source.as_str(),
        game.source_id.as_deref().unwrap_or(&game.app_id),
        game.name.to_lowercase()
    )
}

fn get_drive_from_path(path: Option<&str>) -> String {
    let Some(p) = path else {
        return "Unknown".to_string();
    };
    let bytes = p.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        (bytes[0] as char).to_ascii_uppercase().to_string()
    } else {
        "Unknown".to_string()
    }
}

fn merge_launch(primary: &LaunchModel, secondary: &LaunchModel) -> LaunchModel {
    LaunchModel {
        strategy: if !primary.strategy.is_empty() {
            primary.strategy.clone()
        } else if !secondary.strategy.is_empty() {
            secondary.strategy.clone()
        } else {
            "directExe".to_string()
        },
        uri: primary.uri.clone().or_else(|| secondary.uri.clone()),
        command_path: primary
            .command_path
            .clone()
            .or_else(|| secondary.command_path.clone()),
        args: if !primary.args.is_empty() {
            primary.args.clone()
        } else {
            secondary.args.clone()
        },
    }
}

pub fn merge_games(primary: GameEntry, secondary: GameEntry) -> GameEntry {
    let prefer_primary = primary.source.precedence() >= secondary.source.precedence();
    let (winner, loser) = if prefer_primary {
        (primary, secondary)
    } else {
        (secondary, primary)
    };

    GameEntry {
        source_id: winner.source_id.or(loser.source_id),
        install_dir: winner.install_dir.or(loser.install_dir),
        executable_path: winner.executable_path.or(loser.executable_path),
        icon_path: winner.icon_path.or(loser.icon_path),
        banner_path: winner.banner_path.or(loser.banner_path),
        confidence: winner.confidence.max(loser.confidence),
        launch: merge_launch(&winner.launch, &loser.launch),
        ..winner
    }
}

pub fn dedupe_games(input_games: Vec<GameEntry>) -> Vec<GameEntry> {
    if input_games.is_empty() {
        return Vec::new();
    }

    // Pass 1: Fingerprint (installDir | exeBase)
    let mut by_fingerprint: HashMap<String, GameEntry> = HashMap::new();
    for game in input_games {
        if game.app_id.is_empty() || game.name.is_empty() {
            continue;
        }
        let fp = game_fingerprint(&game);
        match by_fingerprint.remove(&fp) {
            Some(existing) => {
                by_fingerprint.insert(fp, merge_games(existing, game));
            }
            None => {
                by_fingerprint.insert(fp, game);
            }
        }
    }

    // Pass 2: AppId
    let mut by_app_id: HashMap<String, GameEntry> = HashMap::new();
    for game in by_fingerprint.into_values() {
        let id = game.app_id.clone();
        match by_app_id.remove(&id) {
            Some(existing) => {
                by_app_id.insert(id, merge_games(existing, game));
            }
            None => {
                by_app_id.insert(id, game);
            }
        }
    }

    // Pass 3: Name + Drive
    let mut by_name_drive: HashMap<String, GameEntry> = HashMap::new();
    for game in by_app_id.into_values() {
        let drive = get_drive_from_path(
            game.install_dir
                .as_deref()
                .or(game.executable_path.as_deref()),
        );
        let key = format!("{}|{drive}", game.name.trim().to_lowercase());
        match by_name_drive.remove(&key) {
            Some(existing) => {
                by_name_drive.insert(key, merge_games(existing, game));
            }
            None => {
                by_name_drive.insert(key, game);
            }
        }
    }

    let mut result: Vec<GameEntry> = by_name_drive.into_values().collect();
    sort_games_by_name(&mut result);
    result
}

pub fn merge_config_settings(config: &AppConfig, games: Vec<GameEntry>) -> Vec<GameEntry> {
    games
        .into_iter()
        .map(|mut game| {
            game.settings = config.get_game_settings(&game.app_id);
            game.ensure_launch_model()
        })
        .collect()
}

pub fn scan_all_games_incremental<F>(mut on_progress: F) -> Vec<GameEntry>
where
    F: FnMut(ScanProgressEvent),
{
    let drives = get_fixed_drive_letters();
    if drives.is_empty() {
        return Vec::new();
    }

    let context = ScanContext::create();
    let mut all_discovered: Vec<GameEntry> = Vec::new();
    let mut seen_fingerprints: HashSet<String> = HashSet::new();
    let mut seen_app_ids: HashSet<String> = HashSet::new();

    let mut emit_batch = |batch: Vec<GameEntry>, drive_name: &str, cb: &mut F| {
        let unique = dedupe_games(batch);
        let mut new_games = Vec::new();
        for game in unique {
            if game.app_id.is_empty() || game.name.is_empty() {
                continue;
            }
            let fp = game_fingerprint(&game);
            if seen_fingerprints.contains(&fp) || seen_app_ids.contains(&game.app_id) {
                continue;
            }
            seen_fingerprints.insert(fp);
            seen_app_ids.insert(game.app_id.clone());
            new_games.push(game);
        }

        if !new_games.is_empty() {
            all_discovered.extend(new_games.clone());
            cb(ScanProgressEvent::Games {
                drive: drive_name.to_string(),
                games: new_games,
            });
        }
    };

    // Stage 1: Global providers
    on_progress(ScanProgressEvent::Drive("Registry".to_string()));
    let global_batch = scan_providers_with_context(&context, ProviderGroup::Global);

    // Stage 2: Loop fixed drives (evict each drive's MFT index immediately after scanning it
    // so only one drive is ever resident in RAM and zero MFT memory persists after discovery)
    for &drive in &drives {
        let drive_str = drive.to_string();
        on_progress(ScanProgressEvent::Drive(drive_str.clone()));
        refresh_drive_index(drive);

        let mft_batch = scan_providers_with_context(&context, ProviderGroup::Mft);
        evict_drive_cache(drive);

        let mut combined = Vec::new();
        for g in &global_batch {
            if get_drive_from_path(g.install_dir.as_deref().or(g.executable_path.as_deref()))
                == drive_str
            {
                combined.push(g.clone());
            }
        }
        for g in mft_batch {
            if get_drive_from_path(g.install_dir.as_deref().or(g.executable_path.as_deref()))
                == drive_str
            {
                combined.push(g);
            }
        }

        emit_batch(combined, &drive_str, &mut on_progress);
    }

    // Final pass: unknown drives
    let drive_set: HashSet<String> = drives.iter().map(|d| d.to_string()).collect();
    let mut remaining = Vec::new();
    for g in global_batch {
        let d = get_drive_from_path(g.install_dir.as_deref().or(g.executable_path.as_deref()));
        if !drive_set.contains(&d) {
            remaining.push(g);
        }
    }
    for g in scan_providers_with_context(&context, ProviderGroup::Mft) {
        let d = get_drive_from_path(g.install_dir.as_deref().or(g.executable_path.as_deref()));
        if !drive_set.contains(&d) {
            remaining.push(g);
        }
    }

    invalidate_cache();
    emit_batch(remaining, "Unknown", &mut on_progress);
    all_discovered
}

pub fn build_game_catalog<F>(config: &AppConfig, on_progress: F) -> Vec<GameEntry>
where
    F: FnMut(ScanProgressEvent),
{
    let discovered = scan_all_games_incremental(on_progress);
    let manual = scan_manual_games(config);

    let mut by_id: HashMap<String, GameEntry> = HashMap::new();
    for mut g in discovered {
        g.is_missing_manual_exe = false;
        by_id.insert(g.app_id.clone(), g);
    }
    for g in manual {
        by_id.insert(g.app_id.clone(), g);
    }

    let mut merged = merge_config_settings(config, by_id.into_values().collect());
    sort_games_by_name(&mut merged);
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::game::GameSource;

    #[test]
    fn dedupe_prefers_higher_precedence_source() {
        let mut steam_game =
            GameEntry::with_defaults("730".into(), "Counter-Strike 2".into(), GameSource::Steam);
        steam_game.install_dir = Some("C:\\Games\\CS2".into());
        steam_game.icon_path = Some("C:\\Steam\\730.png".into());

        let mut reg_game = GameEntry::with_defaults(
            "registry:abc".into(),
            "Counter-Strike 2".into(),
            GameSource::Registry,
        );
        reg_game.install_dir = Some("C:\\Games\\CS2".into());
        reg_game.executable_path = Some("C:\\Games\\CS2\\cs2.exe".into());

        let deduped = dedupe_games(vec![reg_game, steam_game]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].source, GameSource::Steam);
        assert_eq!(
            deduped[0].executable_path.as_deref(),
            Some("C:\\Games\\CS2\\cs2.exe")
        );
        assert_eq!(deduped[0].icon_path.as_deref(), Some("C:\\Steam\\730.png"));
    }
}
