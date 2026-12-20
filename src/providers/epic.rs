use std::fs;
use std::path::Path;

use crate::models::game::{source_app_id, GameEntry, GameSource, LaunchModel};
use crate::platform::mft_index::{mft_file_exists, mft_list_dir};

fn epic_manifest_dir() -> String {
    let program_data =
        std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    Path::new(&program_data)
        .join("Epic")
        .join("EpicGamesLauncher")
        .join("Data")
        .join("Manifests")
        .to_string_lossy()
        .to_string()
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

pub fn scan_epic_games() -> Vec<GameEntry> {
    let root = epic_manifest_dir();
    if !mft_file_exists(&root) {
        return Vec::new();
    }

    let mut games = Vec::new();
    for entry in mft_list_dir(&root) {
        if entry.is_dir || !entry.name.to_lowercase().ends_with(".item") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&entry.full_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };

        let get_str = |k: &str| {
            manifest
                .get(k)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
        };

        let Some(name) = get_str("DisplayName")
            .or_else(|| get_str("AppName"))
            .or_else(|| get_str("CatalogItemId"))
        else {
            continue;
        };
        let Some(install_location) = get_str("InstallLocation") else {
            continue;
        };

        let app_name_field = get_str("AppName");
        let app_name = app_name_field
            .clone()
            .or_else(|| get_str("CatalogItemId"))
            .or_else(|| get_str("ArtifactId"))
            .unwrap_or_else(|| name.clone());

        let app_id = source_app_id(
            GameSource::Epic,
            Some(&app_name),
            &format!("{name}|{install_location}"),
        );

        let executable_path = get_str("LaunchExecutable").and_then(|rel| {
            let candidate = Path::new(&install_location)
                .join(rel)
                .to_string_lossy()
                .to_string();
            if mft_file_exists(&candidate) {
                Some(candidate)
            } else {
                None
            }
        });

        let launch = if let Some(ref an) = app_name_field {
            LaunchModel {
                strategy: "uri".to_string(),
                uri: Some(format!(
                    "com.epicgames.launcher://apps/{}?action=launch&silent=true",
                    percent_encode_component(an)
                )),
                command_path: None,
                args: Vec::new(),
            }
        } else {
            LaunchModel {
                strategy: if executable_path.is_some() {
                    "directExe".to_string()
                } else {
                    "launcherCommand".to_string()
                },
                uri: None,
                command_path: Some(
                    "C:\\Program Files (x86)\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe"
                        .to_string(),
                ),
                args: Vec::new(),
            }
        };

        let mut game = GameEntry::with_defaults(app_id, name, GameSource::Epic);
        game.source_id = Some(app_name);
        game.install_dir = Some(install_location);
        game.icon_path = executable_path.clone();
        game.executable_path = executable_path;
        game.launch = launch;
        game.confidence = 88;
        games.push(game);
    }

    games
}
