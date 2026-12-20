use crate::models::game::{GameEntry, GameSource};
use crate::providers::uninstall_scanner::scan_uninstall_by_source;
use crate::providers::ScanContext;

pub fn scan_ea_games(context: &ScanContext) -> Vec<GameEntry> {
    scan_uninstall_by_source(
        GameSource::Ea,
        &["electronic arts", "ea games", "origin"],
        72,
        &context.uninstall_entries,
    )
}
