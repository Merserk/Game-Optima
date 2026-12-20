use crate::models::game::{GameEntry, GameSource};
use crate::providers::uninstall_scanner::scan_uninstall_by_source;
use crate::providers::ScanContext;

pub fn scan_gog_games(context: &ScanContext) -> Vec<GameEntry> {
    scan_uninstall_by_source(
        GameSource::Gog,
        &["gog.com", "gog"],
        68,
        &context.uninstall_entries,
    )
}
