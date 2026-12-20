use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::models::game::GameEntry;
use crate::ui::app_view::MainWindowView;
use crate::ui::components::toggle::render_toggle_row;
use crate::ui::theme;

pub fn render_games_view(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> AnyElement {
    let Some(game) = view.selected_game().cloned() else {
        return render_empty_state(view).into_any_element();
    };

    render_game_details(view, &game, cx).into_any_element()
}

fn render_empty_state(view: &MainWindowView) -> Div {
    div()
        .size_full()
        .border_1()
        .border_dashed()
        .border_color(rgba(0xffffff26))
        .rounded(px(12.0))
        .bg(theme::surface_subtle())
        .p(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .child(
            div()
                .font_family(theme::FONT_HEADING)
                .font_weight(FontWeight::BOLD)
                .text_size(px(42.0))
                .line_height(px(46.0))
                .text_color(theme::accent())
                .text_center()
                .child(view.i18n.t("select_game_title")),
        )
        .child(
            div()
                .max_w(px(580.0))
                .text_size(px(17.0))
                .text_color(theme::text_muted())
                .text_center()
                .child(view.i18n.t("select_game_desc")),
        )
}

fn render_game_details(
    view: &MainWindowView,
    game: &GameEntry,
    cx: &mut Context<MainWindowView>,
) -> impl IntoElement {
    let icon_img = view.cached_icon(&game.app_id);
    let fallback_char = game
        .name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());

    let header_icon = match icon_img {
        Some(img_arc) => div()
            .w(px(64.0))
            .h(px(64.0))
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
            .w(px(64.0))
            .h(px(64.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(theme::border_subtle())
            .bg(theme::surface_hover())
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .font_family(theme::FONT_BOLD)
                    .text_size(px(28.0))
                    .text_color(theme::text_main())
                    .child(fallback_char),
            ),
    };

    let source_label = view.i18n.t(game.source.label_i18n_key());
    let id_display = game.source_id.as_deref().unwrap_or(&game.app_id);
    let source_id_text = view
        .i18n
        .t_params("source_id", &[("source", &source_label), ("id", id_display)]);

    let header_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(16.0))
        .pb(px(14.0))
        .border_b_1()
        .border_color(theme::border_color())
        .child(header_icon)
        .child(
            div()
                .flex()
                .flex_col()
                .justify_center()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(26.0))
                        .mb(px(4.0))
                        .text_color(theme::text_main())
                        .truncate()
                        .child(game.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(theme::text_muted())
                        .child(source_id_text),
                ),
        );

    let install_row = div()
        .mt(px(14.0))
        .mb(px(4.0))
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
                .child(view.i18n.t("install_dir")),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(theme::FONT_MONO)
                .text_size(px(14.0))
                .text_color(rgb(0xffffff))
                .truncate()
                .child(game.display_path().to_string()),
        );

    let (btn_label, btn_disabled, is_exit_btn) = view.launch_button_state(game);
    let is_hidden = view.config.is_hidden(&game.app_id);
    let hide_label = if is_hidden {
        view.i18n.t("unhide_game")
    } else {
        view.i18n.t("btn_hide_game")
    };

    let launch_btn = div()
        .id("btn-optimize-launch")
        .flex_1()
        .rounded(px(18.0))
        .py(px(13.0))
        .px(px(18.0))
        .font_family(theme::FONT_BOLD)
        .font_weight(FontWeight::BOLD)
        .text_size(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .when(is_exit_btn, |el| {
            el.bg(theme::danger_gradient())
                .text_color(rgb(0xffffff))
                .shadow(vec![BoxShadow {
                    color: rgba(0xff5e5e4d).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
        })
        .when(!is_exit_btn, |el| {
            el.bg(theme::accent_gradient())
                .text_color(theme::text_dark())
        })
        .when(btn_disabled, |el| el.opacity(0.5).cursor_not_allowed())
        .when(!btn_disabled, |el| {
            el.cursor_pointer()
                .hover(move |s| {
                    if is_exit_btn {
                        s.bg(theme::danger_gradient_hover())
                    } else {
                        s.bg(theme::accent_gradient_hover())
                    }
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_optimize_and_launch(window, cx);
                }))
        })
        .child(btn_label.to_uppercase());

    let hide_btn = div()
        .id("btn-hide-game")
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
            this.toggle_selected_game_hidden(cx);
        }))
        .child(hide_label);

    let mut actions_row = div()
        .mt(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .child(launch_btn)
        .child(hide_btn);

    if game.is_manual {
        let remove_btn = div()
            .id("btn-remove-manual")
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
                this.request_remove_selected_manual_game(cx);
            }))
            .child(view.i18n.t("btn_remove_manual"));
        actions_row = actions_row.child(remove_btn);
    }

    let top_panel = div()
        .p(px(14.0))
        .flex()
        .flex_col()
        .child(header_row)
        .child(install_row)
        .child(actions_row);

    let settings = view.config.get_game_settings(&game.app_id);

    let options_panel = div()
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
                .child(view.i18n.t("launch_options")),
        )
        .child(render_toggle_row(
            "cb-ram-optimize",
            view.i18n.t("ram_optimize"),
            settings.ram_optimize,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_ram_optimize(cx);
            }),
        ))
        .child(render_toggle_row(
            "cb-cpu-core-optimization",
            view.i18n.t("cpu_core_optimization"),
            settings.cpu_core_optimization,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_cpu_core_opt(cx);
            }),
        ))
        .child(render_toggle_row(
            "cb-high-priority",
            view.i18n.t("high_priority"),
            settings.high_priority,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_high_priority(cx);
            }),
        ))
        .child(render_toggle_row(
            "cb-gpu-priority",
            view.i18n.t("gpu_priority"),
            settings.gpu_priority,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_gpu_priority(cx);
            }),
        ))
        .child(render_toggle_row(
            "cb-io-priority",
            view.i18n.t("io_priority"),
            settings.io_priority,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_io_priority(cx);
            }),
        ))
        .child(render_toggle_row(
            "cb-performance-power-plan",
            view.i18n.t("performance_power_plan"),
            settings.performance_power_plan,
            false,
            cx.listener(|this, _, _, cx| {
                this.toggle_game_performance_power_plan(cx);
            }),
        ));

    div()
        .id("view-games-scroll")
        .size_full()
        .pr(px(4.0))
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(top_panel)
        .child(options_panel)
}
