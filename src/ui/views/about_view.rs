use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::ui::app_view::MainWindowView;
use crate::ui::theme;

pub const PATREON_URL: &str = "https://www.patreon.com/cw/Merserk";

const DOC_ITEMS: &[(&str, &str)] = &[
    ("doc_scan_title", "doc_scan_desc"),
    ("doc_manual_title", "doc_manual_desc"),
    ("doc_optimize_launch_title", "doc_optimize_launch_desc"),
    ("doc_ram_title", "doc_ram_desc"),
    ("doc_cpu_core_optimization_title", "doc_cpu_core_optimization_desc"),
    ("doc_priority_title", "doc_priority_desc"),
    ("doc_gpu_priority_title", "doc_gpu_priority_desc"),
    ("doc_io_priority_title", "doc_io_priority_desc"),
    ("doc_performance_power_plan_title", "doc_performance_power_plan_desc"),
    ("doc_packages_title", "doc_packages_desc"),
    ("doc_rollback_title", "doc_rollback_desc"),
    ("doc_backup_title", "doc_backup_desc"),
    ("doc_log_title", "doc_log_desc"),
    ("doc_stats_title", "doc_stats_desc"),
    ("doc_hide_title", "doc_hide_desc"),
    ("doc_close_after_title", "doc_close_after_desc"),
    ("doc_language_title", "doc_language_desc"),
];

pub fn render_about_view(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> AnyElement {
    let mut doc_list = div().mt(px(12.0)).flex().flex_col().gap(px(8.0));

    for (idx, &(title_key, desc_key)) in DOC_ITEMS.iter().enumerate() {
        let is_open = view.open_doc_items.contains(&idx);
        let mut item = div()
            .rounded(px(8.0))
            .border_1()
            .border_color(theme::border_color())
            .bg(theme::surface_dark_20())
            .overflow_hidden()
            .hover(|s| s.bg(theme::surface_card()))
            .flex()
            .flex_col()
            .child(
                div()
                    .id(("doc-item-header", idx))
                    .py(px(8.0))
                    .px(px(14.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .when(is_open, |el| {
                        el.border_b_1().border_color(rgba(0xffffff0d))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_doc_item(idx, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_open {
                                theme::accent()
                            } else {
                                theme::text_main()
                            })
                            .child(view.i18n.t(title_key)),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(if is_open {
                                theme::accent()
                            } else {
                                theme::text_muted()
                            })
                            .child(if is_open { "▲" } else { "▼" }),
                    ),
            );

        if is_open {
            item = item.child(
                div()
                    .py(px(10.0))
                    .px(px(14.0))
                    .text_size(px(14.5))
                    .line_height(px(21.0))
                    .text_color(theme::text_muted())
                    .child(view.i18n.t(desc_key)),
            );
        }

        doc_list = doc_list.child(item);
    }

    let divider = || {
        div()
            .w_full()
            .h(px(1.0))
            .mt(px(32.0))
            .mb(px(16.0))
            .bg(theme::border_color())
    };

    div()
        .id("view-about-scroll")
        .size_full()
        .pr(px(4.0))
        .overflow_y_scrollbar()
        .child(
            div()
                .p(px(14.0))
                .pb(px(28.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .debug_selector(|| "about-title".to_string())
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(38.0))
                        .line_height(px(40.0))
                        .mb(px(12.0))
                        .text_color(theme::accent())
                        .child(view.i18n.t("about_title").to_uppercase()),
                )
                .child(
                    div()
                        .text_size(px(16.0))
                        .line_height(px(24.0))
                        .text_color(theme::text_muted())
                        .child(view.i18n.t("about_desc_main")),
                )
                .child(divider())
                .child(
                    div()
                        .debug_selector(|| "about-credits-section".to_string())
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .mt(px(12.0))
                                .font_family(theme::FONT_BOLD)
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(26.0))
                                .mb(px(10.0))
                                .text_color(theme::text_main())
                                .child(view.i18n.t("credits_title")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap(px(10.0))
                                .text_size(px(15.0))
                                .text_color(theme::text_main())
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(view.i18n.t("author_label"))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme::accent())
                                                .child("Merserk"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(18.0))
                                        .child(
                                            div()
                                                .id("btn-third-party-license")
                                                .debug_selector(|| {
                                                    "btn-third-party-license".to_string()
                                                })
                                                .text_color(theme::accent())
                                                .underline()
                                                .cursor_pointer()
                                                .hover(|s| s.text_color(theme::accent_hover()))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_license_modal(cx);
                                                }))
                                                .child(view.i18n.t("third_party_license")),
                                        )
                                        .child(
                                            div()
                                                .id("btn-patreon")
                                                .debug_selector(|| "btn-patreon".to_string())
                                                .text_color(theme::accent())
                                                .underline()
                                                .cursor_pointer()
                                                .hover(|s| s.text_color(theme::accent_hover()))
                                                .on_click(|_, _, cx| {
                                                    cx.open_url(PATREON_URL);
                                                })
                                                .child("Patreon"),
                                        ),
                                ),
                        ),
                )
                .child(divider())
                .child(
                    div()
                        .debug_selector(|| "about-docs-section".to_string())
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .mt(px(12.0))
                                .font_family(theme::FONT_BOLD)
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(26.0))
                                .mb(px(12.0))
                                .text_color(theme::text_main())
                                .child(view.i18n.t("documentation_title")),
                        )
                        .child(doc_list),
                ),
        )
        .into_any_element()
}
