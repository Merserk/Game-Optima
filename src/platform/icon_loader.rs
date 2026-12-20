//! Native high-resolution game icon loader.
//!
//! Extracts full-resolution (up to 256x256+) icons directly from Windows PE `.exe`/`.dll`
//! `RT_GROUP_ICON` / `RT_ICON` resources and multi-resolution `.ico` containers, prefers
//! real square game executable icons over low-resolution thumbnails or wide wordmarks,
//! and converts cleanly into GPUI `Arc<RenderImage>` (straight BGRA).

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::imageops::FilterType;
use image::{Frame, ImageFormat, RgbaImage};
use smallvec::SmallVec;

use crate::models::game::{GameEntry, GameSource};
use crate::platform::mft_index::{fs_walk_for_exes, mft_find_exes_under_dir};

#[cfg(windows)]
use std::mem::{size_of, zeroed};
#[cfg(windows)]
use windows_sys::core::BOOL;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
#[cfg(windows)]
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{
    EnumResourceNamesW, FindResourceW, LoadLibraryExW, LoadResource, LockResource, SizeofResource,
    LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO,
    LR_DEFAULTCOLOR, RT_GROUP_ICON, RT_ICON,
};

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Maximum target edge length when preparing an icon texture for GPUI rendering.
/// The largest icon slot in the UI is 64 logical px (128 physical px at 200% DPI), so
/// Lanczos3 downscaling >128 px icons avoids single-tap bilinear aliasing in small
/// 28 px / 64 px slots while staying razor-sharp even on 200% HiDPI displays.
const MAX_ICON_RENDER_DIM: u32 = 128;

/// Square icons at or above this dimension are considered crisp enough to short-circuit
/// further candidate searches.
const CRISP_ICON_MIN_DIM: u32 = 64;

/// Maximum width/height ratio for a raster image (`.png`/`.jpg`/`.webp`) to be considered
/// a genuine square icon rather than a wide title wordmark (`logo.png`) or banner (`header.jpg`).
const MAX_SQUARE_ASPECT_RATIO: f32 = 1.35;

const EXCLUDED_EXE_TOKENS: &[&str] = &[
    "unins",
    "setup",
    "vcredist",
    "dxsetup",
    "dotnet",
    "crash",
    "bugreport",
    "updater",
    "patcher",
    "redist",
    "prereq",
    "cleanup",
    "anticheat",
    "anti-cheat",
    "easyanticheat",
    "battleye",
    "beclient",
    "beservice",
    "webview2",
    "cefprocess",
    "webhelper",
    "diagnostics",
    "resourcecompiler",
    "blizzardbrowser",
    "qtwebengineprocess",
    "gamelaunchhelper",
    "installer",
    "unittest",
    "python.exe",
    "pythonw.exe",
    "node.exe",
    "apputil",
    "winrtutil",
    "wallpaperservice",
    "applicationwallpaperinject",
    "steamredownloadfixer",
    "edgewallpaper",
    "webwallpaper",
];

const PENALIZED_SUBDIR_TOKENS: &[&str] = &[
    "\\thirdparty\\",
    "\\distribution\\",
    "\\dlc\\",
    "\\tools\\",
    "\\support\\",
    "\\redist\\",
    "\\prerequisites\\",
    "\\sdk\\",
    "\\engine\\binaries\\",
    "\\bin\\",
];

#[derive(Clone, Debug)]
pub struct ExtractedIcon {
    pub rgba: RgbaImage,
    pub source_width: u32,
    pub source_height: u32,
    pub is_square_icon: bool,
    pub from_executable: bool,
}

impl ExtractedIcon {
    pub fn min_dim(&self) -> u32 {
        self.source_width.min(self.source_height)
    }

    pub fn max_dim(&self) -> u32 {
        self.source_width.max(self.source_height)
    }

    fn quality_rank(&self) -> (u8, u32, u8) {
        let tier = if self.is_square_icon && self.min_dim() >= CRISP_ICON_MIN_DIM {
            3
        } else if self.is_square_icon {
            2
        } else {
            1
        };
        let exe_bonus = if self.from_executable { 1 } else { 0 };
        (tier, self.min_dim(), exe_bonus)
    }
}

fn resize_rgba_premultiplied(rgba: &RgbaImage, new_w: u32, new_h: u32) -> RgbaImage {
    let mut premul = rgba.clone();
    for px in premul.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }
    }

    let mut resized = image::imageops::resize(&premul, new_w, new_h, FilterType::CatmullRom);
    for px in resized.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            px[0] = (((px[0] as u32) * 255 + a / 2) / a).min(255) as u8;
            px[1] = (((px[1] as u32) * 255 + a / 2) / a).min(255) as u8;
            px[2] = (((px[2] as u32) * 255 + a / 2) / a).min(255) as u8;
        }
    }
    resized
}

pub fn render_image_from_rgba_max_dim(mut rgba: RgbaImage, max_dim: u32) -> Arc<RenderImage> {
    let cap = max_dim.max(1);
    if rgba.width() > cap || rgba.height() > cap {
        let scale = (cap as f32) / (rgba.width().max(rgba.height()) as f32);
        let new_w = ((rgba.width() as f32 * scale).round() as u32).max(1);
        let new_h = ((rgba.height() as f32 * scale).round() as u32).max(1);
        rgba = resize_rgba_premultiplied(&rgba, new_w, new_h);
    }

    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(rgba), 1)))
}

pub fn render_image_from_rgba(rgba: RgbaImage) -> Arc<RenderImage> {
    render_image_from_rgba_max_dim(rgba, MAX_ICON_RENDER_DIM)
}

pub fn render_image_from_bgra(bgra: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(bgra), 1)))
}

pub fn load_render_image_from_bytes(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    load_render_image_from_bytes_max_dim(bytes, MAX_ICON_RENDER_DIM)
}

pub fn load_render_image_from_bytes_max_dim(bytes: &[u8], max_dim: u32) -> Option<Arc<RenderImage>> {
    let extracted = decode_image_bytes(bytes, false)?;
    Some(render_image_from_rgba_max_dim(extracted.rgba, max_dim))
}

fn is_near_square(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let ratio = (width.max(height) as f32) / (width.min(height) as f32);
    ratio <= MAX_SQUARE_ASPECT_RATIO
}

fn is_all_transparent(rgba: &RgbaImage) -> bool {
    rgba.as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[3] == 0)
}

fn inspect_icon_payload_metrics(raw: &[u8], dir_w: u8, dir_h: u8, dir_bpp: u16) -> (u32, u32, u16) {
    if raw.len() >= 24 && &raw[0..8] == PNG_SIGNATURE {
        let w = u32::from_be_bytes(raw[16..20].try_into().unwrap_or([0; 4]));
        let h = u32::from_be_bytes(raw[20..24].try_into().unwrap_or([0; 4]));
        if w > 0 && h > 0 {
            return (w, h, 32);
        }
    }

    let fallback_w = if dir_w == 0 { 256 } else { dir_w as u32 };
    let fallback_h = if dir_h == 0 { 256 } else { dir_h as u32 };

    if raw.len() >= 40 {
        let bi_size = u32::from_le_bytes(raw[0..4].try_into().unwrap_or([0; 4]));
        if bi_size >= 40 {
            let bi_w = i32::from_le_bytes(raw[4..8].try_into().unwrap_or([0; 4])).unsigned_abs();
            let bi_h =
                i32::from_le_bytes(raw[8..12].try_into().unwrap_or([0; 4])).unsigned_abs() / 2;
            let bi_bpp = u16::from_le_bytes(raw[14..16].try_into().unwrap_or([0; 2]));
            let w = if bi_w > 0 && bi_w <= 1024 {
                bi_w
            } else {
                fallback_w
            };
            let h = if bi_h > 0 && bi_h <= 1024 {
                bi_h
            } else {
                fallback_h
            };
            let bpp = if bi_bpp > 0 { bi_bpp } else { dir_bpp };
            return (w, h, bpp);
        }
    }

    (fallback_w, fallback_h, dir_bpp)
}

fn wrap_dib_as_single_ico(raw: &[u8], width: u32, height: u32, bpp: u16) -> Vec<u8> {
    let mut ico = Vec::with_capacity(22 + raw.len());
    ico.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (icon)
    ico.extend_from_slice(&1u16.to_le_bytes()); // idCount = 1
    ico.push(if width >= 256 { 0 } else { width as u8 });
    ico.push(if height >= 256 { 0 } else { height as u8 });
    ico.push(0); // bColorCount
    ico.push(0); // bReserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
    ico.extend_from_slice(&bpp.to_le_bytes()); // wBitCount
    ico.extend_from_slice(&(raw.len() as u32).to_le_bytes()); // dwBytesInRes
    ico.extend_from_slice(&22u32.to_le_bytes()); // dwImageOffset
    ico.extend_from_slice(raw);
    ico
}

fn decode_single_icon_payload(raw: &[u8], width: u32, height: u32, bpp: u16) -> Option<RgbaImage> {
    if raw.len() >= 8
        && &raw[0..8] == PNG_SIGNATURE
        && let Ok(img) = image::load_from_memory_with_format(raw, ImageFormat::Png)
    {
        let rgba = img.into_rgba8();
        if rgba.width() > 0 && rgba.height() > 0 && !is_all_transparent(&rgba) {
            return Some(rgba);
        }
    }

    let single_ico = wrap_dib_as_single_ico(raw, width, height, bpp);
    if let Ok(img) = image::load_from_memory_with_format(&single_ico, ImageFormat::Ico) {
        let rgba = img.into_rgba8();
        if rgba.width() > 0 && rgba.height() > 0 && !is_all_transparent(&rgba) {
            return Some(rgba);
        }
    }

    #[cfg(windows)]
    if let Some(rgba) = decode_icon_payload_via_win32(raw, width, height)
        && !is_all_transparent(&rgba)
    {
        return Some(rgba);
    }

    None
}

/// Parses a standard Windows `.ico` file and decodes its highest-resolution, highest-bit-depth
/// image entry (preferring 256x256 PNG/32bpp icons over 16x16/32x32 entries).
pub fn decode_ico_best_rgba(bytes: &[u8]) -> Option<RgbaImage> {
    if bytes.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes(bytes[0..2].try_into().ok()?);
    let ico_type = u16::from_le_bytes(bytes[2..4].try_into().ok()?);
    let count = u16::from_le_bytes(bytes[4..6].try_into().ok()?) as usize;

    if reserved != 0 || ico_type != 1 || count == 0 {
        return None;
    }

    struct IcoCandidate<'a> {
        width: u32,
        height: u32,
        bpp: u16,
        payload: &'a [u8],
    }

    let mut candidates = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        if off + 16 > bytes.len() {
            break;
        }
        let dir_w = bytes[off];
        let dir_h = bytes[off + 1];
        let dir_bpp = u16::from_le_bytes(bytes[off + 6..off + 8].try_into().unwrap_or([0; 2]));
        let size = u32::from_le_bytes(bytes[off + 8..off + 12].try_into().unwrap_or([0; 4]))
            as usize;
        let img_off = u32::from_le_bytes(bytes[off + 12..off + 16].try_into().unwrap_or([0; 4]))
            as usize;

        if size == 0 || img_off.saturating_add(size) > bytes.len() {
            continue;
        }
        let payload = &bytes[img_off..img_off + size];
        let (width, height, bpp) = inspect_icon_payload_metrics(payload, dir_w, dir_h, dir_bpp);
        candidates.push(IcoCandidate {
            width,
            height,
            bpp,
            payload,
        });
    }

    candidates.sort_by(|a, b| {
        let key_a = (a.width.max(a.height), a.bpp, a.payload.len());
        let key_b = (b.width.max(b.height), b.bpp, b.payload.len());
        key_b.cmp(&key_a)
    });

    for cand in candidates {
        if let Some(rgba) =
            decode_single_icon_payload(cand.payload, cand.width, cand.height, cand.bpp)
        {
            return Some(rgba);
        }
    }

    image::load_from_memory_with_format(bytes, ImageFormat::Ico)
        .ok()
        .map(|img| img.into_rgba8())
}

fn decode_image_bytes(bytes: &[u8], treat_as_ico: bool) -> Option<ExtractedIcon> {
    if (treat_as_ico || (bytes.len() >= 6 && bytes[0..4] == [0, 0, 1, 0]))
        && let Some(rgba) = decode_ico_best_rgba(bytes)
    {
        let (w, h) = rgba.dimensions();
        return Some(ExtractedIcon {
            rgba,
            source_width: w,
            source_height: h,
            is_square_icon: true,
            from_executable: false,
        });
    }

    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }

    Some(ExtractedIcon {
        rgba,
        source_width: w,
        source_height: h,
        is_square_icon: is_near_square(w, h),
        from_executable: false,
    })
}

/// Splits an optional Windows icon location such as `C:\Games\Foo\Foo.exe,-101` into
/// `("C:\\Games\\Foo\\Foo.exe", Some(-101))`.
pub fn split_icon_location(raw: &str) -> (&str, Option<i32>) {
    let trimmed = raw.trim().trim_matches('"');
    if let Some(idx) = trimmed.rfind(',') {
        let suffix = trimmed[idx + 1..].trim();
        if let Ok(parsed) = suffix.parse::<i32>() {
            let path_part = trimmed[..idx].trim().trim_matches('"');
            if !path_part.is_empty() {
                return (path_part, Some(parsed));
            }
        }
    }
    (trimmed, None)
}

fn is_pe_binary_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".exe") || lower.ends_with(".dll")
}

fn extract_from_path(candidate: &str) -> Option<ExtractedIcon> {
    let (path_str, icon_index) = split_icon_location(candidate);
    if path_str.is_empty() || !Path::new(path_str).exists() {
        return None;
    }

    if is_pe_binary_path(path_str) {
        #[cfg(windows)]
        {
            return extract_pe_icon_rgba(path_str, icon_index);
        }
        #[cfg(not(windows))]
        {
            let _ = icon_index;
            return None;
        }
    }

    let bytes = fs::read(path_str).ok()?;
    let is_ico = path_str.to_ascii_lowercase().ends_with(".ico");
    decode_image_bytes(&bytes, is_ico)
}

fn is_excluded_game_exe(exe_path_lower: &str) -> bool {
    let base = Path::new(exe_path_lower)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    EXCLUDED_EXE_TOKENS
        .iter()
        .any(|tok| base.contains(tok) || exe_path_lower.contains(&format!("\\{tok}")))
}

fn score_game_exe_for_icon(exe_path: &str, install_dir: &str, game_name: &str) -> i32 {
    let norm_exe = exe_path.to_lowercase().replace('/', "\\");
    let norm_root = install_dir
        .to_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();

    if is_excluded_game_exe(&norm_exe) {
        return i32::MIN / 2;
    }

    let base = Path::new(&norm_exe)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);

    let norm_stem: String = stem.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let norm_name: String = game_name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    let mut score = 0i32;

    if !norm_name.is_empty() && !norm_stem.is_empty() {
        if norm_stem == norm_name {
            score += 70;
        } else if norm_stem.starts_with(&norm_name) || norm_name.starts_with(&norm_stem) {
            score += 45;
        } else {
            let tokens: Vec<String> = game_name
                .to_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|t| t.len() >= 4)
                .map(String::from)
                .collect();
            for tok in &tokens {
                if norm_stem.contains(tok.as_str()) {
                    score += 24;
                }
            }
        }
    }

    if base.ends_with("-win64-shipping.exe") || base.ends_with("shipping.exe") {
        score += 32;
    }
    if norm_exe.contains("\\binaries\\win64\\") {
        score += 18;
    }
    if stem.ends_with("64") || stem.contains("x64") || stem.contains("win64") {
        score += 8;
    } else if stem.ends_with("32") || stem.contains("win32") {
        score -= 2;
    }

    if base.contains("launcher") {
        score -= 14;
    }
    if base.contains("helper") || base.contains("service") || base.contains("server") {
        score -= 30;
    }

    let rel = norm_exe
        .strip_prefix(&norm_root)
        .unwrap_or(&norm_exe)
        .trim_start_matches('\\');
    let depth = rel.matches('\\').count() as i32;
    score += match depth {
        0 => 18,
        1 => 10,
        2 => 2,
        _ => -(depth * 4),
    };

    if PENALIZED_SUBDIR_TOKENS
        .iter()
        .any(|tok| norm_exe.contains(tok))
    {
        score -= 45;
    }

    score
}

/// Finds ranked candidate game executables under `install_dir`, ordered from most likely
/// primary game binary to fallbacks (excluding crash handlers, installers, anti-cheat, etc.).
pub fn find_ranked_game_executables(install_dir: &str, game_name: &str) -> Vec<String> {
    let trimmed = install_dir.trim();
    if trimmed.is_empty() || !Path::new(trimmed).is_dir() {
        return Vec::new();
    }

    let mut exes = mft_find_exes_under_dir(trimmed, 4);
    if exes.is_empty() {
        exes = fs_walk_for_exes(Path::new(trimmed), 4, 0);
    }

    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, String)> = Vec::new();
    for exe in exes {
        let key = exe.to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        if is_excluded_game_exe(&key) {
            continue;
        }
        let s = score_game_exe_for_icon(&exe, trimmed, game_name);
        if s > i32::MIN / 4 {
            scored.push((s, exe));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
    scored.into_iter().map(|(_, p)| p).collect()
}

/// Returns the best single primary game executable inside `install_dir`, if any.
pub fn find_primary_game_executable(install_dir: &str, game_name: &str) -> Option<String> {
    find_ranked_game_executables(install_dir, game_name)
        .into_iter()
        .next()
}

fn find_ico_files_in_install_dir(install_dir: &str) -> Vec<String> {
    let dir = Path::new(install_dir);
    if !dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut icons = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.ends_with(".ico") {
            continue;
        }
        if name.contains("unins") || name.contains("crash") || name.contains("setup") {
            continue;
        }
        icons.push(path.to_string_lossy().to_string());
    }
    icons.sort();
    icons
}

fn consider_candidate(
    candidate: &str,
    tried: &mut HashSet<String>,
    best: &mut Option<ExtractedIcon>,
) -> bool {
    let (clean_path, _) = split_icon_location(candidate);
    if clean_path.is_empty() {
        return false;
    }
    let key = candidate.trim().to_lowercase();
    if !tried.insert(key) {
        return false;
    }

    if let Some(icon) = extract_from_path(candidate) {
        let should_replace = match best {
            None => true,
            Some(prev) => icon.quality_rank() > prev.quality_rank(),
        };
        if should_replace {
            *best = Some(icon);
        }
        if let Some(cur) = best {
            return cur.is_square_icon && cur.min_dim() >= CRISP_ICON_MIN_DIM;
        }
    }
    false
}

/// Resolves and extracts the highest-quality square icon for a discovered/manual game.
///
/// - For Xbox / UWP games, prefers the official high-resolution AppX square tile (`icon_path`)
///   first (since `gamelaunchhelper.exe` only carries a generic stub icon).
/// - For all Win32 launchers (Steam, Battle.net, Epic, Riot, EA, GOG, Ubisoft, Registry, Manual),
///   prefers extracting the full-resolution (up to 256x256) icon directly from the game's `.exe`
///   first, falling back to other `.exe` binaries in `install_dir`, dedicated `.ico` files, and
///   finally non-square artwork only if no square icon exists anywhere.
pub fn extract_best_game_icon_rgba(game: &GameEntry) -> Option<ExtractedIcon> {
    let mut tried = HashSet::new();
    let mut best: Option<ExtractedIcon> = None;

    let explicit_exes = [
        game.manual_exe.as_deref(),
        game.executable_path.as_deref(),
        game.icon_path
            .as_deref()
            .filter(|p| is_pe_binary_path(split_icon_location(p).0)),
    ];

    if game.source == GameSource::Xbox {
        if let Some(icon_p) = game.icon_path.as_deref()
            && consider_candidate(icon_p, &mut tried, &mut best)
        {
            return best;
        }
        for exe in explicit_exes.into_iter().flatten() {
            if consider_candidate(exe, &mut tried, &mut best) {
                return best;
            }
        }
    } else {
        // Tier 1a: Explicit game executables (.exe) directly
        for exe in explicit_exes.into_iter().flatten() {
            if consider_candidate(exe, &mut tried, &mut best) {
                return best;
            }
        }

        // Tier 1b: Discover top game executables in install_dir (handles Steam / cached games
        // where executable_path wasn't set or where a sibling binary carries the 256x256 icon)
        if let Some(install_dir) = game.install_dir.as_deref() {
            for exe in find_ranked_game_executables(install_dir, &game.name)
                .into_iter()
                .take(4)
            {
                if consider_candidate(&exe, &mut tried, &mut best) {
                    return best;
                }
            }
        }

        // Tier 2a: Explicit icon_path (e.g. Steam .ico, Registry DisplayIcon .ico, or PNG icon)
        if let Some(icon_p) = game.icon_path.as_deref()
            && consider_candidate(icon_p, &mut tried, &mut best)
        {
            return best;
        }
    }

    // Tier 2b: Dedicated .ico files directly in install_dir
    if let Some(install_dir) = game.install_dir.as_deref() {
        for ico in find_ico_files_in_install_dir(install_dir).into_iter().take(3) {
            if consider_candidate(&ico, &mut tried, &mut best) {
                return best;
            }
        }
    }

    // If we already found a genuine square icon (even 32x32 or 48x48), prefer it over a wide banner
    if best.as_ref().map(|b| b.is_square_icon).unwrap_or(false) {
        return best;
    }

    // Tier 3: Banner fallback only if zero square icons exist anywhere
    if let Some(banner_p) = game.banner_path.as_deref() {
        let _ = consider_candidate(banner_p, &mut tried, &mut best);
    }

    best
}

pub fn load_game_icon_for_game(game: &GameEntry) -> Option<Arc<RenderImage>> {
    let extracted = extract_best_game_icon_rgba(game)?;
    Some(render_image_from_rgba(extracted.rgba))
}

pub fn load_game_icon(
    icon_path: Option<&str>,
    banner_path: Option<&str>,
) -> Option<Arc<RenderImage>> {
    let mut tried = HashSet::new();
    let mut best: Option<ExtractedIcon> = None;

    for candidate in [icon_path, banner_path].into_iter().flatten() {
        if consider_candidate(candidate, &mut tried, &mut best) {
            break;
        }
    }

    best.map(|icon| render_image_from_rgba(icon.rgba))
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
enum PeResName {
    Int(u16),
    Str(Vec<u16>),
}

#[cfg(windows)]
impl PeResName {
    fn as_pcwstr(&self) -> *const u16 {
        match self {
            PeResName::Int(id) => (*id as usize) as *const u16,
            PeResName::Str(wide) => wide.as_ptr(),
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn enum_group_icons_cb(
    _hmodule: HMODULE,
    _lptype: *const u16,
    lpname: *const u16,
    lparam: isize,
) -> BOOL {
    let list = unsafe { &mut *(lparam as *mut Vec<PeResName>) };
    let addr = lpname as usize;
    if addr <= 0xFFFF {
        list.push(PeResName::Int(addr as u16));
    } else if !lpname.is_null() {
        let mut len = 0usize;
        while len < 512 && unsafe { *lpname.add(len) } != 0 {
            len += 1;
        }
        let mut wide = Vec::with_capacity(len + 1);
        for i in 0..len {
            wide.push(unsafe { *lpname.add(i) });
        }
        wide.push(0);
        list.push(PeResName::Str(wide));
    }
    1
}

#[cfg(windows)]
unsafe fn load_resource_bytes<'a>(
    hmod: HMODULE,
    res_type: *const u16,
    res_name: *const u16,
) -> Option<&'a [u8]> {
    let hrsrc = unsafe { FindResourceW(hmod, res_name, res_type) };
    if hrsrc.is_null() {
        return None;
    }
    let size = unsafe { SizeofResource(hmod, hrsrc) } as usize;
    if size == 0 {
        return None;
    }
    let hglobal = unsafe { LoadResource(hmod, hrsrc) };
    if hglobal.is_null() {
        return None;
    }
    let ptr = unsafe { LockResource(hglobal) };
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) })
}

#[cfg(windows)]
unsafe fn decode_group_icon_best_rgba(hmod: HMODULE, group_name: &PeResName) -> Option<RgbaImage> {
    let grp_bytes = unsafe { load_resource_bytes(hmod, RT_GROUP_ICON, group_name.as_pcwstr()) }?;
    if grp_bytes.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes(grp_bytes[0..2].try_into().ok()?);
    let res_type = u16::from_le_bytes(grp_bytes[2..4].try_into().ok()?);
    let count = u16::from_le_bytes(grp_bytes[4..6].try_into().ok()?) as usize;
    if reserved != 0 || res_type != 1 || count == 0 {
        return None;
    }

    struct PeIconCandidate<'a> {
        width: u32,
        height: u32,
        bpp: u16,
        payload: &'a [u8],
    }

    let mut candidates = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 14;
        if off + 14 > grp_bytes.len() {
            break;
        }
        let dir_w = grp_bytes[off];
        let dir_h = grp_bytes[off + 1];
        let dir_bpp = u16::from_le_bytes(grp_bytes[off + 6..off + 8].try_into().unwrap_or([0; 2]));
        let icon_id =
            u16::from_le_bytes(grp_bytes[off + 12..off + 14].try_into().unwrap_or([0; 2]));

        let Some(payload) =
            (unsafe { load_resource_bytes(hmod, RT_ICON, (icon_id as usize) as *const u16) })
        else {
            continue;
        };
        let (width, height, bpp) = inspect_icon_payload_metrics(payload, dir_w, dir_h, dir_bpp);
        candidates.push(PeIconCandidate {
            width,
            height,
            bpp,
            payload,
        });
    }

    candidates.sort_by(|a, b| {
        let key_a = (a.width.max(a.height), a.bpp, a.payload.len());
        let key_b = (b.width.max(b.height), b.bpp, b.payload.len());
        key_b.cmp(&key_a)
    });

    for cand in candidates {
        if let Some(rgba) =
            decode_single_icon_payload(cand.payload, cand.width, cand.height, cand.bpp)
        {
            return Some(rgba);
        }
    }

    None
}

/// Extracts the highest-resolution icon embedded in a Windows PE `.exe` or `.dll` directly
/// from its `RT_GROUP_ICON` / `RT_ICON` resources.
#[cfg(windows)]
pub fn extract_pe_icon_rgba(exe_path: &str, icon_index: Option<i32>) -> Option<ExtractedIcon> {
    let wide = to_wide_null(exe_path);
    unsafe {
        let mut hmod = LoadLibraryExW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        );
        if hmod.is_null() {
            hmod = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_DATAFILE);
        }

        if hmod.is_null() {
            // File could not be mapped directly (e.g. protected/locked binary): fall back to
            // PrivateExtractIconsW at high resolution, then SHGetFileInfoW.
            return extract_exe_icon_shell_fallback(&wide, icon_index.unwrap_or(0));
        }

        let mut groups: Vec<PeResName> = Vec::new();
        let _ = EnumResourceNamesW(
            hmod,
            RT_GROUP_ICON,
            Some(enum_group_icons_cb),
            (&mut groups as *mut Vec<PeResName>) as isize,
        );

        let result = if groups.is_empty() {
            // PE opened cleanly and genuinely contains zero embedded icon resources.
            None
        } else {
            let ordered_indices: Vec<usize> = match icon_index {
                Some(neg) if neg < 0 => {
                    let target_id = neg.unsigned_abs() as u16;
                    let mut order = Vec::with_capacity(groups.len());
                    if let Some(pos) = groups
                        .iter()
                        .position(|g| matches!(g, PeResName::Int(id) if *id == target_id))
                    {
                        order.push(pos);
                    }
                    for i in 0..groups.len() {
                        if !order.contains(&i) {
                            order.push(i);
                        }
                    }
                    order
                }
                Some(idx) if idx >= 0 && (idx as usize) < groups.len() => {
                    let mut order = Vec::with_capacity(groups.len());
                    order.push(idx as usize);
                    for i in 0..groups.len() {
                        if i != idx as usize {
                            order.push(i);
                        }
                    }
                    order
                }
                _ => (0..groups.len()).collect(),
            };

            let mut decoded = None;
            for idx in ordered_indices {
                if let Some(rgba) = decode_group_icon_best_rgba(hmod, &groups[idx]) {
                    let (w, h) = rgba.dimensions();
                    decoded = Some(ExtractedIcon {
                        rgba,
                        source_width: w,
                        source_height: h,
                        is_square_icon: true,
                        from_executable: true,
                    });
                    break;
                }
            }
            decoded
        };

        FreeLibrary(hmod);
        result
    }
}

#[cfg(windows)]
unsafe fn extract_exe_icon_shell_fallback(wide: &[u16], icon_index: i32) -> Option<ExtractedIcon> {
    for dim in [256i32, 128, 64, 48] {
        let mut hicon: HICON = std::ptr::null_mut();
        let mut icon_id: u32 = 0;
        let extracted = unsafe {
            PrivateExtractIconsW(
                wide.as_ptr(),
                icon_index,
                dim,
                dim,
                &mut hicon,
                &mut icon_id,
                1,
                0,
            )
        };
        if extracted != 0 && extracted != u32::MAX && !hicon.is_null() {
            let rgba = unsafe { hicon_to_rgba(hicon) };
            unsafe { DestroyIcon(hicon) };
            if let Some(rgba) = rgba {
                let (w, h) = rgba.dimensions();
                if !is_all_transparent(&rgba) {
                    return Some(ExtractedIcon {
                        rgba,
                        source_width: w,
                        source_height: h,
                        is_square_icon: true,
                        from_executable: true,
                    });
                }
            }
        }
    }

    let mut shfi: SHFILEINFOW = unsafe { zeroed() };
    let res = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut shfi,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 || shfi.hIcon.is_null() {
        return None;
    }

    let rgba = unsafe { hicon_to_rgba(shfi.hIcon) };
    unsafe { DestroyIcon(shfi.hIcon) };
    rgba.map(|rgba| {
        let (w, h) = rgba.dimensions();
        ExtractedIcon {
            rgba,
            source_width: w,
            source_height: h,
            is_square_icon: true,
            from_executable: true,
        }
    })
}

#[cfg(windows)]
fn decode_icon_payload_via_win32(raw: &[u8], width: u32, height: u32) -> Option<RgbaImage> {
    unsafe {
        let hicon = CreateIconFromResourceEx(
            raw.as_ptr(),
            raw.len() as u32,
            1,
            0x0003_0000,
            width as i32,
            height as i32,
            LR_DEFAULTCOLOR,
        );
        if hicon.is_null() {
            return None;
        }
        let rgba = hicon_to_rgba(hicon);
        DestroyIcon(hicon);
        rgba
    }
}

#[cfg(windows)]
unsafe fn hicon_to_rgba(hicon: HICON) -> Option<RgbaImage> {
    let mut icon_info: ICONINFO = unsafe { zeroed() };
    if unsafe { GetIconInfo(hicon, &mut icon_info) } == 0 {
        return None;
    }

    let hbm_color = icon_info.hbmColor;
    let hbm_mask = icon_info.hbmMask;

    let result = (|| {
        if hbm_color.is_null() {
            return None;
        }

        let mut bmp: BITMAP = unsafe { zeroed() };
        if unsafe {
            GetObjectW(
                hbm_color,
                size_of::<BITMAP>() as i32,
                (&mut bmp as *mut BITMAP).cast(),
            )
        } == 0
        {
            return None;
        }

        let width = bmp.bmWidth as u32;
        let height = bmp.bmHeight.unsigned_abs();
        if width == 0 || height == 0 || width > 1024 || height > 1024 {
            return None;
        }

        let hdc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if hdc.is_null() {
            return None;
        }

        let mut bmi: BITMAPINFO = unsafe { zeroed() };
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..unsafe { zeroed() }
        };

        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let lines = unsafe {
            GetDIBits(
                hdc,
                hbm_color,
                0,
                height,
                pixels.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };

        if lines == 0 {
            unsafe { DeleteDC(hdc) };
            return None;
        }

        // If all alpha bytes are 0 (legacy 24-bit or zero-alpha 32-bit icon), recover alpha from mask bitmap
        let has_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
        if !has_alpha && !hbm_mask.is_null() {
            let mut mask_pixels = vec![0u8; (width * height * 4) as usize];
            let mask_lines = unsafe {
                GetDIBits(
                    hdc,
                    hbm_mask,
                    0,
                    height,
                    mask_pixels.as_mut_ptr().cast(),
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_lines != 0 {
                for (px, m) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask_pixels.as_chunks::<4>().0.iter())
                {
                    px[3] = if m[0] == 0 { 255 } else { 0 };
                }
            } else {
                for px in pixels.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        }

        unsafe { DeleteDC(hdc) };

        // Convert BGRA -> RGBA
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }

        RgbaImage::from_raw(width, height, pixels)
    })();

    if !hbm_color.is_null() {
        unsafe { DeleteObject(hbm_color) };
    }
    if !hbm_mask.is_null() {
        unsafe { DeleteObject(hbm_mask) };
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_png_bytes(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut img = RgbaImage::new(width, height);
        for p in img.pixels_mut() {
            *p = image::Rgba(color);
        }
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn ico_decoder_selects_highest_resolution_entry_over_first_small_entry() {
        let small = make_png_bytes(16, 16, [255, 0, 0, 255]);
        let medium = make_png_bytes(32, 32, [0, 255, 0, 255]);
        let large = make_png_bytes(256, 256, [0, 128, 255, 255]);

        let entries: &[(u8, u8, &[u8])] = &[
            (16, 16, &small),
            (32, 32, &medium),
            (0, 0, &large), // 0 == 256 in ICO directory format
        ];

        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&(entries.len() as u16).to_le_bytes());

        let mut data_offset = 6u32 + (entries.len() as u32) * 16;
        for &(w, h, payload) in entries {
            ico.push(w);
            ico.push(h);
            ico.push(0);
            ico.push(0);
            ico.extend_from_slice(&1u16.to_le_bytes());
            ico.extend_from_slice(&32u16.to_le_bytes());
            ico.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            ico.extend_from_slice(&data_offset.to_le_bytes());
            data_offset += payload.len() as u32;
        }
        for &(_, _, payload) in entries {
            ico.extend_from_slice(payload);
        }

        let decoded = decode_ico_best_rgba(&ico).expect("should decode multi-res ico");
        assert_eq!(decoded.dimensions(), (256, 256));
        assert_eq!(decoded.get_pixel(0, 0).0, [0, 128, 255, 255]);
    }

    #[test]
    fn split_icon_location_handles_indices_and_commas_in_paths() {
        assert_eq!(
            split_icon_location(r#""C:\Games\Overwatch\Overwatch.exe",0"#),
            (r#"C:\Games\Overwatch\Overwatch.exe"#, Some(0))
        );
        assert_eq!(
            split_icon_location(r#"C:\Games\Foo\Foo.exe,-101"#),
            (r#"C:\Games\Foo\Foo.exe"#, Some(-101))
        );
        assert_eq!(
            split_icon_location(r#"C:\Games\Tom, Jerry\Game.exe"#),
            (r#"C:\Games\Tom, Jerry\Game.exe"#, None)
        );
    }

    #[test]
    fn prefers_square_icon_over_wide_wordmark_logo() {
        let tmp = tempfile::tempdir().unwrap();
        let wide_logo = tmp.path().join("logo.png");
        let square_ico = tmp.path().join("game.ico");

        fs::write(&wide_logo, make_png_bytes(640, 192, [200, 200, 200, 255])).unwrap();
        let hi_res = make_png_bytes(128, 128, [30, 160, 250, 255]);
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.push(128);
        ico.push(128);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(hi_res.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&hi_res);
        fs::write(&square_ico, ico).unwrap();

        let mut game = GameEntry::with_defaults(
            "431960".into(),
            "Wallpaper Engine".into(),
            GameSource::Steam,
        );
        game.install_dir = Some(tmp.path().to_string_lossy().to_string());
        game.icon_path = Some(wide_logo.to_string_lossy().to_string());

        let extracted = extract_best_game_icon_rgba(&game).expect("should find square ico");
        assert!(extracted.is_square_icon);
        assert_eq!(extracted.source_width, 128);
        assert_eq!(extracted.source_height, 128);
    }

    #[test]
    fn ranked_game_executables_prioritizes_real_game_exe_over_helpers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("distribution")).unwrap();
        fs::create_dir_all(root.join("EasyAntiCheat")).unwrap();

        fs::write(root.join("wallpaper64.exe"), b"MZ").unwrap();
        fs::write(root.join("wallpaper32.exe"), b"MZ").unwrap();
        fs::write(root.join("launcher.exe"), b"MZ").unwrap();
        fs::write(root.join("installer.exe"), b"MZ").unwrap();
        fs::write(root.join("bin").join("wallpaperservice64.exe"), b"MZ").unwrap();
        fs::write(root.join("distribution").join("wallpaper64.exe"), b"MZ").unwrap();
        fs::write(
            root.join("EasyAntiCheat").join("EasyAntiCheat_EOS_Setup.exe"),
            b"MZ",
        )
        .unwrap();

        let ranked = find_ranked_game_executables(&root.to_string_lossy(), "Wallpaper Engine");
        assert!(!ranked.is_empty());
        assert!(
            ranked[0].to_lowercase().ends_with("\\wallpaper64.exe")
                && !ranked[0].to_lowercase().contains("distribution"),
            "Expected root wallpaper64.exe first, got: {ranked:?}"
        );
        assert!(ranked
            .iter()
            .all(|p| !p.to_lowercase().contains("installer")
                && !p.to_lowercase().contains("easyanticheat")));
    }

    #[cfg(windows)]
    #[test]
    fn extracts_full_resolution_icon_from_real_windows_pe_executable() {
        // Test against a standard Windows system executable guaranteed to exist on Windows
        let explorer = r"C:\Windows\explorer.exe";
        if Path::new(explorer).exists() {
            let icon = extract_pe_icon_rgba(explorer, None).expect("explorer.exe should have PE icon");
            assert!(icon.is_square_icon);
            assert!(icon.from_executable);
            assert!(
                icon.source_width >= 64 && icon.source_height >= 64,
                "Expected >=64px native icon from explorer.exe, got {}x{}",
                icon.source_width,
                icon.source_height
            );
        }
    }

    #[test]
    fn xbox_game_prefers_square_high_res_tile_over_banner() {
        let tmp = tempfile::tempdir().unwrap();
        let tile = tmp.path().join("Square150x150Logo.scale-400.png");
        let banner = tmp.path().join("Wide310x150Logo.png");
        fs::write(&tile, make_png_bytes(600, 600, [16, 124, 16, 255])).unwrap();
        fs::write(&banner, make_png_bytes(620, 300, [255, 0, 0, 255])).unwrap();

        let mut game = GameEntry::with_defaults(
            "xbox:halo".into(),
            "Halo Infinite".into(),
            GameSource::Xbox,
        );
        game.install_dir = Some(tmp.path().to_string_lossy().to_string());
        game.icon_path = Some(tile.to_string_lossy().to_string());
        game.banner_path = Some(banner.to_string_lossy().to_string());

        let extracted = extract_best_game_icon_rgba(&game).expect("should load Xbox square tile");
        assert!(extracted.is_square_icon);
        assert_eq!(extracted.source_width, 600);
        assert_eq!(extracted.source_height, 600);
    }

    #[test]
    fn low_res_32px_icon_is_upgraded_to_high_res_square_icon() {
        let tmp = tempfile::tempdir().unwrap();
        let tiny_jpg = tmp.path().join("steam_tiny.png");
        let hd_ico = tmp.path().join("game.ico");

        fs::write(&tiny_jpg, make_png_bytes(32, 32, [200, 50, 50, 255])).unwrap();
        let hi_res = make_png_bytes(256, 256, [20, 220, 120, 255]);
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.push(0);
        ico.push(0);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(hi_res.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&hi_res);
        fs::write(&hd_ico, ico).unwrap();

        let mut game = GameEntry::with_defaults("12345".into(), "Test Game".into(), GameSource::Steam);
        game.install_dir = Some(tmp.path().to_string_lossy().to_string());
        game.icon_path = Some(tiny_jpg.to_string_lossy().to_string());

        let extracted = extract_best_game_icon_rgba(&game).expect("should upgrade to 256x256 ico");
        assert_eq!(extracted.source_width, 256);
        assert_eq!(extracted.source_height, 256);
    }
}
