use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::models::game::{clean_quoted, normalize_path};
use crate::platform::mft_index::{mft_file_exists, mft_find_exes_under_dir};
use crate::platform::registry::{reg_enum_subkeys, reg_read_selected_values};

const UNINSTALL_ROOTS: &[&str] = &[
    "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    "HKCU\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
    "HKCU\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
];

#[derive(Clone, Debug)]
pub struct UninstallEntry {
    pub key_path: String,
    pub display_name: String,
    pub publisher: Option<String>,
    pub install_location: Option<String>,
    pub raw_install_location: Option<String>,
    pub display_icon: Option<String>,
    pub uninstall_string: Option<String>,
    pub version: Option<String>,
    pub executable_path: Option<String>,
}

#[derive(Clone, Debug)]
pub struct UbisoftInstall {
    pub id: String,
    pub key_path: String,
    pub install_dir: Option<String>,
}

const UNINSTALL_VALUE_NAMES: &[&str] = &[
    "DisplayName",
    "QuietDisplayName",
    "Publisher",
    "InstallLocation",
    "DisplayIcon",
    "UninstallString",
    "DisplayVersion",
];

fn get_reg_val(values: &HashMap<String, String>, key_name: &str) -> Option<String> {
    let raw = values.get(key_name)?;
    let cleaned = clean_quoted(raw);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub fn sanitize_display_icon(icon_value: Option<&str>) -> Option<String> {
    let raw = clean_quoted(icon_value?);
    if raw.is_empty() {
        return None;
    }
    // Strip trailing ",0" or ",-101" icon index
    let stripped = match raw.rfind(',') {
        Some(idx) => {
            let suffix = raw[idx + 1..].trim();
            if !suffix.is_empty()
                && (suffix.starts_with('-') && suffix[1..].chars().all(|c| c.is_ascii_digit())
                    || suffix.chars().all(|c| c.is_ascii_digit()))
            {
                &raw[..idx]
            } else {
                &raw
            }
        }
        None => &raw,
    };
    let cleaned = clean_quoted(stripped);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn score_exe_candidate(exe_path: &str, display_name: &str) -> i32 {
    let base = Path::new(exe_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let name = display_name.to_lowercase();

    let mut score = 0i32;
    if !name.is_empty() {
        let norm_name: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let norm_base: String = base.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let prefix6: String = norm_name.chars().take(6).collect();
        let prefix4: String = norm_name.chars().take(4).collect();
        if !prefix6.is_empty() && norm_base.contains(&prefix6) {
            score += 4;
        }
        if !prefix4.is_empty() && norm_base.starts_with(&prefix4) {
            score += 2;
        }
    }

    if base.contains("launcher") {
        score -= 4;
    }
    if base.contains("unins") {
        score -= 6;
    }
    if base.contains("crash") {
        score -= 3;
    }
    if base.contains("updater") {
        score -= 3;
    }
    if base.contains("setup") {
        score -= 5;
    }
    score
}

fn resolve_executable_path(
    display_icon: Option<&str>,
    install_location: Option<&str>,
    display_name: &str,
) -> Option<String> {
    if let Some(icon_path) = sanitize_display_icon(display_icon) {
        if mft_file_exists(&icon_path)
            && Path::new(&icon_path)
                .extension()
                .map(|e| e.eq_ignore_ascii_case("exe"))
                .unwrap_or(false)
        {
            return Some(icon_path);
        }
    }

    let normalized_install = clean_quoted(install_location?);
    if normalized_install.is_empty() || !mft_file_exists(&normalized_install) {
        return None;
    }

    let mut candidates = mft_find_exes_under_dir(&normalized_install, 2);
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| {
        score_exe_candidate(b, display_name).cmp(&score_exe_candidate(a, display_name))
    });
    candidates.into_iter().next()
}

pub fn read_uninstall_entries() -> Vec<UninstallEntry> {
    let mut entries = Vec::new();

    for root in UNINSTALL_ROOTS {
        let sub_keys = reg_enum_subkeys(root);
        let sep = root.find('\\').unwrap_or(root.len());
        let root_short = &root[..sep];
        let root_expanded = if root_short == "HKLM" {
            "HKEY_LOCAL_MACHINE"
        } else {
            "HKEY_CURRENT_USER"
        };
        let rest = if sep < root.len() { &root[sep + 1..] } else { "" };

        for sub in sub_keys {
            let key_path = format!("{root}\\{sub}");
            let values = reg_read_selected_values(&key_path, UNINSTALL_VALUE_NAMES);

            let Some(display_name) = get_reg_val(&values, "DisplayName")
                .or_else(|| get_reg_val(&values, "QuietDisplayName"))
            else {
                continue;
            };

            let publisher = get_reg_val(&values, "Publisher");
            let raw_install_location = get_reg_val(&values, "InstallLocation");
            let display_icon_raw = get_reg_val(&values, "DisplayIcon");
            let uninstall_string = get_reg_val(&values, "UninstallString");
            let version = get_reg_val(&values, "DisplayVersion");

            let executable_path = resolve_executable_path(
                display_icon_raw.as_deref(),
                raw_install_location.as_deref(),
                &display_name,
            );
            let display_key_path = format!("{root_expanded}\\{rest}\\{sub}");

            entries.push(UninstallEntry {
                key_path: display_key_path,
                display_name,
                publisher,
                install_location: raw_install_location
                    .as_deref()
                    .and_then(|v| normalize_path(Some(v)).or_else(|| Some(v.to_string()))),
                raw_install_location,
                display_icon: sanitize_display_icon(display_icon_raw.as_deref()),
                uninstall_string,
                version,
                executable_path,
            });
        }
    }

    entries
}

pub fn read_riot_client_path() -> Option<String> {
    let program_data =
        std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
    let installs_path = Path::new(&program_data)
        .join("Riot Games")
        .join("RiotClientInstalls.json");
    let installs_str = installs_path.to_string_lossy().to_string();

    if mft_file_exists(&installs_str) {
        if let Ok(raw) = fs::read_to_string(&installs_path) {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                for key in ["rc_default", "rc_live", "default", "RiotClientServices"] {
                    if let Some(val) = parsed.get(key).and_then(|v| v.as_str()) {
                        let cleaned = clean_quoted(val);
                        if !cleaned.is_empty() && mft_file_exists(&cleaned) {
                            return Some(cleaned);
                        }
                    }
                }
            }
        }
    }

    let fallback = "C:\\Riot Games\\Riot Client\\RiotClientServices.exe";
    if mft_file_exists(fallback) {
        Some(fallback.to_string())
    } else {
        None
    }
}

pub fn read_battlenet_launcher_path() -> Option<String> {
    for candidate in [
        "C:\\Program Files (x86)\\Battle.net\\Battle.net Launcher.exe",
        "C:\\Program Files\\Battle.net\\Battle.net Launcher.exe",
    ] {
        if mft_file_exists(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn read_battlenet_client_path() -> Option<String> {
    for candidate in [
        "C:\\Program Files (x86)\\Battle.net\\Battle.net.exe",
        "C:\\Program Files\\Battle.net\\Battle.net.exe",
    ] {
        if mft_file_exists(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn read_ea_launcher_path() -> Option<String> {
    for candidate in [
        "C:\\Program Files\\Electronic Arts\\EA Desktop\\EA Desktop\\EADesktop.exe",
        "C:\\Program Files\\EA Games\\EA Desktop\\EADesktop.exe",
        "C:\\Program Files (x86)\\Origin\\Origin.exe",
    ] {
        if mft_file_exists(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn read_gog_launcher_path() -> Option<String> {
    for candidate in [
        "C:\\Program Files (x86)\\GOG Galaxy\\GalaxyClient.exe",
        "C:\\Program Files\\GOG Galaxy\\GalaxyClient.exe",
    ] {
        if mft_file_exists(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub fn query_ubisoft_installs() -> Vec<UbisoftInstall> {
    let base_key = "HKLM\\SOFTWARE\\WOW6432Node\\Ubisoft\\Launcher\\Installs";
    let sub_keys = reg_enum_subkeys(base_key);
    let mut installs = Vec::new();

    for id in sub_keys {
        let key_path = format!("{base_key}\\{id}");
        let values = reg_read_selected_values(&key_path, &["InstallDir", "InstallLocation"]);
        let install_dir =
            get_reg_val(&values, "InstallDir").or_else(|| get_reg_val(&values, "InstallLocation"));
        installs.push(UbisoftInstall {
            id,
            key_path,
            install_dir,
        });
    }

    installs
}
