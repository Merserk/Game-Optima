use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::models::package::{PACKAGE_SPECS, VENDOR_ORDER};
use crate::ui::app_view::MainWindowView;
use crate::ui::components::toggle::render_toggle_switch;
use crate::ui::theme;

pub fn render_packages_view(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> AnyElement {
    let mut pkg_list = div()
        .id("pkg-game-list")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scrollbar()
        .flex()
        .flex_col();

    if view.games.is_empty() {
        pkg_list = pkg_list.child(
            div()
                .w_full()
                .py(px(16.0))
                .px(px(8.0))
                .text_size(px(14.0))
                .text_color(theme::text_muted())
                .text_center()
                .child(view.i18n.t("no_games_found")),
        );
    } else {
        for (idx, game) in view.games.iter().enumerate() {
            let is_selected = view.selected_pkg_app_id.as_deref() == Some(&game.app_id);
            let is_running = view.running_games.contains(&game.app_id);
            let app_id = game.app_id.clone();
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

            pkg_list = pkg_list.child(
                div()
                    .id(("pkg-game-item", idx))
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .py(px(12.0))
                    .px(px(14.0))
                    .border_l(px(3.0))
                    .border_color(if is_selected {
                        theme::accent()
                    } else {
                        rgba(0x00000000).into()
                    })
                    .when(is_selected, |el| el.bg(theme::surface_active_item()))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::surface_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_pkg_game(app_id.clone(), cx);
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
                            .child(game.name.clone()),
                    ),
            );
        }
    }

    let pkg_list_frame = div()
        .id("pkg-game-list-frame")
        .debug_selector(|| "pkg-game-list-frame".to_string())
        .w_full()
        .h(px(560.0))
        .flex_shrink_0()
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .bg(theme::surface_dark_20())
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(pkg_list);

    let path_text = view
        .current_pkg_dir
        .clone()
        .unwrap_or_else(|| view.i18n.t("no_folder"));
    let has_dir = view.current_pkg_dir.is_some();

    let target_dir_row = div()
        .mt(px(16.0))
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
                .child(view.i18n.t("target_dir")),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(38.0))
                        .px(px(12.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme::border_color())
                        .bg(theme::surface_input())
                        .flex()
                        .items_center()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(14.0))
                        .text_color(if has_dir {
                            rgb(0xffffff).into()
                        } else {
                            theme::text_muted()
                        })
                        .truncate()
                        .child(path_text),
                )
                .child(
                    div()
                        .id("btn-browse-pkg")
                        .flex_shrink_0()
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
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.browse_package_dir(window, cx);
                        }))
                        .child(view.i18n.t("btn_browse")),
                ),
        );

    let scan_disabled = view.selected_pkg_app_id.is_none() || view.pkg_scanning;
    let scan_label = if view.pkg_scanning {
        let dots = ".".repeat((view.pkg_scan_dots % 3) + 1);
        format!("SCANNING{dots}")
    } else {
        view.i18n.t("btn_scan").to_uppercase()
    };

    let scan_btn = div()
        .id("btn-scan-pkg-game")
        .mt(px(20.0))
        .w_full()
        .rounded(px(18.0))
        .py(px(13.0))
        .px(px(18.0))
        .bg(theme::accent_gradient())
        .text_color(theme::text_dark())
        .font_family(theme::FONT_BOLD)
        .font_weight(FontWeight::BOLD)
        .text_size(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .when(scan_disabled, |el| el.opacity(0.5).cursor_not_allowed())
        .when(!scan_disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme::accent_gradient_hover()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.scan_selected_pkg_game(cx);
                }))
        })
        .child(scan_label);

    let mut panel = div()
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
                .child(view.i18n.t("update_pkg_title")),
        )
        .child(
            div()
                .text_size(px(16.0))
                .line_height(px(24.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("update_pkg_desc")),
        )
        .child(
            div()
                .mt(px(20.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .text_color(theme::text_muted())
                        .child(view.i18n.t("quick_select")),
                )
                .child(pkg_list_frame),
        )
        .child(target_dir_row)
        .child(scan_btn);

    if view.pkg_results_visible {
        let mut results_box = div().mt(px(24.0)).flex().flex_col().child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(20.0))
                .mb(px(16.0))
                .text_color(theme::text_main())
                .child(view.i18n.t("discovered_files")),
        );

        for vendor in VENDOR_ORDER {
            results_box = results_box.child(
                div()
                    .mt(px(8.0))
                    .mb(px(8.0))
                    .font_family(theme::FONT_BOLD)
                    .text_size(px(15.0))
                    .text_color(theme::text_muted())
                    .child(vendor.title()),
            );

            for spec in PACKAGE_SPECS.iter().filter(|s| s.vendor == *vendor) {
                let key = spec.key.to_string();
                let found = view
                    .pkg_results
                    .as_ref()
                    .and_then(|map| map.get(spec.key))
                    .and_then(|v| v.as_ref());

                let (status_text, status_color, local_ver, latest_ver, row_disabled) =
                    if view.pkg_scanning || view.pkg_results.is_none() {
                        (
                            view.i18n.t("status_searching"),
                            theme::text_muted(),
                            "--".to_string(),
                            "--".to_string(),
                            true,
                        )
                    } else if let Some(data) = found {
                        if data.is_up_to_date() {
                            (
                                format!(
                                    "{} ({})",
                                    view.i18n.t_params("status_found", &[("path", &data.path)]),
                                    view.i18n.t("status_up_to_date")
                                ),
                                theme::text_muted(),
                                data.local_version.clone(),
                                data.latest_version.clone(),
                                true,
                            )
                        } else if data.has_known_update() {
                            (
                                format!(
                                    "{} ({})",
                                    view.i18n.t_params("status_found", &[("path", &data.path)]),
                                    view.i18n.t("status_update_available")
                                ),
                                theme::accent(),
                                data.local_version.clone(),
                                data.latest_version.clone(),
                                false,
                            )
                        } else {
                            (
                                view.i18n.t_params("status_found", &[("path", &data.path)]),
                                theme::accent(),
                                data.local_version.clone(),
                                data.latest_version.clone(),
                                false,
                            )
                        }
                    } else {
                        (
                            view.i18n.t("status_not_found"),
                            theme::text_muted(),
                            "--".to_string(),
                            "--".to_string(),
                            true,
                        )
                    };

                let checked = !row_disabled
                    && view.pkg_selections.get(spec.key).copied().unwrap_or(false);

                let local_str = view
                    .i18n
                    .t_params("status_current", &[("version", &local_ver)]);
                let latest_str = view
                    .i18n
                    .t_params("status_latest", &[("version", &latest_ver)]);

                let row = div()
                    .id(SharedString::from(format!("pkg-row-{}", spec.key)))
                    .mb(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(13.0))
                    .when(!row_disabled, |el| {
                        let k = key.clone();
                        el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_package_selection(&k, cx);
                        }))
                    })
                    .child(render_toggle_switch(checked, row_disabled))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_between()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text_main())
                                            .child(spec.display_name),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(12.0))
                                            .text_size(px(12.0))
                                            .text_color(theme::text_muted())
                                            .child(local_str)
                                            .child(latest_str),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(2.0))
                                    .text_size(px(12.0))
                                    .text_color(status_color)
                                    .truncate()
                                    .child(status_text),
                            ),
                    );

                results_box = results_box.child(row);
            }
        }

        let any_checked = view.any_package_selected();
        let any_bak = view.any_package_has_backup();

        let update_btn = div()
            .id("btn-update-pkgs")
            .flex_1()
            .rounded(px(18.0))
            .py(px(13.0))
            .px(px(18.0))
            .bg(theme::accent_gradient())
            .text_color(theme::text_dark())
            .font_family(theme::FONT_BOLD)
            .font_weight(FontWeight::BOLD)
            .text_size(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .when(!any_checked || view.pkg_updating, |el| {
                el.opacity(0.5).cursor_not_allowed()
            })
            .when(any_checked && !view.pkg_updating, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme::accent_gradient_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.on_click_update_packages(cx);
                    }))
            })
            .child(view.i18n.t("btn_update_selected").to_uppercase());

        let mut actions = div()
            .mt(px(24.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(update_btn);

        if any_bak {
            actions = actions.child(
                div()
                    .id("btn-rollback-pkgs")
                    .rounded(px(18.0))
                    .border_1()
                    .border_color(theme::border_color())
                    .bg(theme::surface_btn())
                    .py(px(12.0))
                    .px(px(16.0))
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_main())
                    .when(view.pkg_updating, |el| el.opacity(0.5).cursor_not_allowed())
                    .when(!view.pkg_updating, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme::surface_btn_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_rollback_packages(cx);
                            }))
                    })
                    .child(view.i18n.t("btn_rollback")),
            );
        }

        results_box = results_box.child(actions);
        panel = panel.child(results_box);
    }

    div()
        .id("view-packages-scroll")
        .size_full()
        .pr(px(4.0))
        .overflow_y_scrollbar()
        .child(panel)
        .into_any_element()
}
