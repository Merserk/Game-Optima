use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui_kit::{AssetSource, RenderImage, Result, SharedString};

use crate::platform::icon_loader::load_render_image_from_bytes_max_dim;

pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
pub const THIRD_PARTY_LICENSES_TEXT: &str = include_str!("../THIRD_PARTY_LICENSES.txt");

pub const EMBEDDED_FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/TitilliumWeb-Regular.ttf"),
    include_bytes!("../assets/fonts/TitilliumWeb-SemiBold.ttf"),
    include_bytes!("../assets/fonts/TitilliumWeb-Bold.ttf"),
    include_bytes!("../assets/fonts/Oswald-Medium.ttf"),
    include_bytes!("../assets/fonts/Oswald-Bold.ttf"),
    include_bytes!("../assets/fonts/Teko-Medium.ttf"),
    include_bytes!("../assets/fonts/Teko-Bold.ttf"),
];

pub fn app_logo_image() -> Option<Arc<RenderImage>> {
    static LOGO: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    // Titlebar renders the logo at 18x18 logical px; 36x36 stays razor-sharp up to 200% DPI
    // while using ~12x less texture RAM than a 128x128 icon.
    LOGO.get_or_init(|| load_render_image_from_bytes_max_dim(APP_ICON_PNG, 36))
        .clone()
}

pub fn load_embedded_fonts(cx: &gpui_kit::App) {
    let fonts: Vec<Cow<'static, [u8]>> = EMBEDDED_FONTS
        .iter()
        .map(|bytes| Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("Warning: failed to load embedded fonts: {err}");
    }
}

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "icon.png" || path == "assets/icon.png" {
            return Ok(Some(Cow::Borrowed(APP_ICON_PNG)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
