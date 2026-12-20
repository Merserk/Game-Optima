use std::collections::HashMap;

use crate::models::game::{normalize_path, source_app_id, GameEntry, GameSource, LaunchModel};
use crate::platform::game_registry::{query_ubisoft_installs, UninstallEntry};
use crate::providers::ScanContext;

pub fn scan_ubisoft_games(context: &ScanContext) -> Vec<GameEntry> {
    let mut uninstall_by_install: HashMap<String, &UninstallEntry> = HashMap::new();
    for entry in &context.uninstall_entries {
        let publisher = entry.publisher.as_deref().unwrap_or("").to_lowercase();
        if !publisher.contains("ubisoft") {
            continue;
        }
        let loc = normalize_path(
            entry
                .raw_install_location
                .as_deref()
                .or(entry.install_location.as_deref()),
        );
        if let Some(loc_key) = loc {
            uninstall_by_install.insert(loc_key, entry);
        }
    }

    let installs = query_ubisoft_installs();
    let mut games = Vec::new();

    for install in installs {
        let source_id = if install.id.is_empty() {
            None
        } else {
            Some(install.id.clone())
        };
        let norm_install = normalize_path(install.install_dir.as_deref());
        let matched = norm_install
            .as_ref()
            .and_then(|k| uninstall_by_install.get(k).copied());

        let name = matched
            .map(|e| e.display_name.clone())
            .unwrap_or_else(|| match &source_id {
                Some(id) => format!("Ubisoft Game {id}"),
                None => "Ubisoft Game".to_string(),
            });
        let executable_path = matched.and_then(|e| e.executable_path.clone());
        let icon_path = executable_path
            .clone()
            .or_else(|| matched.and_then(|e| e.display_icon.clone()));

        let app_id = source_app_id(
            GameSource::Ubisoft,
            source_id.as_deref(),
            &format!(
                "{}|{}",
                install.key_path,
                install.install_dir.as_deref().unwrap_or("")
            ),
        );

        let launch = if let Some(ref sid) = source_id {
            LaunchModel {
                strategy: "uri".to_string(),
                uri: Some(format!("uplay://launch/{sid}/0")),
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
                command_path: None,
                args: Vec::new(),
            }
        };

        let mut game = GameEntry::with_defaults(app_id, name, GameSource::Ubisoft);
        game.source_id = source_id.clone();
        game.install_dir = install.install_dir;
        game.executable_path = executable_path;
        game.icon_path = icon_path;
        game.launch = launch;
        game.confidence = if source_id.is_some() { 82 } else { 70 };
        games.push(game);
    }

    games
}
