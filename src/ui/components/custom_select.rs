use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::ui::theme;

pub struct SelectOption {
    pub value: String,
    pub label: String,
}

/// Exact custom dropdown matching `.custom-select-container` / `.custom-select-trigger` / `.custom-select-options`.
pub fn render_custom_select<FToggle, FSelect>(
    id: &'static str,
    options: Vec<SelectOption>,
    selected_value: &str,
    is_open: bool,
    on_toggle: FToggle,
    on_select: FSelect,
) -> Div
where
    FToggle: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    FSelect: Fn(String, &mut Window, &mut App) + 'static + Clone,
{
    let selected_label = options
        .iter()
        .find(|o| o.value == selected_value)
        .map(|o| o.label.clone())
        .or_else(|| options.first().map(|o| o.label.clone()))
        .unwrap_or_default();

    let trigger = div()
        .id(id)
        .w_full()
        .bg(if is_open {
            theme::surface_hover()
        } else {
            theme::surface_select_bg()
        })
        .border_1()
        .border_color(if is_open {
            rgba(0xf8fafc80).into()
        } else {
            theme::border_color()
        })
        .when(is_open, |el| el.rounded_t(px(8.0)))
        .when(!is_open, |el| el.rounded(px(8.0)))
        .pt(px(11.0))
        .pb(px(11.0))
        .pl(px(16.0))
        .pr(px(14.0))
        .text_size(px(15.0))
        .text_color(theme::text_main())
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .hover(|s| {
            s.border_color(theme::border_hover())
                .bg(theme::surface_hover())
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_toggle(ev, window, cx);
        })
        .child(div().truncate().child(selected_label))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(if is_open {
                    theme::accent_hover()
                } else {
                    theme::text_muted()
                })
                .child(if is_open { "▲" } else { "▼" }),
        );

    let mut container = div().relative().w_full().child(trigger);

    if is_open {
        let total = options.len();
        let mut list = div()
            .id(SharedString::from(format!("{id}-options-scroll")))
            .flex()
            .flex_col()
            .max_h(px(330.0))
            .overflow_y_scrollbar();

        for (idx, opt) in options.into_iter().enumerate() {
            let is_selected = opt.value == selected_value;
            let is_last = idx + 1 == total;
            let val_clone = opt.value.clone();
            let on_sel = on_select.clone();

            list = list.child(
                div()
                    .id((id, idx))
                    .w_full()
                    .py(px(10.0))
                    .px(px(16.0))
                    .text_size(px(14.0))
                    .cursor_pointer()
                    .when(is_last, |el| el.rounded_b(px(10.0)))
                    .when(is_selected, |el| {
                        el.bg(rgba(0xf8fafc33))
                            .text_color(theme::accent())
                    })
                    .when(!is_selected, |el| {
                        el.text_color(theme::text_main())
                    })
                    .hover(|s| {
                        s.bg(rgba(0xf8fafc1f))
                            .text_color(theme::accent_hover())
                            .pl(px(20.0))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_sel(val_clone.clone(), window, cx);
                    })
                    .child(opt.label),
            );
        }

        let dropdown = deferred(
            div()
                .absolute()
                .top_full()
                .left_0()
                .right_0()
                .bg(theme::bg_panel())
                .border_1()
                .border_t_0()
                .border_color(rgba(0xf8fafc80))
                .rounded_b(px(10.0))
                .overflow_hidden()
                .shadow(vec![BoxShadow {
                    color: rgba(0x00000080).into(),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(25.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(list),
        )
        .with_priority(50);

        container = container.child(dropdown);
    }

    container
}
