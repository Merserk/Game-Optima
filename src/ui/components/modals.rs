use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::assets::THIRD_PARTY_LICENSES_TEXT;
use crate::ui::app_view::{MainWindowView, StatusTone};
use crate::ui::theme;

/// Renders active modals, overlays, and context menu on top of the main layout.
pub fn render_overlays(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> Vec<AnyElement> {
    let mut overlays = Vec::new();

    if let Some(ref overlay) = view.progress_overlay {
        overlays.push(render_progress_overlay(overlay).into_any_element());
    }

    if view.manual_modal_open {
        overlays.push(render_manual_modal(view, cx).into_any_element());
    }

    if let Some(ref warning) = view.warning_modal {
        overlays.push(render_warning_modal(view, warning, cx).into_any_element());
    }

    if view.license_modal_open {
        overlays.push(render_license_modal(view, cx).into_any_element());
    }

    if let Some(ref confirm) = view.confirm_modal {
        overlays.push(render_confirm_modal(view, &confirm.message, cx).into_any_element());
    }

    if let Some(ref cm) = view.context_menu {
        overlays.push(render_context_menu(view, cm, cx).into_any_element());
    }

    overlays
}

fn render_progress_overlay(overlay: &crate::ui::app_view::ProgressOverlayState) -> Div {
    let status_color = match overlay.status_tone {
        StatusTone::Normal => theme::text_main(),
        StatusTone::Accent => theme::accent(),
        StatusTone::Warning => theme::warning(),
        StatusTone::Danger => theme::danger(),
    };
    let pct = overlay.progress.clamp(0.0, 100.0) / 100.0;

    let mut content = div()
        .w(px(520.0))
        .max_w(px(1200.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(10.0))
        .bg(theme::bg_panel())
        .p(px(20.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(20.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(24.0))
                .text_color(theme::text_main())
                .child(overlay.title.clone()),
        )
        .child(
            div()
                .w_full()
                .h(px(7.0))
                .bg(rgb(0x0b0f18))
                .rounded(px(4.0))
                .overflow_hidden()
                .my(px(12.0))
                .child(
                    div()
                        .h_full()
                        .w(relative(pct))
                        .bg(theme::accent()),
                ),
        )
        .child(
            div()
                .text_size(px(14.0))
                .text_color(status_color)
                .child(overlay.status.clone()),
        );

    if let Some(freed) = overlay.ram_freed_mb {
        content = content.child(
            div()
                .mt(px(10.0))
                .font_family(theme::FONT_BOLD)
                .text_size(px(20.0))
                .text_color(theme::accent())
                .child(format!("+{freed} MB Freed")),
        );
    }

    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::overlay_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .child(content)
}

fn render_manual_modal(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> Stateful<Div> {
    let modal_box = div()
        .id("manual-modal-box")
        .w(px(500.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(10.0))
        .bg(theme::bg_panel())
        .p(px(20.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(20.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(26.0))
                .mb(px(6.0))
                .text_color(theme::text_main())
                .child(view.i18n.t("add_manual_title")),
        )
        .child(
            div()
                .mt(px(12.0))
                .mb(px(6.0))
                .text_size(px(12.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("manual_game_name").to_uppercase()),
        )
        .child(
            div()
                .w_full()
                .bg(theme::surface_dark_35())
                .border_1()
                .border_color(theme::border_color())
                .rounded(px(6.0))
                .py(px(6.0))
                .px(px(10.0))
                .child(
                    Input::new(&view.manual_name_input)
                        .appearance(false)
                        .w_full()
                        .text_size(px(14.0)),
                ),
        )
        .child(
            div()
                .mt(px(12.0))
                .mb(px(6.0))
                .text_size(px(12.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("manual_exe_path").to_uppercase()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(36.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme::border_color())
                        .bg(theme::surface_dark_35())
                        .flex()
                        .items_center()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(13.0))
                        .text_color(theme::text_main())
                        .truncate()
                        .child(view.manual_exe_path.clone()),
                )
                .child(
                    div()
                        .id("btn-browse-manual")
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
                            this.browse_manual_exe(window, cx);
                        }))
                        .child(view.i18n.t("btn_browse")),
                ),
        )
        .child(
            div()
                .mt(px(16.0))
                .flex()
                .flex_row()
                .justify_end()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("btn-cancel-manual")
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
                            this.close_manual_modal(cx);
                        }))
                        .child(view.i18n.t("btn_cancel")),
                )
                .child(
                    div()
                        .id("btn-confirm-manual")
                        .rounded(px(18.0))
                        .bg(theme::accent_gradient())
                        .py(px(10.0))
                        .px(px(20.0))
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(18.0))
                        .text_color(theme::text_dark())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::accent_gradient_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_add_manual_game(cx);
                        }))
                        .child(view.i18n.t("btn_add_game").to_uppercase()),
                ),
        );

    div()
        .id("manual-modal-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::overlay_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            this.close_manual_modal(cx);
        }))
        .child(modal_box)
}

fn render_warning_modal(
    view: &MainWindowView,
    warning: &crate::ui::app_view::WarningModalState,
    cx: &mut Context<MainWindowView>,
) -> Div {
    let countdown_done = warning.countdown_remaining == 0;
    let can_confirm = countdown_done && warning.acknowledged;
    let confirm_text = if countdown_done {
        view.i18n.t("btn_yes").to_uppercase()
    } else {
        let secs = warning.countdown_remaining.to_string();
        view.i18n
            .t_params("warning_wait", &[("seconds", &secs)])
            .to_uppercase()
    };

    let checkbox = div()
        .w(px(16.0))
        .h(px(16.0))
        .flex_shrink_0()
        .rounded(px(3.0))
        .border_1()
        .border_color(if warning.acknowledged {
            theme::warning()
        } else {
            theme::text_muted()
        })
        .bg(if warning.acknowledged {
            theme::warning()
        } else {
            rgba(0x00000040).into()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::BOLD)
        .text_color(theme::text_dark())
        .child(if warning.acknowledged { "✓" } else { "" });

    let modal_box = div()
        .w(px(500.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(10.0))
        .bg(theme::bg_panel())
        .p(px(20.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(20.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .child(
            div()
                .font_family(theme::FONT_BOLD)
                .font_weight(FontWeight::BOLD)
                .text_size(px(26.0))
                .mb(px(12.0))
                .text_color(theme::warning())
                .child(view.i18n.t("warning_title")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .text_size(px(16.0))
                .line_height(px(24.0))
                .text_color(theme::text_muted())
                .child(view.i18n.t("warning_p1"))
                .child(view.i18n.t("warning_p2"))
                .child(
                    div()
                        .mt(px(4.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::text_main())
                        .child(view.i18n.t("warning_p3")),
                ),
        )
        .child(
            div()
                .id("warning-ack-row")
                .mt(px(16.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_warning_ack(cx);
                }))
                .child(checkbox)
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .text_color(theme::text_main())
                        .child(view.i18n.t("warning_ack_text")),
                ),
        )
        .child(
            div()
                .mt(px(24.0))
                .flex()
                .flex_row()
                .justify_end()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("btn-cancel-warning")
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
                            this.cancel_warning_modal(cx);
                        }))
                        .child(view.i18n.t("btn_exit")),
                )
                .child(
                    div()
                        .id("btn-confirm-warning")
                        .rounded(px(18.0))
                        .bg(theme::warning())
                        .py(px(10.0))
                        .px(px(20.0))
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(18.0))
                        .text_color(theme::text_dark())
                        .when(!can_confirm, |el| el.opacity(0.5).cursor_not_allowed())
                        .when(can_confirm, |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_warning_modal(cx);
                                }))
                        })
                        .child(confirm_text),
                ),
        );

    div()
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::overlay_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .child(modal_box)
}

fn render_license_modal(view: &MainWindowView, cx: &mut Context<MainWindowView>) -> Stateful<Div> {
    let text = THIRD_PARTY_LICENSES_TEXT.trim();
    let display_text = if text.is_empty() {
        view.i18n.t("third_party_license_empty")
    } else {
        text.to_string()
    };

    let modal_box = div()
        .id("license-modal-box")
        .debug_selector(|| "license-modal-box".to_string())
        .w(px(760.0))
        .max_w(px(1220.0))
        .h(px(780.0))
        .max_h(px(880.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(10.0))
        .bg(theme::bg_panel())
        .p(px(20.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(20.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(26.0))
                        .text_color(theme::text_main())
                        .child(view.i18n.t("third_party_license_title")),
                )
                .child(
                    div()
                        .id("btn-close-license")
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(16.0))
                        .text_color(theme::text_muted())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::surface_btn()).text_color(theme::text_main()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_license_modal(cx);
                        }))
                        .child("x"),
                ),
        )
        .child(
            div()
                .id("license-text-frame")
                .debug_selector(|| "license-text-frame".to_string())
                .mt(px(14.0))
                .flex_1()
                .min_h_0()
                .w_full()
                .border_1()
                .border_color(theme::border_color())
                .rounded(px(8.0))
                .bg(rgba(0x00000047))
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("license-text-scroll")
                        .debug_selector(|| "license-text-content".to_string())
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .p(px(14.0))
                        .pr(px(18.0))
                        .overflow_y_scrollbar()
                        .font_family(theme::FONT_MONO)
                        .text_size(px(13.0))
                        .line_height(px(19.0))
                        .text_color(theme::text_main())
                        .child(display_text),
                ),
        );

    div()
        .id("license-modal-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::overlay_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            this.close_license_modal(cx);
        }))
        .child(modal_box)
}

fn render_confirm_modal(
    view: &MainWindowView,
    message: &str,
    cx: &mut Context<MainWindowView>,
) -> Stateful<Div> {
    let modal_box = div()
        .id("confirm-modal-box")
        .w(px(440.0))
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(10.0))
        .bg(theme::bg_panel())
        .p(px(20.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x00000073).into(),
            offset: point(px(0.0), px(20.0)),
            blur_radius: px(40.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .text_size(px(16.0))
                .line_height(px(24.0))
                .text_color(theme::text_main())
                .child(message.to_string()),
        )
        .child(
            div()
                .mt(px(20.0))
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    div()
                        .id("btn-confirm-cancel")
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
                            this.cancel_confirm_modal(cx);
                        }))
                        .child(view.i18n.t("btn_cancel")),
                )
                .child(
                    div()
                        .id("btn-confirm-ok")
                        .rounded(px(18.0))
                        .bg(theme::accent_gradient())
                        .py(px(9.0))
                        .px(px(20.0))
                        .font_family(theme::FONT_BOLD)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(17.0))
                        .text_color(theme::text_dark())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::accent_gradient_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.accept_confirm_modal(cx);
                        }))
                        .child(view.i18n.t("btn_yes").to_uppercase()),
                ),
        );

    div()
        .id("confirm-modal-backdrop")
        .absolute()
        .inset_0()
        .occlude()
        .bg(theme::overlay_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(|this, _, _, cx| {
            this.cancel_confirm_modal(cx);
        }))
        .child(modal_box)
}

fn render_context_menu(
    view: &MainWindowView,
    cm: &crate::ui::app_view::ContextMenuState,
    cx: &mut Context<MainWindowView>,
) -> Div {
    let Some(game) = view.games.iter().find(|g| g.app_id == cm.game_id) else {
        return div();
    };

    let is_running = view.running_games.contains(&game.app_id);
    let is_hidden = view.config.is_hidden(&game.app_id);
    let is_manual = game.is_manual;

    let launch_text = if is_running {
        view.i18n.t("exit_game")
    } else {
        view.i18n.t("cm_launch")
    };
    let hide_text = if is_hidden {
        view.i18n.t("unhide_game")
    } else {
        view.i18n.t("btn_hide_game")
    };

    let menu_w = 220.0_f32;
    let menu_h = if is_manual { 132.0_f32 } else { 90.0_f32 };
    let x = f32::from(cm.position.x).min(theme::WINDOW_WIDTH - menu_w - 6.0).max(4.0);
    let y = f32::from(cm.position.y).min(theme::WINDOW_HEIGHT - menu_h - 6.0).max(4.0);

    let mut menu = div()
        .id("context-menu")
        .absolute()
        .left(px(x))
        .top(px(y))
        .min_w(px(menu_w))
        .bg(theme::context_menu_bg())
        .border_1()
        .border_color(theme::border_color())
        .rounded(px(8.0))
        .py(px(6.0))
        .shadow(vec![BoxShadow {
            color: rgba(0x000000a6).into(),
            offset: point(px(0.0), px(12.0)),
            blur_radius: px(35.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .id("cm-launch")
                .py(px(10.0))
                .px(px(16.0))
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_main())
                .cursor_pointer()
                .hover(|s| {
                    s.bg(theme::surface_active_item())
                        .text_color(theme::accent())
                        .pl(px(20.0))
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.hide_context_menu(cx);
                    this.run_optimize_and_launch(window, cx);
                }))
                .child(launch_text),
        )
        .child(
            div()
                .id("cm-hide")
                .py(px(10.0))
                .px(px(16.0))
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_main())
                .cursor_pointer()
                .hover(|s| {
                    s.bg(theme::surface_active_item())
                        .text_color(theme::accent())
                        .pl(px(20.0))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hide_context_menu(cx);
                    this.toggle_selected_game_hidden(cx);
                }))
                .child(hide_text),
        );

    if is_manual {
        menu = menu.child(
            div()
                .id("cm-remove")
                .py(px(10.0))
                .px(px(16.0))
                .border_t_1()
                .border_color(theme::border_color())
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::danger())
                .cursor_pointer()
                .hover(|s| s.bg(theme::surface_active_item()).pl(px(20.0)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hide_context_menu(cx);
                    this.request_remove_selected_manual_game(cx);
                }))
                .child(view.i18n.t("cm_remove")),
        );
    }

    div().absolute().inset_0().child(menu)
}
