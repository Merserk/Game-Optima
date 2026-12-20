use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::models::game::{source_filter_i18n_key, SOURCE_FILTER_VALUES};
use crate::ui::app_view::{ActiveView, MainWindowView};
use crate::ui::components::custom_select::{render_custom_select, SelectOption};
use crate::ui::theme;

pub fn render_sidebar(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> impl IntoElement {
    let search_box = div()
        .w_full()
        .bg(theme::surface_input())
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(6.0))
        .py(px(6.0))
        .px(px(10.0))
        .child(
            Input::new(&view.search_input)
                .appearance(false)
                .w_full()
                .text_size(px(15.0)),
        );

    let source_options: Vec<SelectOption> = SOURCE_FILTER_VALUES
        .iter()
        .map(|&code| SelectOption {
            value: code.to_string(),
            label: view.i18n.t(source_filter_i18n_key(code)),
        })
        .collect();

    let entity = cx.entity().clone();
    let entity_sel = entity.clone();

    let source_select = render_custom_select(
        "source-filter-select",
        source_options,
        &view.config.ui.source_filter,
        view.source_dropdown_open,
        move |_, _, cx| {
            entity.update(cx, |this, cx| {
                this.language_dropdown_open = false;
                this.source_dropdown_open = !this.source_dropdown_open;
                cx.notify();
            });
        },
        move |val, _, cx| {
            entity_sel.update(cx, |this, cx| {
                this.source_dropdown_open = false;
                this.set_source_filter(&val, cx);
            });
        },
    );

    let source_filter_row = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(13.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("source_label").to_uppercase()),
        )
        .child(source_select);

    let disable_auto_scan = view.config.ui.disable_scan_on_launch;
    let scan_indicator: AnyElement = if view.scanning {
        div()
            .id("scan-indicator-active")
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(Spinner::new().xsmall().color(theme::accent()))
            .into_any_element()
    } else if disable_auto_scan {
        div()
            .id("scan-indicator-manual")
            .w(px(20.0))
            .h(px(20.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(20.0))
            .font_weight(FontWeight::BOLD)
            .text_color(theme::text_muted())
            .cursor_pointer()
            .hover(|s| s.text_color(theme::accent()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.run_manual_game_scan(cx);
            }))
            .child("↻")
            .into_any_element()
    } else {
        div().w(px(14.0)).h(px(14.0)).into_any_element()
    };

    let installed_header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(17.0))
                .my(px(4.0))
                .text_color(theme::text_main())
                .child(view.i18n.t("installed_games")),
        )
        .child(scan_indicator);

    let visible_games = view.visible_games();
    let mut game_list = div()
        .id("sidebar-game-list")
        .flex_1()
        .min_h_0()
        .w_full()
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .bg(theme::surface_subtle())
        .overflow_y_scrollbar()
        .flex()
        .flex_col();

    if view.scanning && view.games.is_empty() {
        game_list = game_list.child(
            div()
                .w_full()
                .py(px(14.0))
                .px(px(8.0))
                .text_size(px(14.0))
                .text_color(theme::text_muted())
                .text_center()
                .child(view.i18n.t("scanning_games")),
        );
    } else if visible_games.is_empty() {
        let msg = if view.games.is_empty() {
            view.i18n.t("no_games_add_manual_or_scan")
        } else if view.config.ui.source_filter == "all" {
            view.i18n.t("no_matches_search")
        } else {
            let src = view
                .i18n
                .t(source_filter_i18n_key(&view.config.ui.source_filter));
            view.i18n.t_params("no_games_source", &[("source", &src)])
        };
        game_list = game_list.child(
            div()
                .w_full()
                .py(px(14.0))
                .px(px(8.0))
                .text_size(px(14.0))
                .text_color(theme::text_muted())
                .text_center()
                .child(msg),
        );
    } else {
        for (idx, game) in visible_games.into_iter().enumerate() {
            let is_active = view.selected_game_id.as_deref() == Some(&game.app_id);
            let is_running = view.running_games.contains(&game.app_id);
            let is_bad = game.is_manual && game.is_missing_manual_exe;
            let app_id_click = game.app_id.clone();
            let app_id_rclick = game.app_id.clone();
            let icon_img = view.cached_icon(&game.app_id);
            let fallback_char = game
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());

            let icon_wrap = match icon_img {
                Some(img_arc) => div()
                    .w(px(28.0))
                    .h(px(28.0))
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
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if is_running {
                        rgba(0xffffff80).into()
                    } else {
                        theme::border_subtle()
                    })
                    .bg(theme::surface_hover())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .font_family(theme::FONT_BOLD)
                            .text_size(px(14.0))
                            .text_color(theme::text_main())
                            .child(fallback_char),
                    ),
            };

            let item = div()
                .id(("game-item", idx))
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .py(px(12.0))
                .px(px(14.0))
                .border_l(px(3.0))
                .border_color(if is_active {
                    theme::accent()
                } else {
                    rgba(0x00000000).into()
                })
                .when(is_active, |el| el.bg(theme::surface_active_item()))
                .when(is_bad, |el| el.opacity(0.6))
                .cursor_pointer()
                .hover(|s| s.bg(theme::surface_hover()))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_context_menu(app_id_rclick.clone(), ev.position, cx);
                    }),
                )
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    this.hide_context_menu(cx);
                    this.switch_view(ActiveView::Games, cx);
                    this.select_game(Some(app_id_click.clone()), cx);
                    if ev.click_count() == 2 {
                        this.run_optimize_and_launch(window, cx);
                    }
                }))
                .child(icon_wrap)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(15.0))
                        .when(is_running, |el| {
                            el.text_color(rgb(0xffffff)).font_weight(FontWeight::BOLD)
                        })
                        .when(!is_running, |el| el.text_color(theme::text_main()))
                        .truncate()
                        .child(game.name),
                );

            game_list = game_list.child(item);
        }
    }

    let add_manual_btn = div()
        .id("btn-add-manual")
        .w_full()
        .rounded(px(18.0))
        .border_1()
        .border_color(theme::border_color())
        .bg(theme::surface_btn())
        .py(px(9.0))
        .px(px(14.0))
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_main())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(theme::surface_btn_hover()))
        .on_click(cx.listener(|this, _, window, cx| {
            this.on_click_add_manual(window, cx);
        }))
        .child(view.i18n.t("add_game_btn"));

    let nav_items: &[(&str, &str, ActiveView)] = &[
        ("nav-packages", "nav_packages", ActiveView::Packages),
        ("nav-statistics", "nav_statistics", ActiveView::Statistics),
        ("nav-settings", "nav_settings", ActiveView::Settings),
        ("nav-about", "nav_about", ActiveView::About),
    ];

    let mut nav_menu = div().mt(px(4.0)).flex().flex_col().gap(px(8.0));
    for &(id, key, target_view) in nav_items {
        let is_active = view.active_view == target_view;
        nav_menu = nav_menu.child(
            div()
                .id(id)
                .w_full()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(18.0))
                .py(px(10.0))
                .px(px(14.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .when(is_active, |el| {
                    el.bg(theme::surface_active_nav())
                        .text_color(theme::accent())
                })
                .when(!is_active, |el| el.text_color(theme::text_main()))
                .hover(|s| {
                    if is_active {
                        s
                    } else {
                        s.bg(rgba(0xffffff0f))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.on_click_nav(target_view, cx);
                }))
                .child(view.i18n.t(key).to_uppercase()),
        );
    }

    div()
        .w(px(theme::SIDEBAR_WIDTH))
        .h_full()
        .flex_shrink_0()
        .bg(theme::bg_sidebar())
        .border_r_1()
        .border_color(theme::border_color())
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .overflow_hidden()
        .child(search_box)
        .child(source_filter_row)
        .child(installed_header)
        .child(game_list)
        .child(add_manual_btn)
        .child(nav_menu)
}
