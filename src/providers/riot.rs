use std::fs;
use std::path::Path;

use crate::models::game::{
    clean_quoted, normalize_path, source_app_id, GameEntry, GameSource, LaunchModel,
};
use crate::platform::game_registry::read_riot_client_path;
use crate::platform::mft_index::{
    mft_file_exists, mft_find_exes_under_dir, mft_is_directory, mft_is_file, mft_list_dir,
};
use crate::providers::uninstall_scanner::scan_uninstall_by_source;
use crate::providers::ScanContext;

#[derive(Default, Debug)]
pub struct RiotProductMeta {
    pub product_name: Option<String>,
    pub product_id: Option<String>,
    pub install_full_path: Option<String>,
    pub install_root: Option<String>,
    pub install_path: Option<String>,
    pub product_dependency: Option<String>,
    pub patchline: Option<String>,
    pub shortcut_name: Option<String>,
}

fn yaml_field(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.len() > key.len()
            && trimmed.is_char_boundary(key.len())
            && trimmed[..key.len()].eq_ignore_ascii_case(key)
            && trimmed.as_bytes()[key.len()] == b':'
        {
            let rest = trimmed[key.len() + 1..].trim();
            if rest.is_empty() {
                continue;
            }
            let cleaned = clean_quoted(rest);
            return if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            };
        }
    }
    None
}

pub fn parse_product_settings_yaml(content: &str) -> RiotProductMeta {
    RiotProductMeta {
        product_name: yaml_field(content, "product_name"),
        product_id: yaml_field(content, "product_id"),
        install_full_path: yaml_field(content, "product_install_full_path"),
        install_root: yaml_field(content, "product_install_root"),
        install_path: yaml_field(content, "product_install_path"),
        product_dependency: yaml_field(content, "product_dependency"),
        patchline: yaml_field(content, "patchline"),
        shortcut_name: yaml_field(content, "shortcut_name"),
    }
}

fn split_metadata_key(value: &str) -> (Option<String>, Option<String>) {
    let raw = clean_quoted(value);
    if raw.is_empty() {
        return (None, None);
    }
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() < 2 {
        return (Some(raw), None);
    }
    let product_id = parts[..parts.len() - 1].join(".");
    let patchline = parts[parts.len() - 1].to_string();
    (
        Some(if product_id.is_empty() { raw } else { product_id }),
        if patchline.is_empty() {
            None
        } else {
            Some(patchline)
        },
    )
}

fn derive_riot_name(meta: &RiotProductMeta, fallback_key: &str) -> String {
    if let Some(ref name) = meta.product_name {
        if !name.is_empty() {
            return name.clone();
        }
    }
    if let Some(ref shortcut) = meta.shortcut_name {
        let trimmed = shortcut
            .strip_suffix(".lnk")
            .or_else(|| shortcut.strip_suffix(".LNK"))
            .unwrap_or(shortcut)
            .trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    split_metadata_key(fallback_key)
        .0
        .unwrap_or_else(|| {
            if fallback_key.is_empty() {
                "Riot Game".to_string()
            } else {
                fallback_key.to_string()
            }
        })
}

fn executable_preference_score(file_path: &str) -> i32 {
    let normalized = file_path.to_lowercase().replace('/', "\\");
    let base = Path::new(&normalized)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    let mut score = 0i32;
    if base.ends_with("-win64-shipping.exe") || base.ends_with("shipping.exe") {
        score += 100;
    }
    if normalized.contains("\\binaries\\win64\\") {
        score += 40;
    }
    if normalized.contains("\\live\\") {
        score += 15;
    }
    if ["launcher", "helper", "crashpad", "installer", "setup", "unins", "riotclient"]
        .iter()
        .any(|tok| base.contains(tok))
    {
        score -= 60;
    }
    if base.ends_with("lion.exe") {
        score -= 10;
    }
    score -= normalized.split('\\').count() as i32;
    score
}

fn find_executable_in_dir(dir_path: &str) -> Option<String> {
    if dir_path.is_empty() || !mft_file_exists(dir_path) {
        return None;
    }
    let mut executables = mft_find_exes_under_dir(dir_path, 5);
    if executables.is_empty() {
        return None;
    }
    executables.sort_by(|a, b| executable_preference_score(b).cmp(&executable_preference_score(a)));
    executables.into_iter().next()
}

fn resolve_riot_executable(meta: &RiotProductMeta) -> Option<String> {
    if let Some(ref full) = meta.install_full_path {
        if mft_file_exists(full) {
            if mft_is_file(full) && full.to_lowercase().ends_with(".exe") {
                return Some(full.clone());
            }
            if mft_is_directory(full) {
                if let Some(found) = find_executable_in_dir(full) {
                    return Some(found);
                }
            }
        }
    }

    if let (Some(root), Some(rel)) = (&meta.install_root, &meta.install_path) {
        let candidate = Path::new(root).join(rel).to_string_lossy().to_string();
        if mft_file_exists(&candidate) {
            if mft_is_file(&candidate) && candidate.to_lowercase().ends_with(".exe") {
                return Some(candidate);
            }
            if mft_is_directory(&candidate) {
                if let Some(found) = find_executable_in_dir(&candidate) {
                    return Some(found);
                }
            }
        }
        let with_exe = format!("{candidate}.exe");
        if mft_file_exists(&with_exe) {
            return Some(with_exe);
        }
    }

    if let Some(ref root) = meta.install_root {
        if mft_file_exists(root) {
            for name in ["VALORANT.exe", "LeagueClient.exe", "RiotClientServices.exe"] {
                let candidate = Path::new(root).join(name).to_string_lossy().to_string();
                if mft_file_exists(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

fn resolve_riot_install_dir(meta: &RiotProductMeta, exe_path: Option<&str>) -> Option<String> {
    if let Some(ref full) = meta.install_full_path {
        if mft_file_exists(full) {
            if mft_is_directory(full) {
                return Some(full.clone());
            }
            if mft_is_file(full) {
                return Path::new(full)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string());
            }
        }
    }
    if let Some(ref root) = meta.install_root {
        return Some(root.clone());
    }
    exe_path.and_then(|p| Path::new(p).parent().map(|d| d.to_string_lossy().to_string()))
}

fn metadata_root() -> String {
    let program_data =
        std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    Path::new(&program_data)
        .join("Riot Games")
        .join("Metadata")
        .to_string_lossy()
        .to_string()
}

fn is_product_settings_yaml_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with("product_settings.yaml") || lower.ends_with("product_settings.yml")
}

fn resolve_product_settings_path(dir_path: &str) -> Option<String> {
    let direct = Path::new(dir_path)
        .join("product_settings.yaml")
        .to_string_lossy()
        .to_string();
    if mft_file_exists(&direct) {
        return Some(direct);
    }
    mft_list_dir(dir_path)
        .into_iter()
        .find(|e| !e.is_dir && is_product_settings_yaml_name(&e.name))
        .map(|e| e.full_path)
}

fn paths_overlap(a: Option<&str>, b: Option<&str>) -> bool {
    let (Some(l), Some(r)) = (normalize_path(a), normalize_path(b)) else {
        return false;
    };
    l == r || l.starts_with(&format!("{r}\\")) || r.starts_with(&format!("{l}\\"))
}

fn has_riot_match(candidate: &GameEntry, games: &[GameEntry]) -> bool {
    games.iter().any(|g| {
        paths_overlap(candidate.install_dir.as_deref(), g.install_dir.as_deref())
            || paths_overlap(
                candidate.executable_path.as_deref(),
                g.executable_path.as_deref(),
            )
            || candidate.name.trim().eq_ignore_ascii_case(g.name.trim())
    })
}

pub fn scan_riot_games(context: &ScanContext) -> Vec<GameEntry> {
    let mut games = scan_riot_metadata_only();

    let fallback = scan_uninstall_by_source(
        GameSource::Riot,
        &["riot games", "riot forge"],
        78,
        &context.uninstall_entries,
    );
    for game in fallback {
        if !has_riot_match(&game, &games) {
            games.push(game);
        }
    }

    games
}

/// Builds Riot Client CLI arguments for launching a Riot product.
///
/// Modern Riot Client builds push `keystone.client.feature_flags.autoLaunch.disabled = true`,
/// causing `--launch-product=<id> --launch-patchline=live` to stop on the Riot Client "Play" page.
/// Using Riot Client's own registered external-app launch flag (`--discord-launch-product=<product>`)
/// for supported live products triggers an immediate game launch whether Riot Client is closed
/// or already open, without needing to manually click Play.
pub fn build_riot_launch_args(source_id: &str, patchline: &str) -> Vec<String> {
    let trimmed_id = source_id.trim();
    if trimmed_id.is_empty() {
        return Vec::new();
    }
    let trimmed_patchline = patchline.trim();
    let effective_patchline = if trimmed_patchline.is_empty() {
        "live"
    } else {
        trimmed_patchline
    };

    if effective_patchline.eq_ignore_ascii_case("live") {
        let direct_product = match trimmed_id.to_ascii_lowercase().as_str() {
            "valorant" => Some("valorant"),
            "league_of_legends" => Some("league_of_legends"),
            "teamfighttactics" | "tft" => Some("tft"),
            "lion" | "2xko" => Some("2xko"),
            _ => None,
        };
        if let Some(prod) = direct_product {
            return vec![format!("--discord-launch-product={prod}")];
        }
    }

    vec![
        format!("--launch-product={trimmed_id}"),
        format!("--launch-patchline={effective_patchline}"),
    ]
}

pub fn scan_riot_metadata_only() -> Vec<GameEntry> {
    let root = metadata_root();
    let mut games = Vec::new();
    if !mft_file_exists(&root) {
        return games;
    }

    let launcher_path = read_riot_client_path();

    for entry in mft_list_dir(&root) {
        if !entry.is_dir {
            continue;
        }
        let Some(yaml_path) = resolve_product_settings_path(&entry.full_path) else {
            continue;
        };
        let Ok(content) = fs::read_to_string(&yaml_path) else {
            continue;
        };
        let parsed = parse_product_settings_yaml(&content);
        let (inferred_id, inferred_patch) = split_metadata_key(&entry.name);
        let source_id = parsed
            .product_id
            .clone()
            .or(inferred_id)
            .unwrap_or_else(|| entry.name.clone());
        let patchline = parsed
            .patchline
            .clone()
            .or(inferred_patch)
            .unwrap_or_else(|| "live".to_string());

        let executable_path = resolve_riot_executable(&parsed);
        if executable_path.is_none() {
            continue;
        }

        let install_dir = resolve_riot_install_dir(&parsed, executable_path.as_deref());
        let name = derive_riot_name(&parsed, &entry.name);
        let app_id = source_app_id(
            GameSource::Riot,
            Some(&source_id),
            &format!("{}|{name}", entry.name),
        );

        let launch = if let Some(ref lp) = launcher_path {
            LaunchModel {
                strategy: "launcherCommand".to_string(),
                uri: None,
                command_path: Some(lp.clone()),
                args: build_riot_launch_args(&source_id, &patchline),
            }
        } else {
            LaunchModel {
                strategy: "directExe".to_string(),
                uri: None,
                command_path: None,
                args: Vec::new(),
            }
        };

        let mut game = GameEntry::with_defaults(app_id, name, GameSource::Riot);
        game.source_id = Some(source_id);
        game.install_dir = install_dir;
        game.icon_path = executable_path.clone();
        game.executable_path = executable_path;
        game.launch = launch;
        game.confidence = 90;
        games.push(game);
    }

    games
}

#[cfg(test)]
mod tests {
    use super::build_riot_launch_args;

    #[test]
    fn builds_direct_launch_args_for_live_riot_products_and_preserves_pbe() {
        assert_eq!(
            build_riot_launch_args("valorant", "live"),
            vec!["--discord-launch-product=valorant"]
        );
        assert_eq!(
            build_riot_launch_args("league_of_legends", "live"),
            vec!["--discord-launch-product=league_of_legends"]
        );
        assert_eq!(
            build_riot_launch_args("teamfighttactics", "live"),
            vec!["--discord-launch-product=tft"]
        );
        assert_eq!(
            build_riot_launch_args("lion", "live"),
            vec!["--discord-launch-product=2xko"]
        );
        assert_eq!(
            build_riot_launch_args("valorant", "pbe"),
            vec!["--launch-product=valorant", "--launch-patchline=pbe"]
        );
        assert_eq!(
            build_riot_launch_args("bacon", "live"),
            vec!["--launch-product=bacon", "--launch-patchline=live"]
        );
    }
}
