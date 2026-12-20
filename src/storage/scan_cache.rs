use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::game::GameEntry;
use crate::storage::user_data_dir;

pub const CACHE_FILE_NAME: &str = "gameoptima_cache.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedGamesPayload {
    pub timestamp: Option<String>,
    pub games: Vec<GameEntry>,
}

pub fn cache_file_path_in(dir: &Path) -> PathBuf {
    dir.join(CACHE_FILE_NAME)
}

pub fn load_cache_from_dir(dir: &Path) -> Option<CachedGamesPayload> {
    let path = cache_file_path_in(dir);
    let raw = fs::read_to_string(path).ok()?;
    let parsed: CachedGamesPayload = serde_json::from_str(&raw).ok()?;
    Some(parsed)
}

pub fn save_cache_to_dir(dir: &Path, games: &[GameEntry]) -> bool {
    let _ = fs::create_dir_all(dir);
    let payload = CachedGamesPayload {
        timestamp: Some(chrono::Utc::now().to_rfc3339()),
        games: games.to_vec(),
    };
    match serde_json::to_string(&payload) {
        Ok(json) => fs::write(cache_file_path_in(dir), json).is_ok(),
        Err(_) => false,
    }
}

pub fn load_cache() -> Option<CachedGamesPayload> {
    load_cache_from_dir(&user_data_dir())
}

pub fn save_cache(games: &[GameEntry]) -> bool {
    save_cache_to_dir(&user_data_dir(), games)
}

pub fn remove_game_from_cache(app_id: &str) {
    if let Some(mut cached) = load_cache() {
        cached.games.retain(|g| g.app_id != app_id);
        let _ = save_cache(&cached.games);
    }
}
