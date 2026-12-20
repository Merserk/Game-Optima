use serde::{Deserialize, Deserializer, Serialize};
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::path::Path;

pub const STEAM_URI_PREFIX: &str = "steam://rungameid/";

pub const SOURCE_FILTER_VALUES: &[&str] = &[
    "all", "steam", "riot", "ea", "gog", "bnet", "epic", "ubisoft", "xbox", "registry", "manual",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameSource {
    Steam,
    Riot,
    Ea,
    Gog,
    Bnet,
    Epic,
    Ubisoft,
    Xbox,
    Registry,
    Manual,
}

impl GameSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            GameSource::Steam => "steam",
            GameSource::Riot => "riot",
            GameSource::Ea => "ea",
            GameSource::Gog => "gog",
            GameSource::Bnet => "bnet",
            GameSource::Epic => "epic",
            GameSource::Ubisoft => "ubisoft",
            GameSource::Xbox => "xbox",
            GameSource::Registry => "registry",
            GameSource::Manual => "manual",
        }
    }

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "steam" => Some(GameSource::Steam),
            "riot" => Some(GameSource::Riot),
            "ea" => Some(GameSource::Ea),
            "gog" => Some(GameSource::Gog),
            "bnet" => Some(GameSource::Bnet),
            "epic" => Some(GameSource::Epic),
            "ubisoft" => Some(GameSource::Ubisoft),
            "xbox" => Some(GameSource::Xbox),
            "registry" => Some(GameSource::Registry),
            "manual" => Some(GameSource::Manual),
            _ => None,
        }
    }

    pub fn precedence(&self) -> u32 {
        match self {
            GameSource::Manual => 110,
            GameSource::Steam => 100,
            GameSource::Xbox => 95,
            GameSource::Riot => 90,
            GameSource::Epic => 85,
            GameSource::Ubisoft => 80,
            GameSource::Bnet => 75,
            GameSource::Ea => 70,
            GameSource::Gog => 65,
            GameSource::Registry => 40,
        }
    }

    pub fn label_i18n_key(&self) -> &'static str {
        match self {
            GameSource::Steam => "source_steam",
            GameSource::Riot => "source_riot",
            GameSource::Ea => "source_ea",
            GameSource::Gog => "source_gog",
            GameSource::Bnet => "source_bnet",
            GameSource::Epic => "source_epic",
            GameSource::Ubisoft => "source_ubisoft",
            GameSource::Xbox => "source_xbox",
            GameSource::Registry => "source_registry",
            GameSource::Manual => "source_manual",
        }
    }
}

pub fn source_filter_i18n_key(filter: &str) -> &'static str {
    match filter {
        "all" => "source_all",
        "steam" => "source_steam",
        "riot" => "source_riot",
        "ea" => "source_ea",
        "gog" => "source_gog",
        "bnet" => "source_bnet",
        "epic" => "source_epic",
        "ubisoft" => "source_ubisoft",
        "xbox" => "source_xbox",
        "registry" => "source_registry",
        "manual" => "source_manual",
        _ => "source_unknown",
    }
}

pub fn normalize_source_filter(value: &str) -> String {
    let lower = value.trim().to_ascii_lowercase();
    if SOURCE_FILTER_VALUES.contains(&lower.as_str()) {
        lower
    } else {
        "all".to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchModel {
    #[serde(default = "default_strategy")]
    pub strategy: String,
    #[serde(default)]
    pub uri: Option<String>,
    #[serde(default)]
    pub command_path: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

fn default_strategy() -> String {
    "directExe".to_string()
}

impl Default for LaunchModel {
    fn default() -> Self {
        Self {
            strategy: default_strategy(),
            uri: None,
            command_path: None,
            args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSettings {
    pub ram_optimize: bool,
    pub cpu_core_optimization: bool,
    pub high_priority: bool,
    pub gpu_priority: bool,
    pub io_priority: bool,
    pub performance_power_plan: bool,
}

impl Default for GameSettings {
    fn default() -> Self {
        Self {
            ram_optimize: true,
            cpu_core_optimization: false,
            high_priority: false,
            gpu_priority: false,
            io_priority: false,
            performance_power_plan: false,
        }
    }
}

impl GameSettings {
    pub fn normalized(self) -> Self {
        self
    }

    pub fn has_launch_options(&self) -> bool {
        self.cpu_core_optimization || self.high_priority || self.gpu_priority || self.io_priority
    }
}

fn parse_flexible_bool(val: Option<&serde_json::Value>, fallback: bool) -> bool {
    match val {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => match s.to_ascii_lowercase().as_str() {
            "true" => true,
            "false" => false,
            _ => fallback,
        },
        _ => fallback,
    }
}

impl<'de> Deserialize<'de> for GameSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let obj = value.as_object();

        let legacy_deep = parse_flexible_bool(
            obj.and_then(|m| m.get("deepRamOptimize")),
            false,
        ) || parse_flexible_bool(
            obj.and_then(|m| m.get("aggressiveMemoryClean")),
            false,
        );
        let ram_optimize = parse_flexible_bool(
            obj.and_then(|m| m.get("ramOptimize")),
            true,
        ) || legacy_deep;

        let cpu_core_optimization = if let Some(v) = obj.and_then(|m| m.get("cpuCoreOptimization")) {
            parse_flexible_bool(Some(v), false)
        } else {
            parse_flexible_bool(obj.and_then(|m| m.get("disableSMT")), false)
        };

        let high_priority = parse_flexible_bool(
            obj.and_then(|m| m.get("highPriority")),
            false,
        );
        let gpu_priority = parse_flexible_bool(
            obj.and_then(|m| m.get("gpuPriority")),
            false,
        );
        let io_priority = parse_flexible_bool(
            obj.and_then(|m| m.get("ioPriority")),
            false,
        );
        let performance_power_plan = parse_flexible_bool(
            obj.and_then(|m| m.get("performancePowerPlan")),
            false,
        );

        Ok(GameSettings {
            ram_optimize,
            cpu_core_optimization,
            high_priority,
            gpu_priority,
            io_priority,
            performance_power_plan,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameEntry {
    pub app_id: String,
    #[serde(default = "default_game_source")]
    pub source: GameSource,
    #[serde(default)]
    pub source_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub install_dir: Option<String>,
    #[serde(default)]
    pub executable_path: Option<String>,
    #[serde(default)]
    pub launch_uri: Option<String>,
    #[serde(default)]
    pub banner_path: Option<String>,
    #[serde(default)]
    pub icon_path: Option<String>,
    #[serde(default)]
    pub is_manual: bool,
    #[serde(default)]
    pub manual_exe: Option<String>,
    #[serde(default)]
    pub is_missing_manual_exe: bool,
    #[serde(default = "default_confidence")]
    pub confidence: u32,
    #[serde(default)]
    pub launch: LaunchModel,
    #[serde(default)]
    pub settings: GameSettings,
}

fn default_game_source() -> GameSource {
    GameSource::Registry
}

fn default_confidence() -> u32 {
    50
}

impl GameEntry {
    pub fn with_defaults(app_id: String, name: String, source: GameSource) -> Self {
        Self {
            app_id,
            source,
            source_id: None,
            name,
            install_dir: None,
            executable_path: None,
            launch_uri: None,
            banner_path: None,
            icon_path: None,
            is_manual: source == GameSource::Manual,
            manual_exe: None,
            is_missing_manual_exe: false,
            confidence: 50,
            launch: LaunchModel::default(),
            settings: GameSettings::default(),
        }
    }

    pub fn ensure_launch_model(mut self) -> Self {
        if self.is_manual {
            self.source = GameSource::Manual;
            if self.launch.strategy.is_empty() {
                self.launch.strategy = "directExe".to_string();
            }
            return self;
        }

        if self.source == GameSource::Steam
            || (self.source == GameSource::Registry
                && !self.app_id.is_empty()
                && self.app_id.chars().all(|c| c.is_ascii_digit()))
        {
            self.source = GameSource::Steam;
            if self.launch.strategy.is_empty() || self.launch.strategy == "directExe" {
                self.launch.strategy = "uri".to_string();
            }
            if self.launch.uri.is_none() {
                self.launch.uri = self
                    .launch_uri
                    .clone()
                    .or_else(|| Some(format!("{STEAM_URI_PREFIX}{}", self.app_id)));
            }
            return self;
        }

        if self.executable_path.is_some() {
            if self.launch.strategy.is_empty() {
                self.launch.strategy = "directExe".to_string();
            }
            return self;
        }

        if self.launch.strategy.is_empty() {
            self.launch.strategy = "launcherCommand".to_string();
        }
        self
    }

    pub fn display_path(&self) -> &str {
        if self.is_manual {
            self.manual_exe
                .as_deref()
                .or(self.executable_path.as_deref())
                .or(self.install_dir.as_deref())
                .unwrap_or("--")
        } else {
            self.executable_path
                .as_deref()
                .or(self.install_dir.as_deref())
                .unwrap_or("--")
        }
    }

    pub fn primary_executable_name(&self) -> Option<String> {
        let exe = self
            .manual_exe
            .as_deref()
            .or(self.executable_path.as_deref())?;
        Path::new(exe)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    }
}

pub fn normalize_path(input: Option<&str>) -> Option<String> {
    let raw = input?.trim();
    if raw.is_empty() {
        return None;
    }
    let replaced = raw.replace('/', "\\");
    let trimmed = replaced.trim_end_matches('\\');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_lowercase())
    }
}

pub fn clean_quoted(value: &str) -> String {
    let raw = value.trim();
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].trim().to_string()
    } else {
        raw.to_string()
    }
}

pub fn create_stable_hash(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let hex_str = hex::encode(digest);
    hex_str[..16].to_string()
}

pub fn source_app_id(source: GameSource, source_id: Option<&str>, fallback_seed: &str) -> String {
    let id = source_id.unwrap_or("").trim();
    if !id.is_empty() {
        format!("{}:{id}", source.as_str())
    } else {
        let seed = if fallback_seed.is_empty() {
            source.as_str()
        } else {
            fallback_seed
        };
        format!("{}:{}", source.as_str(), create_stable_hash(seed))
    }
}

pub fn basename_lower(file_path: Option<&str>) -> Option<String> {
    let p = file_path?;
    if p.is_empty() {
        return None;
    }
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
}

pub fn infer_game_name_from_exe(exe_path: &str) -> String {
    let path = Path::new(exe_path);
    path.file_stem()
        .map(|s| s.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Manual Game".to_string())
}

pub fn sanitize_manual_name(name: &str, exe_path: &str) -> String {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else {
        infer_game_name_from_exe(exe_path)
    }
}

pub fn create_manual_app_id(existing: &[GameEntry]) -> String {
    let used: HashSet<&str> = existing.iter().map(|g| g.app_id.as_str()).collect();
    let mut index = 1usize;
    loop {
        let candidate = format!("manual_{index}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        index += 1;
    }
}

pub fn create_manual_game(name: &str, exe_path: &str, existing: &[GameEntry]) -> GameEntry {
    let resolved = std::fs::canonicalize(exe_path)
        .map(|p| {
            let s = p.to_string_lossy().to_string();
            // Strip \\?\ verbatim prefix on Windows for clean display
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        })
        .unwrap_or_else(|_| exe_path.trim().to_string());

    let app_id = create_manual_app_id(existing);
    let install_dir = Path::new(&resolved)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    GameEntry {
        app_id: app_id.clone(),
        source: GameSource::Manual,
        source_id: Some(app_id),
        name: sanitize_manual_name(name, &resolved),
        install_dir: Some(install_dir),
        executable_path: Some(resolved.clone()),
        launch_uri: None,
        banner_path: None,
        icon_path: Some(resolved.clone()),
        is_manual: true,
        manual_exe: Some(resolved),
        is_missing_manual_exe: false,
        confidence: 110,
        launch: LaunchModel {
            strategy: "directExe".to_string(),
            uri: None,
            command_path: None,
            args: Vec::new(),
        },
        settings: GameSettings::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_migrate_legacy_fields() {
        let json = r#"{"ramOptimize": false, "aggressiveMemoryClean": true, "disableSMT": true, "highPriority": "true"}"#;
        let parsed: GameSettings = serde_json::from_str(json).unwrap();
        assert!(parsed.ram_optimize);
        assert!(parsed.cpu_core_optimization);
        assert!(parsed.high_priority);
        assert!(!parsed.gpu_priority);
        assert!(!parsed.io_priority);
        assert!(!parsed.performance_power_plan);

        let json_io = r#"{"ioPriority": true, "performancePowerPlan": true}"#;
        let parsed_io: GameSettings = serde_json::from_str(json_io).unwrap();
        assert!(parsed_io.io_priority);
        assert!(parsed_io.performance_power_plan);
        assert!(parsed_io.has_launch_options());

        let json_v6 = r#"{"ramOptimize": false, "deepRamOptimize": true}"#;
        let parsed_v6: GameSettings = serde_json::from_str(json_v6).unwrap();
        assert!(parsed_v6.ram_optimize);

        let json_off = r#"{"ramOptimize": false, "deepRamOptimize": false}"#;
        let parsed_off: GameSettings = serde_json::from_str(json_off).unwrap();
        assert!(!parsed_off.ram_optimize);
    }

    #[test]
    fn stable_hash_matches_node_sha1() {
        assert_eq!(create_stable_hash("test").len(), 16);
        assert_eq!(create_stable_hash("test"), "a94a8fe5ccb19ba6");
    }

    #[test]
    fn manual_app_id_increments() {
        let mut g1 = GameEntry::with_defaults("manual_1".into(), "A".into(), GameSource::Manual);
        g1.is_manual = true;
        assert_eq!(create_manual_app_id(&[g1]), "manual_2");
    }
}
