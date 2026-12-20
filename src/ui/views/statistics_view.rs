use std::collections::HashMap;

use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::ui::app_view::{format_ram_value, MainWindowView};
use crate::ui::theme;

pub fn render_statistics_view(
    view: &MainWindowView,
    cx: &mut Context<MainWindowView>,
) -> AnyElement {
    let stats = &view.config.statistics;
    let games_by_id: HashMap<&str, _> = view
        .games
        .iter()
        .map(|g| (g.app_id.as_str(), g))
        .collect();

    let mut rows: Vec<(String, String, u64, f64)> = stats
        .per_game
        .iter()
        .filter(|(_, entry)| entry.launches > 0)
        .map(|(app_id, entry)| {
            let name = games_by_id
                .get(app_id.as_str())
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("Game {app_id}"));
            (app_id.clone(), name, entry.launches, entry.ram_freed_mb)
        })
        .collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2));
    rows.truncate(8);

    let launches_card = div()
        .flex_1()
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .bg(theme::surface_card())
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(14.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("total_launches").to_uppercase()),
        )
        .child(
            div()
                .font_family(theme::FONT_HEADING)
                .font_weight(FontWeight::BOLD)
                .text_size(px(38.0))
                .line_height(px(38.0))
                .text_color(theme::accent())
                .child(stats.total_launches.to_string()),
        );

    let ram_card = div()
        .flex_1()
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .bg(theme::surface_card())
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(14.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("total_ram_freed").to_uppercase()),
        )
        .child(
            div()
                .font_family(theme::FONT_HEADING)
                .font_weight(FontWeight::BOLD)
                .text_size(px(38.0))
                .line_height(px(38.0))
                .text_color(theme::accent())
                .child(format_ram_value(stats.total_ram_freed_mb)),
        );

    let mut top_games_list = div()
        .id("stat-top-games")
        .flex_1()
        .min_h_0()
        .w_full()
        .p(px(14.0))
        .overflow_y_scrollbar()
        .flex()
        .flex_col();

    if rows.is_empty() {
        top_games_list = top_games_list.child(
            div()
                .text_size(px(15.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("no_launch_data")),
        );
    } else {
        let total_rows = rows.len();
        let launches_label = view.i18n.t("launches_label");
        for (idx, (app_id, name, launches, ram_mb)) in rows.into_iter().enumerate() {
            let icon_img = view.cached_icon(&app_id);
            let fallback_char = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());

            let icon_wrap = match icon_img {
                Some(img_arc) => div()
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Render(img_arc))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
                None => div()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(4.0))
                    .flex_shrink_0()
                    .border_1()
                    .border_color(theme::border_color())
                    .bg(theme::surface_hover())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(px(9.0))
                            .text_color(theme::text_main())
                            .child(fallback_char),
                    ),
            };

            let is_last = idx + 1 == total_rows;
            top_games_list = top_games_list.child(
                div()
                    .w_full()
                    .py(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.0))
                    .text_size(px(15.0))
                    .text_color(theme::text_main())
                    .when(!is_last, |el| {
                        el.border_b_1()
                            .border_dashed()
                            .border_color(theme::border_color())
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon_wrap)
                            .child(div().truncate().child(format!("{}. {name}", idx + 1))),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(format!("{launches} {launches_label}")),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(format_ram_value(ram_mb)),
                    ),
            );
        }
    }

    let top_games_box = div()
        .id("stat-top-games-frame")
        .debug_selector(|| "stat-top-games-frame".to_string())
        .flex_1()
        .min_h(px(160.0))
        .mb(px(16.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .bg(theme::surface_subtle())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(top_games_list);

    let reset_btn = div()
        .id("btn-reset-stats")
        .debug_selector(|| "btn-reset-stats".to_string())
        .flex_shrink_0()
        .self_start()
        .rounded(px(18.0))
        .border_1()
        .border_color(theme::border_color())
        .bg(theme::surface_btn())
        .py(px(9.0))
        .px(px(14.0))
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_main())
        .cursor_pointer()
        .hover(|s| s.bg(theme::surface_btn_hover()))
        .on_click(cx.listener(|this, _, _, cx| {
            this.request_reset_statistics(cx);
        }))
        .child(view.i18n.t("btn_reset_stats"));

    div()
        .size_full()
        .p(px(14.0))
        .pb(px(20.0))
        .flex()
        .flex_col()
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(26.0))
                .mb(px(12.0))
                .text_color(theme::text_main())
                .child(view.i18n.t("stats_title")),
        )
        .child(
            div()
                .mb(px(20.0))
                .flex()
                .flex_row()
                .gap(px(16.0))
                .child(launches_card)
                .child(ram_card),
        )
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(26.0))
                .mb(px(12.0))
                .text_color(theme::text_main())
                .child(view.i18n.t("top_games")),
        )
        .child(top_games_box)
        .child(reset_btn)
        .into_any_element()
}
