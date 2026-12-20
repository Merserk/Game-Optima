use gpui_kit::{
    linear_color_stop, linear_gradient, px, rgb, rgba, Background, Hsla, Pixels,
};

pub const WINDOW_WIDTH: f32 = 1280.0;
pub const WINDOW_HEIGHT: f32 = 960.0;
pub const HEADER_HEIGHT: f32 = 40.0;
pub const SIDEBAR_WIDTH: f32 = 330.0;

pub const FONT_UI: &str = "Titillium Web";
pub const FONT_BOLD: &str = "Oswald";
pub const FONT_HEADING: &str = "Teko";
pub const FONT_MONO: &str = "Consolas";

pub fn bg_main() -> Hsla {
    rgb(0x0d0e15).into()
}

pub fn bg_panel() -> Hsla {
    rgb(0x171a24).into()
}

pub fn bg_header() -> Hsla {
    rgba(0x0a0c13f2).into() // rgba(10, 12, 19, 0.95)
}

pub fn bg_sidebar() -> Hsla {
    rgba(0x090b12eb).into() // rgba(9, 11, 18, 0.92)
}

pub fn accent() -> Hsla {
    rgb(0xf8fafc).into()
}

pub fn accent_hover() -> Hsla {
    rgb(0xffffff).into()
}

pub fn text_main() -> Hsla {
    rgb(0xdfdfdf).into()
}

pub fn text_muted() -> Hsla {
    rgb(0x8c92ad).into()
}

pub fn text_dark() -> Hsla {
    rgb(0x000000).into()
}

pub fn border_color() -> Hsla {
    rgba(0xffffff14).into() // rgba(255, 255, 255, 0.08)
}

pub fn border_subtle() -> Hsla {
    rgba(0xffffff1f).into() // rgba(255, 255, 255, 0.12)
}

pub fn border_focus() -> Hsla {
    rgba(0xf8fafc8c).into() // rgba(248, 250, 252, 0.55)
}

pub fn border_hover() -> Hsla {
    rgba(0xf8fafc66).into() // rgba(248, 250, 252, 0.40)
}

pub fn danger() -> Hsla {
    rgb(0xff5e5e).into()
}

pub fn warning() -> Hsla {
    rgb(0xf0c356).into()
}

pub fn surface_subtle() -> Hsla {
    rgba(0xffffff05).into() // rgba(255, 255, 255, 0.02)
}

pub fn surface_card() -> Hsla {
    rgba(0xffffff08).into() // rgba(255, 255, 255, 0.03)
}

pub fn surface_input() -> Hsla {
    rgba(0xffffff0a).into() // rgba(255, 255, 255, 0.04)
}

pub fn surface_hover() -> Hsla {
    rgba(0xffffff0d).into() // rgba(255, 255, 255, 0.05)
}

pub fn surface_btn() -> Hsla {
    rgba(0xffffff14).into() // rgba(255, 255, 255, 0.08)
}

pub fn surface_btn_hover() -> Hsla {
    rgba(0xffffff24).into() // rgba(255, 255, 255, 0.14)
}

pub fn surface_active_item() -> Hsla {
    rgba(0xf8fafc1f).into() // rgba(248, 250, 252, 0.12)
}

pub fn surface_active_nav() -> Hsla {
    rgba(0xf8fafc2e).into() // rgba(248, 250, 252, 0.18)
}

pub fn surface_select_bg() -> Hsla {
    rgba(0x00000073).into() // rgba(0, 0, 0, 0.45)
}

pub fn surface_dark_20() -> Hsla {
    rgba(0x00000033).into() // rgba(0, 0, 0, 0.20)
}

pub fn surface_dark_35() -> Hsla {
    rgba(0x00000059).into() // rgba(0, 0, 0, 0.35)
}

pub fn overlay_backdrop() -> Hsla {
    rgba(0x080a10f0).into() // rgba(8, 10, 16, 0.94)
}

pub fn context_menu_bg() -> Hsla {
    rgba(0x12141dfa).into() // rgba(18, 20, 29, 0.98)
}

pub fn toggle_track_bg() -> Hsla {
    rgb(0x111622).into()
}

pub fn toggle_track_border() -> Hsla {
    rgb(0x202637).into()
}

pub fn toggle_knob_off() -> Hsla {
    rgb(0x2b3246).into()
}

pub fn main_bg_gradient() -> Background {
    linear_gradient(
        150.0,
        linear_color_stop(rgb(0x0c0e14), 0.0),
        linear_color_stop(rgb(0x101420), 1.0),
    )
}

pub fn accent_gradient() -> Background {
    linear_gradient(
        135.0,
        linear_color_stop(rgb(0xffffff), 0.0),
        linear_color_stop(rgb(0xcbd5e1), 1.0),
    )
}

pub fn accent_gradient_hover() -> Background {
    linear_gradient(
        135.0,
        linear_color_stop(rgb(0xffffff), 0.0),
        linear_color_stop(rgb(0xe2e8f0), 1.0),
    )
}

pub fn danger_gradient() -> Background {
    linear_gradient(
        135.0,
        linear_color_stop(rgb(0xff5e5e), 0.0),
        linear_color_stop(rgb(0xcc0000), 1.0),
    )
}

pub fn danger_gradient_hover() -> Background {
    linear_gradient(
        135.0,
        linear_color_stop(rgb(0xff7b7b), 0.0),
        linear_color_stop(rgb(0xe60000), 1.0),
    )
}

pub fn header_height() -> Pixels {
    px(HEADER_HEIGHT)
}

pub fn sidebar_width() -> Pixels {
    px(SIDEBAR_WIDTH)
}
