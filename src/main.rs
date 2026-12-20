#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

use game_optima::assets::{load_embedded_fonts, AppAssets};
use game_optima::platform::power_plan::{
    handoff_power_plan_restore_on_app_exit, run_headless_power_restore_waiter, HEADLESS_WAIT_ARG,
};
use game_optima::ui::app_view::MainWindowView;
use game_optima::ui::theme::{WINDOW_HEIGHT, WINDOW_WIDTH};

fn main() {
    if std::env::args().any(|a| a == HEADLESS_WAIT_ARG) {
        run_headless_power_restore_waiter();
        return;
    }

    gpui_kit::application()
        .with_assets(AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            load_embedded_fonts(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Game Optima".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_min_size: Some(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT))),
                is_resizable: false,
                is_minimizable: true,
                focus: true,
                show: true,
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| MainWindowView::new(window, cx))
            })
            .detach_and_log_err(cx);
        });

    // If Game Optima exited while a game still holds Game Optima Performance Plan,
    // hand off restoration to a 0%-CPU kernel-wait helper (or restore immediately if idle).
    handoff_power_plan_restore_on_app_exit(false);
}
