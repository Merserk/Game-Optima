use std::fs;
use std::path::Path;

use crate::models::game::{source_app_id, GameEntry, GameSource};
use crate::providers::uninstall_scanner::scan_uninstall_by_source;
use crate::providers::ScanContext;

fn resolve_bnet_product_id(install_dir: Option<&str>) -> Option<String> {
    let dir = install_dir?;
    let build_info = Path::new(dir).join(".build.info");
    let content = fs::read_to_string(build_info).ok()?;
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }

    let headers: Vec<&str> = lines[0].split('|').collect();
    let product_idx = headers
        .iter()
        .position(|h| h.to_lowercase().starts_with("product"))?;
    let active_idx = headers
        .iter()
        .position(|h| h.to_lowercase().starts_with("active"));

    for line in &lines[1..] {
        let cols: Vec<&str> = line.split('|').collect();
        let is_active = match active_idx {
            Some(idx) if cols.len() > idx => cols[idx] == "1",
            _ => true,
        };
        if is_active && cols.len() > product_idx {
            let id = cols[product_idx].trim();
            if !id.is_empty() {
                let mut chars = id.chars();
                if let Some(first) = chars.next() {
                    return Some(format!("{}{}", first.to_ascii_uppercase(), chars.as_str()));
                }
            }
        }
    }

    None
}

pub fn scan_battlenet_games(context: &ScanContext) -> Vec<GameEntry> {
    let mut games = scan_uninstall_by_source(
        GameSource::Bnet,
        &["blizzard", "battle.net"],
        74,
        &context.uninstall_entries,
    );

    for game in &mut games {
        if let Some(product_id) = resolve_bnet_product_id(game.install_dir.as_deref()) {
            game.app_id = source_app_id(GameSource::Bnet, Some(&product_id), "");
            game.source_id = Some(product_id);
        }
    }

    games
}
