use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::models::game::{source_app_id, GameEntry, GameSource, LaunchModel};
use crate::platform::mft_index::{mft_file_exists, mft_find_by_name};

const GAMING_EXECUTABLE: &str = "gamelaunchhelper.exe";
const XBOX_LIVE_PROTOCOL: &str = "ms-xbl-";
const STORE_ARTIFACT_PATH: &str = "c:\\program files\\windowsapps";

fn extract_regex(xml: &str, re: &Regex) -> Option<String> {
    re.captures(xml)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty())
}

fn identity_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<Identity[^>]*\bName\s*=\s*"([^"]+)""#).unwrap())
}

fn identity_publisher_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<Identity[^>]*\bPublisher\s*=\s*"([^"]+)""#).unwrap())
}

fn app_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)<Application[^>]*\bId\s*=\s*"([^"]+)""#).unwrap())
}

fn display_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<DisplayName[^>]*>([^<]+)</DisplayName>").unwrap())
}

fn logo_regexes() -> &'static [Regex; 4] {
    static RES: OnceLock<[Regex; 4]> = OnceLock::new();
    RES.get_or_init(|| {
        [
            Regex::new(r#"(?i)<[^:]*:?VisualElements[^>]*\bSquare310x310Logo\s*=\s*"([^"]*)""#)
                .unwrap(),
            Regex::new(r#"(?i)<[^:]*:?VisualElements[^>]*\bSquare150x150Logo\s*=\s*"([^"]*)""#)
                .unwrap(),
            Regex::new(r#"(?i)<[^:]*:?VisualElements[^>]*\bSquare44x44Logo\s*=\s*"([^"]*)""#)
                .unwrap(),
            Regex::new(r#"(?i)<[^:]*:?VisualElements[^>]*\bLogo\s*=\s*"([^"]*)""#).unwrap(),
        ]
    })
}

fn extract_logo_path(xml: &str) -> Option<String> {
    for re in logo_regexes() {
        if let Some(val) = extract_regex(xml, re) {
            return Some(val);
        }
    }
    None
}

/// Derives Windows PackageFamilyName: `IdentityName + "_" + crockford_base32(sha256(utf16le(publisher))[0..8])`.
pub fn derive_package_family_name(identity_name: &str, publisher: Option<&str>) -> String {
    let Some(pub_str) = publisher.filter(|s| !s.is_empty()) else {
        return identity_name.to_string();
    };

    let mut utf16_bytes = Vec::with_capacity(pub_str.len() * 2);
    for unit in pub_str.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }

    let hash = Sha256::digest(&utf16_bytes);
    let mut bits: u64 = 0;
    for &b in &hash[..8] {
        bits = (bits << 8) | (b as u64);
    }

    const ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut encoded = String::with_capacity(13);
    for i in (0..=12).rev() {
        let idx = ((bits >> (i * 5)) & 0x1F) as usize;
        encoded.push(ALPHABET[idx] as char);
    }

    format!("{identity_name}_{encoded}")
}

fn is_xbox_game(manifest_content: &str) -> bool {
    let lower = manifest_content.to_lowercase();
    lower.contains(GAMING_EXECUTABLE) || lower.contains(XBOX_LIVE_PROTOCOL)
}

fn is_excluded_xbox_package(name: &str, install_path: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let lower = name.to_lowercase();
    if lower.contains("microsoft.xbox")
        || lower.contains("gamingapp")
        || lower.contains("xboxgamecallableui")
    {
        return true;
    }
    let path_lower = install_path.to_lowercase();
    path_lower.contains("c:\\windows") || path_lower.contains(STORE_ARTIFACT_PATH)
}

fn cleanup_name(name: &str) -> String {
    name.replace("Minecraft.Launcher", "Minecraft Launcher")
        .replace("CallofDuty", "Call of Duty® Modern Warfare 2")
        .replace("HelloNeighbor2", "Hello Neighbor 2 Alpha 1")
        .replace("tinyBuildGames.", "")
        .trim()
        .to_string()
}

fn resolve_icon_path(manifest_dir: &Path, logo_path: Option<&str>) -> Option<String> {
    let logo = logo_path?;
    let clean = logo.trim_start_matches(['\\', '/']);
    let full = manifest_dir.join(clean);
    let full_str = full.to_string_lossy().to_string();

    let ext = full
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"));
    let base = match &ext {
        Some(e) => full_str[..full_str.len() - e.len()].to_string(),
        None => full_str.clone(),
    };
    let actual_ext = ext.as_deref().unwrap_or(".png");

    // Prefer highest-DPI scaled tiles first (.scale-400 -> .scale-200 -> .scale-150 -> .scale-125)
    for scale in [".scale-400", ".scale-200", ".scale-150", ".scale-125"] {
        let candidate = format!("{base}{scale}{actual_ext}");
        if mft_file_exists(&candidate) {
            return Some(candidate);
        }
    }

    if mft_file_exists(&full_str) {
        return Some(full_str);
    }

    let scale100 = format!("{base}.scale-100{actual_ext}");
    if mft_file_exists(&scale100) {
        return Some(scale100);
    }

    if ext.is_none() {
        for scale in [
            ".scale-400",
            ".scale-200",
            ".scale-150",
            ".scale-125",
            "",
            ".scale-100",
        ] {
            let candidate = format!("{full_str}{scale}.png");
            if mft_file_exists(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

pub fn scan_xbox_games() -> Vec<GameEntry> {
    let manifest_paths = mft_find_by_name("appxmanifest.xml");
    let mut games = Vec::new();
    let mut seen = HashSet::new();

    for manifest_path in manifest_paths {
        if manifest_path.to_lowercase().contains(STORE_ARTIFACT_PATH) {
            continue;
        }
        let path = Path::new(&manifest_path);
        let Some(manifest_dir) = path.parent() else {
            continue;
        };
        let is_content_dir = manifest_dir
            .file_name()
            .map(|n| n.to_string_lossy().eq_ignore_ascii_case("content"))
            .unwrap_or(false);

        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        if !is_xbox_game(&content) {
            continue;
        }

        let game_root = if is_content_dir {
            manifest_dir.parent().unwrap_or(manifest_dir)
        } else {
            manifest_dir
        };
        let game_root_str = game_root.to_string_lossy().to_string();
        if game_root_str.to_lowercase().contains("c:\\windows") {
            continue;
        }

        let identity_name = extract_regex(&content, identity_name_re());
        let publisher = extract_regex(&content, identity_publisher_re());
        let mut game_name = extract_regex(&content, display_name_re());
        if game_name
            .as_deref()
            .map(|n| n.starts_with("ms-resource:"))
            .unwrap_or(false)
        {
            game_name = identity_name.clone();
        }

        let check_name = identity_name
            .as_deref()
            .or(game_name.as_deref())
            .unwrap_or("");
        if is_excluded_xbox_package(check_name, &game_root_str) {
            continue;
        }

        let dedupe_key = check_name.to_lowercase();
        if !seen.insert(dedupe_key) {
            continue;
        }

        let app_entry_id =
            extract_regex(&content, app_id_re()).unwrap_or_else(|| "App".to_string());
        let logo = extract_logo_path(&content);
        let pfn = derive_package_family_name(
            identity_name.as_deref().unwrap_or(check_name),
            publisher.as_deref(),
        );
        let icon_path = resolve_icon_path(manifest_dir, logo.as_deref());
        let source_id = identity_name.clone().or(game_name.clone());
        let app_id = source_app_id(
            GameSource::Xbox,
            source_id.as_deref(),
            &format!("{}|{game_root_str}", game_name.as_deref().unwrap_or("")),
        );
        let display_name = cleanup_name(
            game_name
                .as_deref()
                .or(identity_name.as_deref())
                .unwrap_or("Xbox Game"),
        );

        let mut game = GameEntry::with_defaults(app_id, display_name, GameSource::Xbox);
        game.source_id = source_id;
        game.install_dir = Some(game_root_str);
        game.icon_path = icon_path;
        game.launch = LaunchModel {
            strategy: "uri".to_string(),
            uri: Some(format!("shell:AppsFolder\\{pfn}!{app_entry_id}")),
            command_path: None,
            args: Vec::new(),
        };
        game.confidence = 95;
        games.push(game);
    }

    games
}
