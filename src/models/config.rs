use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::i18n::resolve_language;
use crate::models::game::{normalize_source_filter, GameEntry, GameSettings, GameSource};

pub const CONFIG_FILE_NAME: &str = "gameoptima_config.json";
pub const CONFIG_VERSION: u32 = 7;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerGameStats {
    #[serde(default)]
    pub launches: u64,
    #[serde(default, rename = "ramFreedMB")]
    pub ram_freed_mb: f64,
    #[serde(default)]
    pub last_launched: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Statistics {
    #[serde(default)]
    pub total_launches: u64,
    #[serde(default, rename = "totalRamFreedMB")]
    pub total_ram_freed_mb: f64,
    #[serde(default)]
    pub per_game: BTreeMap<String, PerGameStats>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiConfig {
    #[serde(default = "default_source_filter")]
    pub source_filter: String,
    #[serde(default)]
    pub show_hidden_games: bool,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default)]
    pub close_after_launch: bool,
    #[serde(default)]
    pub disable_scan_on_launch: bool,
    #[serde(default)]
    pub advanced_warning_seen: bool,
    #[serde(default)]
    pub update_warning_seen: bool,
    #[serde(default)]
    pub last_selected_game_id: Option<String>,
}

fn default_source_filter() -> String {
    "all".to_string()
}

fn default_language() -> String {
    "en".to_string()
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            source_filter: default_source_filter(),
            show_hidden_games: false,
            language: default_language(),
            close_after_launch: false,
            disable_scan_on_launch: false,
            advanced_warning_seen: false,
            update_warning_seen: false,
            last_selected_game_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default = "default_config_version")]
    pub version: u32,
    #[serde(default)]
    pub game_settings: BTreeMap<String, GameSettings>,
    #[serde(default)]
    pub manual_games: Vec<GameEntry>,
    #[serde(default)]
    pub hidden_games: Vec<String>,
    #[serde(default)]
    pub statistics: Statistics,
    #[serde(default)]
    pub ui: UiConfig,
}

fn default_config_version() -> u32 {
    CONFIG_VERSION
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            game_settings: BTreeMap::new(),
            manual_games: Vec::new(),
            hidden_games: Vec::new(),
            statistics: Statistics::default(),
            ui: UiConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn normalized(mut self) -> Self {
        self.version = CONFIG_VERSION;

        for settings in self.game_settings.values_mut() {
            *settings = settings.clone().normalized();
        }

        for (idx, game) in self.manual_games.iter_mut().enumerate() {
            let exe = game
                .manual_exe
                .clone()
                .or_else(|| game.executable_path.clone())
                .unwrap_or_default();
            if game.app_id.trim().is_empty() {
                game.app_id = format!("manual_{}", idx + 1);
            }
            game.source = GameSource::Manual;
            game.source_id = Some(game.app_id.clone());
            if game.name.trim().is_empty() {
                game.name = if !exe.is_empty() {
                    crate::models::game::infer_game_name_from_exe(&exe)
                } else {
                    format!("Manual Game {}", idx + 1)
                };
            }
            if game
                .install_dir
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
                && !exe.is_empty()
            {
                game.install_dir = std::path::Path::new(&exe)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string());
            }
            game.executable_path = if exe.is_empty() { None } else { Some(exe.clone()) };
            game.manual_exe = if exe.is_empty() { None } else { Some(exe.clone()) };
            if game.icon_path.is_none() && !exe.is_empty() {
                game.icon_path = Some(exe);
            }
            game.is_manual = true;
            game.confidence = 110;
            game.launch.strategy = "directExe".to_string();
            game.settings = game.settings.clone().normalized();

            self.game_settings
                .entry(game.app_id.clone())
                .or_insert_with(|| game.settings.clone());
        }

        if !self.statistics.total_ram_freed_mb.is_finite() || self.statistics.total_ram_freed_mb < 0.0
        {
            self.statistics.total_ram_freed_mb = 0.0;
        }
        for stats in self.statistics.per_game.values_mut() {
            if !stats.ram_freed_mb.is_finite() || stats.ram_freed_mb < 0.0 {
                stats.ram_freed_mb = 0.0;
            }
        }

        self.ui.source_filter = normalize_source_filter(&self.ui.source_filter);
        self.ui.language = resolve_language(&self.ui.language).to_string();

        self
    }

    pub fn get_game_settings(&self, app_id: &str) -> GameSettings {
        self.game_settings
            .get(app_id)
            .cloned()
            .unwrap_or_default()
            .normalized()
    }

    pub fn set_game_settings(&mut self, app_id: &str, settings: GameSettings) {
        self.game_settings
            .insert(app_id.to_string(), settings.normalized());
    }

    pub fn is_hidden(&self, app_id: &str) -> bool {
        self.hidden_games.iter().any(|id| id == app_id)
    }

    pub fn toggle_game_hidden(&mut self, app_id: &str) -> bool {
        if let Some(pos) = self.hidden_games.iter().position(|id| id == app_id) {
            self.hidden_games.remove(pos);
            false
        } else {
            self.hidden_games.push(app_id.to_string());
            true
        }
    }

    pub fn add_manual_game(&mut self, game: GameEntry) {
        self.game_settings
            .insert(game.app_id.clone(), game.settings.clone().normalized());
        self.manual_games.push(game);
    }

    pub fn remove_manual_game(&mut self, app_id: &str) -> bool {
        let before = self.manual_games.len();
        self.manual_games.retain(|g| g.app_id != app_id);
        if self.manual_games.len() != before {
            self.game_settings.remove(app_id);
            self.statistics.per_game.remove(app_id);
            true
        } else {
            false
        }
    }

    pub fn record_launch(&mut self, app_id: &str, ram_freed_mb: f64) {
        let delta = if ram_freed_mb.is_finite() && ram_freed_mb > 0.0 {
            ram_freed_mb
        } else {
            0.0
        };
        self.statistics.total_launches += 1;
        self.statistics.total_ram_freed_mb += delta;

        let entry = self
            .statistics
            .per_game
            .entry(app_id.to_string())
            .or_default();
        entry.launches += 1;
        entry.ram_freed_mb += delta;
        entry.last_launched = Some(chrono::Utc::now().to_rfc3339());
    }

    pub fn reset_statistics(&mut self) {
        self.statistics = Statistics::default();
    }
}
