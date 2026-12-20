use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::ui::theme;

/// Renders the exact Game Optima 58x30 pill toggle switch from style.css.
pub fn render_toggle_switch(checked: bool, disabled: bool) -> Div {
    let knob = div()
        .absolute()
        .top(px(3.0))
        .left(if checked { px(31.0) } else { px(3.0) })
        .w(px(22.0))
        .h(px(22.0))
        .rounded_full()
        .when(checked, |el| {
            el.bg(theme::accent_gradient()).shadow(vec![BoxShadow {
                color: rgba(0xf8fafcbf).into(),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(10.0),
                spread_radius: px(0.0),
                inset: false,
            }])
        })
        .when(!checked, |el| el.bg(theme::toggle_knob_off()));

    div()
        .relative()
        .w(px(58.0))
        .h(px(30.0))
        .flex_shrink_0()
        .rounded(px(30.0))
        .border_1()
        .border_color(theme::toggle_track_border())
        .bg(theme::toggle_track_bg())
        .when(disabled, |el| el.opacity(0.45))
        .child(knob)
}

/// Renders a standard single-label toggle row (`.toggle-row`).
pub fn render_toggle_row<F>(
    id: impl Into<ElementId>,
    label: String,
    checked: bool,
    disabled: bool,
    on_toggle: F,
) -> Stateful<Div>
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(13.0))
        .mb(px(14.0))
        .when(!disabled, |el| el.cursor_pointer().on_click(on_toggle))
        .when(disabled, |el| el.cursor_default())
        .child(render_toggle_switch(checked, disabled))
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_main())
                .child(label),
        )
}
