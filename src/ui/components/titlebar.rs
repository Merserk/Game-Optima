use gpui_kit::*;

use crate::assets::app_logo_image;
use crate::ui::theme;

/// Exact 40px frameless draggable header bar matching `.draggable-header`.
pub fn render_titlebar() -> impl IntoElement {
    let logo = if let Some(img_arc) = app_logo_image() {
        div()
            .w(px(18.0))
            .h(px(18.0))
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(img_arc))
                    .w(px(18.0))
                    .h(px(18.0))
                    .object_fit(ObjectFit::Cover),
            )
    } else {
        div()
            .w(px(18.0))
            .h(px(18.0))
            .rounded(px(4.0))
            .bg(theme::accent())
    };

    let drag_region = div()
        .id("titlebar-drag-area")
        .flex_1()
        .h_full()
        .flex()
        .flex_row()
        .items_center()
        .pl(px(12.0))
        .gap(px(8.0))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .child(logo)
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(16.0))
                .text_color(theme::accent())
                .child("GAME OPTIMA"),
        );

    let btn_minimize = div()
        .id("btn-minimize")
        .w(px(52.0))
        .h(px(theme::HEADER_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(19.0))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::surface_btn()).text_color(theme::text_main()))
        .on_click(|_, window, _| {
            window.minimize_window();
        })
        .child("-");

    let btn_close = div()
        .id("btn-close")
        .w(px(52.0))
        .h(px(theme::HEADER_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(19.0))
        .text_color(theme::text_muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::danger()).text_color(rgb(0xffffff)))
        .on_click(|_, window, cx| {
            window.remove_window();
            cx.quit();
        })
        .child("x");

    div()
        .w_full()
        .h(px(theme::HEADER_HEIGHT))
        .flex_shrink_0()
        .bg(theme::bg_header())
        .border_b_1()
        .border_color(theme::border_color())
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(drag_region)
        .child(
            div()
                .flex()
                .flex_row()
                .h_full()
                .child(btn_minimize)
                .child(btn_close),
        )
}
