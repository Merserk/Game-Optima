use std::fs;
use std::path::{Path, PathBuf};

use crate::i18n::{detect_system_language, match_supported_language};
use crate::models::config::{AppConfig, CONFIG_FILE_NAME};
use crate::storage::user_data_dir;

pub fn config_file_path_in(dir: &Path) -> PathBuf {
    dir.join(CONFIG_FILE_NAME)
}

pub fn config_file_path() -> PathBuf {
    config_file_path_in(&user_data_dir())
}

pub fn load_config_from_dir(dir: &Path) -> AppConfig {
    let config_file = config_file_path_in(dir);
    let old_cache_file = dir.join("gameoptima_cache.json");

    // Migration from legacy filename collision (matches appConfigStore.js)
    if !config_file.exists() && old_cache_file.exists() {
        if let Ok(raw) = fs::read_to_string(&old_cache_file) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if val.get("gameSettings").is_some()
                    || val.get("manualGames").is_some()
                    || val.get("ui").is_some()
                {
                    let _ = fs::copy(&old_cache_file, &config_file);
                }
            }
        }
    }

    if let Ok(raw) = fs::read_to_string(&config_file)
        && let Ok(raw_val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Ok(parsed) = serde_json::from_value::<AppConfig>(raw_val.clone())
    {
        let mut normalized = parsed.normalized();
        let raw_lang = raw_val
            .get("ui")
            .and_then(|u| u.get("language"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if raw_lang.is_empty() || match_supported_language(raw_lang).is_none() {
            normalized.ui.language = detect_system_language().to_string();
        }
        let should_save = needs_migration_save(&raw_val, &normalized);
        if should_save {
            let _ = save_config_to_dir(dir, &normalized);
        }
        return normalized;
    }

    let mut cfg = AppConfig::default();
    cfg.ui.language = detect_system_language().to_string();
    cfg
}

fn needs_migration_save(raw: &serde_json::Value, normalized: &AppConfig) -> bool {
    let raw_version = raw.get("version").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if raw_version != normalized.version {
        return true;
    }

    if let Some(ui) = raw.get("ui").and_then(|v| v.as_object()) {
        if ui.contains_key("aggressiveMemoryClean") {
            return true;
        }
        if ui.get("language").and_then(|v| v.as_str()) != Some(normalized.ui.language.as_str()) {
            return true;
        }
        if ui.get("closeAfterLaunch").and_then(|v| v.as_bool()) != Some(normalized.ui.close_after_launch) {
            return true;
        }
        if ui.get("disableScanOnLaunch").and_then(|v| v.as_bool()) != Some(normalized.ui.disable_scan_on_launch) {
            return true;
        }
    }

    if let Some(gs) = raw.get("gameSettings").and_then(|v| v.as_object()) {
        for val in gs.values() {
            if let Some(obj) = val.as_object()
                && (obj.contains_key("disableSMT")
                    || obj.contains_key("deepRamOptimize")
                    || obj.contains_key("aggressiveMemoryClean"))
            {
                return true;
            }
        }
    }

    false
}

pub fn save_config_to_dir(dir: &Path, config: &AppConfig) -> bool {
    let _ = fs::create_dir_all(dir);
    let path = config_file_path_in(dir);
    let normalized = config.clone().normalized();
    match serde_json::to_string_pretty(&normalized) {
        Ok(json) => fs::write(path, json).is_ok(),
        Err(_) => false,
    }
}

pub fn load_config() -> AppConfig {
    load_config_from_dir(&user_data_dir())
}

pub fn save_config(config: &AppConfig) -> bool {
    save_config_to_dir(&user_data_dir(), config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::game::{create_manual_game, GameSettings};

    #[test]
    fn roundtrip_and_migration() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = r#"{
            "version": 4,
            "gameSettings": {
                "730": { "ramOptimize": false, "aggressiveMemoryClean": true, "disableSMT": true }
            },
            "ui": { "language": "es_es", "sourceFilter": "STEAM" }
        }"#;
        fs::write(config_file_path_in(dir.path()), legacy).unwrap();

        let mut cfg = load_config_from_dir(dir.path());
        assert_eq!(cfg.version, 7);
        assert_eq!(cfg.ui.language, "es");
        assert_eq!(cfg.ui.source_filter, "steam");
        let s = cfg.get_game_settings("730");
        assert!(s.ram_optimize);
        assert!(s.cpu_core_optimization);
        let migrated_raw = fs::read_to_string(config_file_path_in(dir.path())).unwrap();
        assert!(!migrated_raw.contains("deepRamOptimize"));
        assert!(!migrated_raw.contains("aggressiveMemoryClean"));

        let manual = create_manual_game("Test", "C:\\Games\\test.exe", &cfg.manual_games);
        let manual_id = manual.app_id.clone();
        cfg.add_manual_game(manual);
        cfg.record_launch(&manual_id, 512.5);
        cfg.set_game_settings(
            &manual_id,
            GameSettings {
                high_priority: true,
                ..Default::default()
            },
        );
        assert!(save_config_to_dir(dir.path(), &cfg));

        let reloaded = load_config_from_dir(dir.path());
        assert_eq!(reloaded.statistics.total_launches, 1);
        assert!((reloaded.statistics.total_ram_freed_mb - 512.5).abs() < 0.01);
        assert!(reloaded.get_game_settings(&manual_id).high_priority);
    }

    #[test]
    fn fresh_config_auto_detects_user_language() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = load_config_from_dir(dir.path());
        assert_eq!(cfg.ui.language, detect_system_language());
    }
}
