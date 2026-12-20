use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::*;

use crate::i18n::SUPPORTED_LANGUAGES;
use crate::ui::app_view::MainWindowView;
use crate::ui::components::custom_select::{render_custom_select, SelectOption};
use crate::ui::components::toggle::render_toggle_row;
use crate::ui::theme;

pub fn render_settings_view(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> AnyElement {
    let language_options: Vec<SelectOption> = SUPPORTED_LANGUAGES
        .iter()
        .map(|(code, key)| SelectOption {
            value: (*code).to_string(),
            label: view.i18n.t(key),
        })
        .collect();

    let entity = cx.entity().clone();
    let entity_sel = entity.clone();

    let language_select = render_custom_select(
        "ui-language-select",
        language_options,
        &view.config.ui.language,
        view.language_dropdown_open,
        move |_, _, cx| {
            entity.update(cx, |this, cx| {
                this.source_dropdown_open = false;
                this.language_dropdown_open = !this.language_dropdown_open;
                cx.notify();
            });
        },
        move |lang, window, cx| {
            entity_sel.update(cx, |this, cx| {
                this.language_dropdown_open = false;
                this.set_language(&lang, window, cx);
            });
        },
    );

    let language_row = div()
        .mt(px(16.0))
        .mb(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .w(px(145.0))
                .flex_shrink_0()
                .text_size(px(15.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("language_label")),
        )
        .child(div().flex_1().min_w_0().child(language_select));

    div()
        .id("view-settings-scroll")
        .size_full()
        .pr(px(4.0))
        .overflow_y_scrollbar()
        .child(
            div()
                .p(px(14.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(26.0))
                        .mb(px(12.0))
                        .text_color(theme::text_main())
                        .child(view.i18n.t("settings_title")),
                )
                .child(
                    div()
                        .text_size(px(16.0))
                        .text_color(theme::text_muted())
                        .child(view.i18n.t("settings_desc")),
                )
                .child(language_row)
                .child(div().mt(px(20.0)).child(render_toggle_row(
                    "cb-close-after-launch",
                    view.i18n.t("close_after_launch"),
                    view.config.ui.close_after_launch,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.toggle_close_after_launch(cx);
                    }),
                )))
                .child(div().mt(px(6.0)).child(render_toggle_row(
                    "cb-disable-scan-on-launch",
                    view.i18n.t("disable_scan_on_launch"),
                    view.config.ui.disable_scan_on_launch,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.toggle_disable_scan_on_launch(cx);
                    }),
                )))
                .child(div().mt(px(6.0)).child(render_toggle_row(
                    "cb-show-hidden",
                    view.i18n.t("show_hidden"),
                    view.config.ui.show_hidden_games,
                    false,
                    cx.listener(|this, _, _, cx| {
                        this.toggle_show_hidden_games(cx);
                    }),
                ))),
        )
        .into_any_element()
}
