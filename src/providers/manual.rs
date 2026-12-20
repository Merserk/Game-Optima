use std::path::Path;

use crate::models::config::AppConfig;
use crate::models::game::{GameEntry, GameSource, LaunchModel};

pub fn normalize_manual_game_runtime(game: &GameEntry) -> GameEntry {
    let manual_exe = game
        .manual_exe
        .clone()
        .or_else(|| game.executable_path.clone());

    let install_dir = game
        .install_dir
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            manual_exe
                .as_deref()
                .and_then(|p| Path::new(p).parent().map(|d| d.to_string_lossy().to_string()))
        });

    let is_missing = manual_exe
        .as_deref()
        .map(|p| !Path::new(p).exists())
        .unwrap_or(true);

    GameEntry {
        app_id: game.app_id.clone(),
        source: GameSource::Manual,
        source_id: game
            .source_id
            .clone()
            .or_else(|| Some(game.app_id.clone())),
        name: if game.name.trim().is_empty() {
            "Manual Game".to_string()
        } else {
            game.name.clone()
        },
        install_dir,
        executable_path: manual_exe.clone(),
        launch_uri: None,
        banner_path: game.banner_path.clone(),
        icon_path: game.icon_path.clone().or_else(|| manual_exe.clone()),
        is_manual: true,
        manual_exe,
        is_missing_manual_exe: is_missing,
        confidence: if game.confidence == 0 {
            110
        } else {
            game.confidence
        },
        launch: LaunchModel {
            strategy: "directExe".to_string(),
            uri: None,
            command_path: None,
            args: Vec::new(),
        },
        settings: game.settings.clone().normalized(),
    }
    .ensure_launch_model()
}

pub fn scan_manual_games(config: &AppConfig) -> Vec<GameEntry> {
    config
        .manual_games
        .iter()
        .map(normalize_manual_game_runtime)
        .collect()
}
