pub mod config_store;
pub mod scan_cache;
pub mod session_logger;

use std::path::PathBuf;

/// Returns the Game Optima user data directory (`%APPDATA%\gameoptima`),
/// matching the Electron app's `app.getPath('userData')` so all existing
/// configs, statistics, scan caches, MFT caches, and logs carry over seamlessly.
pub fn user_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("gameoptima");
    let _ = std::fs::create_dir_all(&dir);
    dir
}
