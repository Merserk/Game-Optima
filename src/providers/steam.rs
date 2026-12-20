use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::models::game::{GameEntry, GameSource, LaunchModel};
use crate::platform::game_registry::sanitize_display_icon;
use crate::platform::icon_loader::find_primary_game_executable;
use crate::platform::mft_index::{mft_file_exists, mft_list_dir};
use crate::platform::registry::reg_read_value;

const REGISTRY_KEY: &str = "HKCU\\Software\\Valve\\Steam";
const REGISTRY_VALUE: &str = "SteamPath";
const VDF_FILENAME: &str = "libraryfolders.vdf";
const ACF_PREFIX: &str = "appmanifest_";
const ACF_SUFFIX: &str = ".acf";

const BANNER_TYPES: &[&str] = &["_library_600x900.jpg", "_header.jpg", "_library_hero.jpg"];
const BANNER_DIR_TYPES: &[&str] = &[
    "library_hero.jpg",
    "header.jpg",
    "library_600x900.jpg",
    "library_hero_blur.jpg",
];
const ICON_DIR_PRIORITY: &[&str] = &[
    "icon.png",
    "icon.jpg",
    "icon.jpeg",
    "capsule_sm_120.png",
    "capsule_sm_120.jpg",
];

fn normalize_steam_path(raw: &str) -> String {
    raw.trim().replace('/', "\\")
}

pub fn get_steam_path() -> Option<String> {
    if let Some(raw) = reg_read_value(REGISTRY_KEY, REGISTRY_VALUE) {
        let parsed = normalize_steam_path(&raw);
        if !parsed.is_empty() && mft_file_exists(&parsed) {
            return Some(parsed);
        }
    }

    for candidate in ["C:\\Program Files (x86)\\Steam", "C:\\Program Files\\Steam"] {
        if mft_file_exists(candidate) {
            return Some(candidate.to_string());
        }
    }

    None
}

fn vdf_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)"path"\s+"([^"]+)""#).unwrap())
}

pub fn parse_library_folders(steam_path: &str) -> Vec<String> {
    if steam_path.is_empty() {
        return Vec::new();
    }

    let mut libraries = Vec::new();
    let mut seen = HashSet::new();

    let primary = Path::new(steam_path)
        .join("steamapps")
        .to_string_lossy()
        .to_string();
    if mft_file_exists(&primary) && seen.insert(primary.to_lowercase()) {
        libraries.push(primary);
    }

    let vdf_path = Path::new(steam_path).join("steamapps").join(VDF_FILENAME);
    let vdf_str = vdf_path.to_string_lossy().to_string();
    if !mft_file_exists(&vdf_str) {
        return libraries;
    }

    let Ok(content) = fs::read_to_string(&vdf_path) else {
        return libraries;
    };

    for caps in vdf_path_regex().captures_iter(&content) {
        if let Some(m) = caps.get(1) {
            let normalized = normalize_steam_path(m.as_str()).replace("\\\\", "\\");
            let steamapps = Path::new(&normalized)
                .join("steamapps")
                .to_string_lossy()
                .to_string();
            if mft_file_exists(&steamapps) && seen.insert(steamapps.to_lowercase()) {
                libraries.push(steamapps);
            }
        }
    }

    libraries
}

fn is_image_file(file_name: &str) -> bool {
    matches!(
        Path::new(file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("jpg" | "jpeg" | "png" | "webp")
    )
}

fn get_image_files_in_dir(dir_path: &str) -> Vec<String> {
    if !mft_file_exists(dir_path) {
        return Vec::new();
    }
    let mut files: Vec<String> = mft_list_dir(dir_path)
        .into_iter()
        .filter(|e| !e.is_dir && is_image_file(&e.name))
        .map(|e| e.full_path)
        .collect();
    files.sort_by(|a, b| {
        let ba = Path::new(a)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let bb = Path::new(b)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        ba.cmp(&bb)
    });
    files
}

fn get_local_banner_path(steam_path: &str, app_id: &str) -> Option<String> {
    let base = Path::new(steam_path).join("appcache").join("librarycache");
    for suffix in BANNER_TYPES {
        let candidate = base.join(format!("{app_id}{suffix}"));
        let s = candidate.to_string_lossy().to_string();
        if mft_file_exists(&s) {
            return Some(s);
        }
    }

    let app_dir = base.join(app_id);
    for file_name in BANNER_DIR_TYPES {
        let candidate = app_dir.join(file_name);
        let s = candidate.to_string_lossy().to_string();
        if mft_file_exists(&s) {
            return Some(s);
        }
    }

    get_image_files_in_dir(&app_dir.to_string_lossy())
        .into_iter()
        .next()
}

fn get_steam_registry_icon(app_id: &str) -> Option<String> {
    for root in [
        "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
        "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    ] {
        let key = format!("{root}\\Steam App {app_id}");
        if let Some(raw) = reg_read_value(&key, "DisplayIcon")
            && let Some(clean) = sanitize_display_icon(Some(&raw))
            && (mft_file_exists(&clean) || Path::new(&clean).exists())
        {
            return Some(clean);
        }
    }
    None
}

fn get_local_icon_path(steam_path: &str, app_id: &str) -> Option<String> {
    if let Some(reg_ico) = get_steam_registry_icon(app_id) {
        return Some(reg_ico);
    }

    let base = Path::new(steam_path).join("appcache").join("librarycache");
    for suffix in ["_icon.png", "_icon.jpg", "_capsule_sm_120.jpg"] {
        let candidate = base.join(format!("{app_id}{suffix}"));
        let s = candidate.to_string_lossy().to_string();
        if mft_file_exists(&s) {
            return Some(s);
        }
    }

    let app_dir = base.join(app_id);
    for file_name in ICON_DIR_PRIORITY {
        let candidate = app_dir.join(file_name);
        let s = candidate.to_string_lossy().to_string();
        if mft_file_exists(&s) {
            return Some(s);
        }
    }

    let images = get_image_files_in_dir(&app_dir.to_string_lossy());
    if let Some(preferred) = images.iter().find(|p| {
        let base_name = Path::new(p)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        base_name.contains("icon")
            || (!base_name.contains("logo")
                && !base_name.contains("hero")
                && !base_name.contains("header")
                && !base_name.contains("600x900")
                && !base_name.contains("capsule"))
    }) {
        return Some(preferred.clone());
    }

    if let Some(first) = images.into_iter().next() {
        return Some(first);
    }

    get_local_banner_path(steam_path, app_id)
}

fn extract_acf_value(content: &str, key: &str) -> Option<String> {
    let bytes = content.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let rel_open = content[pos..].find('"')?;
        let key_start = pos + rel_open + 1;
        let rel_close = content[key_start..].find('"')?;
        let key_end = key_start + rel_close;
        let found_key = &content[key_start..key_end];

        let mut after = key_end + 1;
        let ws_start = after;
        let mut crossed_newline = false;
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            if bytes[after] == b'\n' || bytes[after] == b'\r' {
                crossed_newline = true;
            }
            after += 1;
        }

        if after > ws_start && after < bytes.len() && bytes[after] == b'"' {
            let val_start = after + 1;
            if let Some(rel_val_end) = content[val_start..].find('"') {
                let val_end = val_start + rel_val_end;
                if found_key.eq_ignore_ascii_case(key) && rel_val_end > 0 {
                    return Some(content[val_start..val_end].to_string());
                }
                if !crossed_newline {
                    pos = val_end + 1;
                    continue;
                }
            }
        }

        pos = key_end + 1;
    }
    None
}

pub fn parse_acf(acf_path: &str, library_path: &str, steam_path: &str) -> Option<GameEntry> {
    let content = fs::read_to_string(acf_path).ok()?;
    let app_id = extract_acf_value(&content, "appid")?;
    let name = extract_acf_value(&content, "name")?;
    let install_dir_name = extract_acf_value(&content, "installdir")?;

    let lowered = name.to_lowercase();
    if lowered.contains("steamworks") || lowered.contains("redistribut") {
        return None;
    }

    let install_dir = Path::new(library_path)
        .join("common")
        .join(&install_dir_name)
        .to_string_lossy()
        .to_string();
    if !mft_file_exists(&install_dir) {
        return None;
    }

    let executable_path = find_primary_game_executable(&install_dir, &name);
    let uri = format!("steam://rungameid/{app_id}");
    let mut game = GameEntry::with_defaults(app_id.clone(), name, GameSource::Steam);
    game.source_id = Some(app_id.clone());
    game.install_dir = Some(install_dir);
    game.executable_path = executable_path.clone();
    game.launch_uri = Some(uri.clone());
    game.banner_path = get_local_banner_path(steam_path, &app_id);
    // Keep Steam's registry .ico / square cache as icon_path fallback while executable_path
    // is prioritized first by the icon loader for direct 256x256 PE extraction.
    game.icon_path = get_local_icon_path(steam_path, &app_id).or(executable_path);
    game.launch = LaunchModel {
        strategy: "uri".to_string(),
        uri: Some(uri),
        command_path: None,
        args: Vec::new(),
    };
    game.confidence = 100;
    Some(game)
}

pub fn scan_steam_games() -> Vec<GameEntry> {
    let Some(steam_path) = get_steam_path() else {
        return Vec::new();
    };

    let libraries = parse_library_folders(&steam_path);
    let mut deduped: HashMap<String, GameEntry> = HashMap::new();

    for library_path in libraries {
        for entry in mft_list_dir(&library_path) {
            if entry.is_dir {
                continue;
            }
            if !entry.name.starts_with(ACF_PREFIX) || !entry.name.ends_with(ACF_SUFFIX) {
                continue;
            }
            if let Some(game) = parse_acf(&entry.full_path, &library_path, &steam_path) {
                deduped.entry(game.app_id.clone()).or_insert(game);
            }
        }
    }

    let mut games: Vec<GameEntry> = deduped.into_values().collect();
    games.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_acf_value_parses_vdf_pairs_case_insensitively() {
        let sample = r#"
"AppState"
{
	"other"		"appid"
	"AppID"		"2074920"
	"name"		"The First Descendant"
	"installdir"		"The First Descendant"
}
"#;
        assert_eq!(extract_acf_value(sample, "appid").as_deref(), Some("2074920"));
        assert_eq!(
            extract_acf_value(sample, "name").as_deref(),
            Some("The First Descendant")
        );
        assert_eq!(
            extract_acf_value(sample, "installdir").as_deref(),
            Some("The First Descendant")
        );
        assert_eq!(extract_acf_value(sample, "missing"), None);
    }
}
