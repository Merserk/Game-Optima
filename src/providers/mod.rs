pub mod battlenet;
pub mod ea;
pub mod epic;
pub mod gog;
pub mod manual;
pub mod others;
pub mod riot;
pub mod steam;
pub mod ubisoft;
pub mod uninstall_scanner;
pub mod xbox;

use crate::models::game::GameEntry;
use crate::platform::game_registry::{read_uninstall_entries, UninstallEntry};

pub struct ScanContext {
    pub uninstall_entries: Vec<UninstallEntry>,
}

impl ScanContext {
    pub fn create() -> Self {
        Self {
            uninstall_entries: read_uninstall_entries(),
        }
    }
}

pub enum ProviderGroup {
    Global,
    Mft,
    All,
}

pub fn scan_providers_with_context(context: &ScanContext, group: ProviderGroup) -> Vec<GameEntry> {
    let mut results = Vec::new();

    if matches!(group, ProviderGroup::Global | ProviderGroup::All) {
        results.extend(steam::scan_steam_games());
        results.extend(epic::scan_epic_games());
        results.extend(ubisoft::scan_ubisoft_games(context));
        results.extend(battlenet::scan_battlenet_games(context));
        results.extend(ea::scan_ea_games(context));
        results.extend(gog::scan_gog_games(context));
        results.extend(others::scan_others_games(context));
    }

    if matches!(group, ProviderGroup::Mft | ProviderGroup::All) {
        results.extend(xbox::scan_xbox_games());
        results.extend(riot::scan_riot_games(context));
    }

    results
}
