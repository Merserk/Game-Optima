use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use gpui_kit::{
    point, px, size, Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext,
    VisualTestContext,
};

use game_optima::assets::load_embedded_fonts;
use game_optima::i18n::{I18n, SUPPORTED_LANGUAGES};
use game_optima::models::config::AppConfig;
use game_optima::models::game::{
    create_manual_game, GameEntry, GameSettings, GameSource, LaunchModel,
};
use game_optima::models::package::DiscoveredPackageFile;
use game_optima::platform::game_registry::UninstallEntry;
use game_optima::providers::manual::scan_manual_games;
use game_optima::providers::others::{include_registry_fallback, score_registry_entry};
use game_optima::providers::riot::parse_product_settings_yaml;
use game_optima::providers::xbox::derive_package_family_name;
use game_optima::services::discovery::{dedupe_games, game_fingerprint};
use game_optima::services::lifecycle::get_game_exe_set;
use game_optima::services::package_updater::{find_package_files, rollback_packages};
use game_optima::storage::config_store::{load_config_from_dir, save_config_to_dir};
use game_optima::storage::scan_cache::{load_cache_from_dir, save_cache_to_dir};
use game_optima::ui::app_view::{
    format_ram_value, ActiveView, MainWindowView, WarningContext,
};

#[test]
fn test_riot_yaml_parser_and_xbox_pfn_derivation() {
    let yaml = r#"
product_name: "VALORANT"
product_id: "valorant"
product_install_full_path: "C:/Riot Games/VALORANT/live"
patchline: "live"
"#;
    let parsed = parse_product_settings_yaml(yaml);
    assert_eq!(parsed.product_name.as_deref(), Some("VALORANT"));
    assert_eq!(parsed.product_id.as_deref(), Some("valorant"));
    assert_eq!(parsed.patchline.as_deref(), Some("live"));

    // Verify deterministic Crockford Base32 PFN suffix length (13 chars)
    let pfn = derive_package_family_name("Microsoft.HaloInfinite", Some("CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US"));
    assert!(pfn.starts_with("Microsoft.HaloInfinite_"));
    let suffix = pfn.strip_prefix("Microsoft.HaloInfinite_").unwrap();
    assert_eq!(suffix.len(), 13);
    assert!(suffix.chars().all(|c| "0123456789abcdefghjkmnpqrstvwxyz".contains(c)));
}

#[test]
fn test_others_registry_heuristics() {
    let valid_game = UninstallEntry {
        key_path: "HKLM\\Uninstall\\Witcher3".into(),
        display_name: "The Witcher 3: Wild Hunt - Definitive Edition".into(),
        publisher: Some("CD Projekt Red".into()),
        install_location: Some("d:\\games\\witcher3".into()),
        raw_install_location: Some("D:\\Games\\Witcher3".into()),
        display_icon: None,
        uninstall_string: None,
        version: Some("4.04".into()),
        executable_path: Some("D:\\Games\\Witcher3\\witcher3.exe".into()),
    };
    assert!(score_registry_entry(&valid_game) >= 10);
    assert!(include_registry_fallback(&valid_game));

    let excluded_redist = UninstallEntry {
        key_path: "HKLM\\Uninstall\\VCRedist".into(),
        display_name: "Microsoft Visual C++ 2022 Redistributable".into(),
        publisher: Some("Microsoft".into()),
        install_location: Some("c:\\program files\\vc".into()),
        raw_install_location: Some("C:\\Program Files\\VC".into()),
        display_icon: None,
        uninstall_string: None,
        version: None,
        executable_path: Some("C:\\Program Files\\VC\\vc.exe".into()),
    };
    assert!(!include_registry_fallback(&excluded_redist));
}

#[test]
fn test_dedupe_and_merge_across_three_passes() {
    let mut g_reg = GameEntry::with_defaults(
        "registry:111".into(),
        "Cyberpunk 2077".into(),
        GameSource::Registry,
    );
    g_reg.install_dir = Some("D:\\Games\\Cyberpunk 2077".into());
    g_reg.executable_path = Some("D:\\Games\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe".into());

    let mut g_gog = GameEntry::with_defaults(
        "gog:222".into(),
        "Cyberpunk 2077".into(),
        GameSource::Gog,
    );
    g_gog.install_dir = Some("D:\\Games\\Cyberpunk 2077".into());

    let mut g_steam = GameEntry::with_defaults(
        "1091500".into(),
        "Cyberpunk 2077".into(),
        GameSource::Steam,
    );
    g_steam.install_dir = Some("D:\\Games\\Cyberpunk 2077\\".into());
    g_steam.launch = LaunchModel {
        strategy: "uri".into(),
        uri: Some("steam://rungameid/1091500".into()),
        command_path: None,
        args: vec![],
    };

    let result = dedupe_games(vec![g_reg, g_gog, g_steam]);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].source, GameSource::Steam);
    assert_eq!(
        result[0].executable_path.as_deref(),
        Some("D:\\Games\\Cyberpunk 2077\\bin\\x64\\Cyberpunk2077.exe")
    );
    assert!(!game_fingerprint(&result[0]).is_empty());
}

#[test]
fn test_manual_games_config_cache_and_exe_discovery() {
    let tmp = tempfile::tempdir().unwrap();
    let game_dir = tmp.path().join("MyGame");
    fs::create_dir_all(&game_dir).unwrap();
    let exe = game_dir.join("MyGame.exe");
    fs::write(&exe, b"MZ").unwrap();
    fs::write(game_dir.join("CrashHandler.exe"), b"MZ").unwrap();
    fs::write(game_dir.join("MyGameLauncher.exe"), b"MZ").unwrap();

    let mut cfg = AppConfig::default();
    let manual = create_manual_game("My Cool Game", &exe.to_string_lossy(), &cfg.manual_games);
    let manual_id = manual.app_id.clone();
    cfg.add_manual_game(manual);
    assert!(save_config_to_dir(tmp.path(), &cfg));

    let reloaded = load_config_from_dir(tmp.path());
    let scanned_manual = scan_manual_games(&reloaded);
    assert_eq!(scanned_manual.len(), 1);
    assert!(!scanned_manual[0].is_missing_manual_exe);

    let exes = get_game_exe_set(&scanned_manual[0]);
    assert!(exes.contains("mygame.exe"));
    assert!(!exes.contains("crashhandler.exe"));
    assert!(!exes.contains("mygamelauncher.exe"));

    assert!(save_cache_to_dir(tmp.path(), &scanned_manual));
    let cached = load_cache_from_dir(tmp.path()).unwrap();
    assert_eq!(cached.games.len(), 1);
    assert_eq!(cached.games[0].app_id, manual_id);
}

#[test]
fn test_package_scanner_and_rollback_local_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let sub = tmp.path().join("Engine").join("Binaries");
    let x86_sub = tmp.path().join("Bin32");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir_all(&x86_sub).unwrap();

    let dlss = sub.join("nvngx_dlss.dll");
    let bak = sub.join("nvngx_dlss.dll.bak");
    fs::write(&dlss, b"updated-dll-data").unwrap();
    fs::write(&bak, b"original-dll-data").unwrap();

    // Place a 32-bit PE dxcompiler.dll in a shallower folder and a 64-bit PE dxcompiler.dll in Engine/Binaries;
    // the scanner MUST skip the x86 PE and pick the x64 PE.
    let make_pe = |machine: u16| {
        let mut bytes = vec![0u8; 256];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&128u32.to_le_bytes());
        bytes[128..132].copy_from_slice(b"PE\0\0");
        bytes[132..134].copy_from_slice(&machine.to_le_bytes());
        bytes
    };
    let dxc_x86 = x86_sub.join("dxcompiler.dll");
    let dxc_x64 = sub.join("dxcompiler.dll");
    let dxil_x64 = sub.join("dxil.dll");
    let amd_legacy = sub.join("amd_fidelityfx_dx12.dll");
    let amd_vk_loader = sub.join("amd_fidelityfx_loader_vk.dll");
    fs::write(&dxc_x86, make_pe(0x014C)).unwrap();
    fs::write(&dxc_x64, make_pe(0x8664)).unwrap();
    fs::write(&dxil_x64, make_pe(0x8664)).unwrap();
    fs::write(&amd_legacy, make_pe(0x8664)).unwrap();
    fs::write(&amd_vk_loader, make_pe(0x8664)).unwrap();

    let found = find_package_files(&tmp.path().to_string_lossy(), 10);
    let dlss_info = found.get("nvngx_dlss.dll").unwrap().as_ref().unwrap();
    assert!(dlss_info.has_bak);
    assert!(Path::new(&dlss_info.path).exists());

    let dxc_info = found.get("dxcompiler.dll").unwrap().as_ref().unwrap();
    assert_eq!(Path::new(&dxc_info.path), dxc_x64.as_path());
    assert!(found.get("dxil.dll").unwrap().is_some());
    assert!(found.get("amd_fidelityfx_dx12.dll").unwrap().is_some());
    assert!(found.get("amd_fidelityfx_loader_vk.dll").unwrap().is_some());

    let mut selections = BTreeMap::new();
    selections.insert("nvngx_dlss.dll".to_string(), true);
    let mut paths = BTreeMap::new();
    paths.insert("nvngx_dlss.dll".to_string(), dlss_info.path.clone());

    let res = rollback_packages(&selections, &paths, |_| {});
    assert!(res.get("nvngx_dlss.dll").unwrap().success);
    assert_eq!(fs::read(&dlss).unwrap(), b"original-dll-data");
    assert!(!bak.exists());
}

#[test]
fn test_all_12_locales_and_ram_formatting() {
    assert_eq!(format_ram_value(0.0), "0 MB");
    assert_eq!(format_ram_value(512.4), "512 MB");
    assert_eq!(format_ram_value(1024.0), "1.0 GB");
    assert_eq!(format_ram_value(2560.0), "2.5 GB");

    assert_eq!(SUPPORTED_LANGUAGES.len(), 12);
    for (code, label_key) in SUPPORTED_LANGUAGES {
        let loc = I18n::new(code);
        assert_ne!(loc.t(label_key), *label_key);
        assert_ne!(loc.t("btn_optimize_launch"), "btn_optimize_launch");
        assert_ne!(loc.t("warning_title"), "warning_title");
        assert_ne!(loc.t("about_title"), "about_title");
        assert_ne!(loc.t("ram_optimize"), "ram_optimize");
        assert_ne!(loc.t("doc_ram_desc"), "doc_ram_desc");
        assert_ne!(loc.t("mem_flushing_file_cache"), "mem_flushing_file_cache");
        assert_ne!(loc.t("mem_high_priority"), "mem_high_priority");
        assert_ne!(loc.t("mem_gpu_priority"), "mem_gpu_priority");
        assert_ne!(loc.t("io_priority"), "io_priority");
        assert_ne!(loc.t("doc_io_priority_title"), "doc_io_priority_title");
        assert_ne!(loc.t("doc_io_priority_desc"), "doc_io_priority_desc");
        assert_ne!(loc.t("mem_io_priority"), "mem_io_priority");
        assert_ne!(loc.t("performance_power_plan"), "performance_power_plan");
        assert_ne!(
            loc.t("doc_performance_power_plan_title"),
            "doc_performance_power_plan_title"
        );
        assert_ne!(
            loc.t("doc_performance_power_plan_desc"),
            "doc_performance_power_plan_desc"
        );
        assert_ne!(
            loc.t("mem_performance_power_plan"),
            "mem_performance_power_plan"
        );
    }
}

#[gpui_kit::test]
fn test_gpui_ui_full_navigation_toggles_filters_and_modals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_embedded_fonts(cx);
    });

    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        let mut view = MainWindowView::new_with_options(window, cx, false);

        let mut steam_game =
            GameEntry::with_defaults("730".into(), "Counter-Strike 2".into(), GameSource::Steam);
        steam_game.source_id = Some("730".into());
        steam_game.install_dir = Some("C:\\Games\\CS2".into());

        let mut epic_game = GameEntry::with_defaults(
            "epic:fortnite".into(),
            "Fortnite".into(),
            GameSource::Epic,
        );
        epic_game.source_id = Some("fortnite".into());
        epic_game.install_dir = Some("C:\\Games\\Fortnite".into());

        view.games = vec![steam_game, epic_game];
        view.selected_game_id = Some("730".into());
        view.config.record_launch("730", 1536.0);
        view
    });

    // Render initial Games view
    visual_cx.refresh().unwrap();

    // Test unified launch option toggles (RAM, CPU Core, High CPU Priority, High GPU Priority)
    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.config.get_game_settings("730").ram_optimize);
            view.toggle_game_ram_optimize(cx); // default true -> false
            assert!(!view.config.get_game_settings("730").ram_optimize);

            view.toggle_game_ram_optimize(cx); // false -> true
            assert!(view.config.get_game_settings("730").ram_optimize);

            view.toggle_game_ram_optimize(cx); // true -> false
            assert!(!view.config.get_game_settings("730").ram_optimize);

            view.toggle_game_cpu_core_opt(cx);
            view.toggle_game_high_priority(cx);
            view.toggle_game_gpu_priority(cx);
            view.toggle_game_io_priority(cx);
            view.toggle_game_performance_power_plan(cx);
            let s3 = view.config.get_game_settings("730");
            assert_eq!(
                s3,
                GameSettings {
                    ram_optimize: false,
                    cpu_core_optimization: true,
                    high_priority: true,
                    gpu_priority: true,
                    io_priority: true,
                    performance_power_plan: true,
                }
            );
        });
    });
    visual_cx.refresh().unwrap();

    // Test source filter & search query & hide/unhide
    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.visible_games().len(), 2);
            view.set_source_filter("epic", cx);
            assert_eq!(view.visible_games().len(), 1);
            assert_eq!(view.visible_games()[0].name, "Fortnite");

            view.set_source_filter("all", cx);
            view.search_query = "counter".to_string();
            assert_eq!(view.visible_games().len(), 1);
            assert_eq!(view.visible_games()[0].app_id, "730");

            view.search_query.clear();
            view.select_game(Some("730".into()), cx);
            view.toggle_selected_game_hidden(cx);
            assert_eq!(view.visible_games().len(), 1); // 730 hidden
            view.toggle_show_hidden_games(cx);
            assert_eq!(view.visible_games().len(), 2); // now visible again
        });
    });
    visual_cx.refresh().unwrap();

    // Test navigating to Advanced (Packages) -> triggers safety warning modal
    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.on_click_nav(ActiveView::Packages, cx);
            assert_eq!(view.active_view, ActiveView::Packages);
            let warn = view.warning_modal.as_ref().unwrap();
            assert_eq!(warn.context, WarningContext::AdvancedEnter);
            assert_eq!(warn.countdown_remaining, 13);
            assert!(!warn.acknowledged);

            view.toggle_warning_ack(cx);
            assert!(view.warning_modal.as_ref().unwrap().acknowledged);
            view.confirm_warning_modal(cx);
            assert!(view.warning_modal.is_none());
            assert!(view.config.ui.advanced_warning_seen);
        });
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let pkg_list_height_before = visual_cx
        .debug_bounds("pkg-game-list-frame")
        .expect("Packages list frame bounds before scan should be recorded")
        .size
        .height;

    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            // Simulate discovered packages & toggle selection
            let mut results = BTreeMap::new();
            results.insert(
                "nvngx_dlss.dll".to_string(),
                Some(DiscoveredPackageFile {
                    path: "C:\\Games\\CS2\\nvngx_dlss.dll".to_string(),
                    local_version: "3.5.0".to_string(),
                    latest_version: "Update Available".to_string(),
                    has_bak: true,
                }),
            );
            view.pkg_results = Some(results);
            view.pkg_results_visible = true;
            view.pkg_selections.insert("nvngx_dlss.dll".to_string(), true);
            assert!(view.any_package_selected());
            assert!(view.any_package_has_backup());
            cx.notify();
        });
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let pkg_list_height_after = visual_cx
        .debug_bounds("pkg-game-list-frame")
        .expect("Packages list frame bounds after scan should be recorded")
        .size
        .height;
    assert_eq!(
        pkg_list_height_before,
        px(560.0),
        "Packages game list should start at 560px height"
    );
    assert_eq!(
        pkg_list_height_after, pkg_list_height_before,
        "Packages game list height must not shrink after scan results appear"
    );

    // Test Statistics layout spacing (Top Games list box separated from Reset All Statistics button)
    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.switch_view(ActiveView::Statistics, cx);
            assert_eq!(view.config.statistics.total_launches, 1);
        });
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let frame_bounds = visual_cx
        .debug_bounds("stat-top-games-frame")
        .expect("Top Games frame bounds should be recorded");
    let reset_bounds = visual_cx
        .debug_bounds("btn-reset-stats")
        .expect("Reset All Statistics button bounds should be recorded");
    let gap = reset_bounds.top() - frame_bounds.bottom();
    assert!(
        gap >= px(16.0),
        "Reset All Statistics button should sit cleanly below Top Games box (got gap {:?}, frame bottom {:?}, button top {:?})",
        gap,
        frame_bounds.bottom(),
        reset_bounds.top()
    );

    // Test Settings (language switch) and About (accordions + license modal)
    visual_cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.switch_view(ActiveView::Settings, cx);
            view.set_language("ja", window, cx);
            assert_eq!(view.i18n.language(), "ja");
            view.toggle_close_after_launch(cx);
            assert!(view.config.ui.close_after_launch);
            view.toggle_disable_scan_on_launch(cx);
            assert!(view.config.ui.disable_scan_on_launch);

            view.switch_view(ActiveView::About, cx);
            view.toggle_doc_item(0, cx);
            assert!(view.open_doc_items.contains(&0));
            view.open_license_modal(cx);
            assert!(view.license_modal_open);
            view.close_license_modal(cx);
            assert!(!view.license_modal_open);
        });
    });
    visual_cx.refresh().unwrap();
}

#[gpui_kit::test]
fn test_gpui_about_and_license_modal_scroll(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_embedded_fonts(cx);
    });

    let window = cx.open_window(size(px(1280.0), px(960.0)), |window, cx| {
        MainWindowView::new_with_options(window, cx, false)
    });
    let view = window.root(cx).unwrap();
    let visual_cx = VisualTestContext::from_window(*window, cx).into_mut();
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.switch_view(ActiveView::About, cx);
        });
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    // 1. Verify Credits appears above Documentation in About view
    let credits_bounds = visual_cx
        .debug_bounds("about-credits-section")
        .expect("about-credits-section bounds should be recorded");
    let docs_bounds = visual_cx
        .debug_bounds("about-docs-section")
        .expect("about-docs-section bounds should be recorded");
    assert!(
        credits_bounds.bottom() < docs_bounds.top(),
        "Credits section must appear above Documentation (credits bottom={:?}, docs top={:?})",
        credits_bounds.bottom(),
        docs_bounds.top(),
    );

    // 2. Verify Patreon button sits to the right of Third Party License on the same row
    let license_btn = visual_cx
        .debug_bounds("btn-third-party-license")
        .expect("btn-third-party-license bounds should be recorded");
    let patreon_btn = visual_cx
        .debug_bounds("btn-patreon")
        .expect("btn-patreon bounds should be recorded");
    assert!(
        patreon_btn.left() > license_btn.right(),
        "Patreon button must be to the right of Third Party License (license right={:?}, patreon left={:?})",
        license_btn.right(),
        patreon_btn.left(),
    );
    let row_y_diff = (f32::from(patreon_btn.top()) - f32::from(license_btn.top())).abs();
    assert!(
        row_y_diff <= 2.0,
        "Patreon and Third Party License buttons should align on the same row (diff={row_y_diff}px)"
    );

    // Clicking Patreon opens the exact Patreon URL
    visual_cx.simulate_click(patreon_btn.center(), Modifiers::default());
    visual_cx.run_until_parked();
    assert_eq!(
        visual_cx.opened_url().as_deref(),
        Some("https://www.patreon.com/cw/Merserk"),
        "Clicking Patreon must open https://www.patreon.com/cw/Merserk"
    );

    // 3. Clicking Third Party License opens the modal and mouse-wheel scrolls the license text
    visual_cx.simulate_click(license_btn.center(), Modifiers::default());
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    assert!(
        visual_cx.read(|cx| view.read(cx).license_modal_open),
        "Clicking Third Party License must open the license modal"
    );

    let frame_before = visual_cx
        .debug_bounds("license-text-frame")
        .expect("license-text-frame bounds should be recorded");
    let content_before = visual_cx
        .debug_bounds("license-text-content")
        .expect("license-text-content bounds should be recorded");
    let about_before = visual_cx
        .debug_bounds("about-title")
        .expect("about-title bounds should be recorded");

    // Mouse-wheel scroll down (Lines delta, as emitted by Windows WM_MOUSEWHEEL)
    visual_cx.simulate_event(ScrollEvent {
        position: frame_before.center(),
        delta: ScrollDelta::Lines(point(0.0, -3.0)),
        ..Default::default()
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });

    let frame_after_down = visual_cx.debug_bounds("license-text-frame").unwrap();
    let content_after_down = visual_cx.debug_bounds("license-text-content").unwrap();
    let about_after_down = visual_cx.debug_bounds("about-title").unwrap();

    assert_eq!(
        frame_after_down, frame_before,
        "License text frame border must stay fixed while content scrolls"
    );
    assert!(
        content_after_down.top() < content_before.top(),
        "License modal content MUST scroll down on mouse wheel (before={:?}, after={:?})",
        content_before.top(),
        content_after_down.top(),
    );
    assert_eq!(
        about_after_down.top(),
        about_before.top(),
        "About view behind license modal must NOT scroll"
    );

    // Mouse-wheel scroll back up returns content toward top without scrolling About view
    visual_cx.simulate_event(ScrollEvent {
        position: frame_before.center(),
        delta: ScrollDelta::Lines(point(0.0, 3.0)),
        ..Default::default()
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let content_after_up = visual_cx.debug_bounds("license-text-content").unwrap();
    let about_after_up = visual_cx.debug_bounds("about-title").unwrap();
    assert_eq!(
        content_after_up.top(),
        content_before.top(),
        "Scrolling back up should return license text to top"
    );
    assert_eq!(
        about_after_up.top(),
        about_before.top(),
        "About view behind license modal must remain stationary on scroll up"
    );

    // Pixel-delta scroll and overscroll past the bottom edge must not leak to About view
    visual_cx.simulate_event(ScrollEvent {
        position: frame_before.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-2000.0))),
        ..Default::default()
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let content_at_bottom = visual_cx.debug_bounds("license-text-content").unwrap();
    assert!(
        content_at_bottom.top() < content_before.top(),
        "Pixel scroll must scroll license text to bottom"
    );
    // One more wheel tick while already at the bottom must still NOT leak through to About view
    visual_cx.simulate_event(ScrollEvent {
        position: frame_before.center(),
        delta: ScrollDelta::Lines(point(0.0, -3.0)),
        ..Default::default()
    });
    visual_cx.refresh().unwrap();
    visual_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    let about_after_bottom_overscroll = visual_cx.debug_bounds("about-title").unwrap();
    assert_eq!(
        about_after_bottom_overscroll.top(),
        about_before.top(),
        "Scrolling past the bottom of license modal must NOT scroll About view underneath"
    );

    // Unused MouseButton import guard: verify clicking backdrop outside modal closes it
    visual_cx.simulate_mouse_down(point(px(10.0), px(10.0)), MouseButton::Left, Modifiers::default());
    visual_cx.simulate_mouse_up(point(px(10.0), px(10.0)), MouseButton::Left, Modifiers::default());
    visual_cx.refresh().unwrap();
    assert!(
        !visual_cx.read(|cx| view.read(cx).license_modal_open),
        "Clicking the backdrop outside the modal should close the license modal"
    );
}

#[gpui_kit::test]
fn test_gpui_manual_game_picker_flow_and_reentrancy_guard(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        load_embedded_fonts(cx);
    });

    let tmp = tempfile::tempdir().unwrap();
    let exe_a = tmp.path().join("CoolGame.exe");
    let exe_b = tmp.path().join("SecondBuild.exe");
    fs::write(&exe_a, b"MZ").unwrap();
    fs::write(&exe_b, b"MZ").unwrap();
    let exe_a_str = exe_a.to_string_lossy().to_string();
    let exe_b_str = exe_b.to_string_lossy().to_string();

    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        MainWindowView::new_with_options(window, cx, false)
    });
    visual_cx.refresh().unwrap();

    visual_cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert!(!view.file_dialog_open);
            assert!(!view.manual_modal_open);

            // While a file dialog is already open, repeat triggers must be ignored cleanly.
            view.file_dialog_open = true;
            view.on_click_add_manual(window, cx);
            view.browse_manual_exe(window, cx);
            view.browse_package_dir(window, cx);
            assert!(view.file_dialog_open);
            assert!(!view.manual_modal_open);
            view.file_dialog_open = false;

            // Picking an executable opens the modal with inferred name.
            view.apply_picked_manual_exe(exe_a_str.clone(), window, cx);
            assert!(view.manual_modal_open);
            assert_eq!(view.manual_exe_path, exe_a_str);
            assert_eq!(view.manual_name_input.read(cx).value().as_ref(), "CoolGame");

            // Browsing a new executable preserves an existing non-empty name.
            view.manual_name_input.update(cx, |state, cx| {
                state.set_value("Custom Title", window, cx);
            });
            view.apply_browsed_manual_exe(exe_b_str.clone(), window, cx);
            assert_eq!(view.manual_exe_path, exe_b_str);
            assert_eq!(view.manual_name_input.read(cx).value().as_ref(), "Custom Title");

            // Browsing when the name is cleared re-infers it from the new executable.
            view.manual_name_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
            view.apply_browsed_manual_exe(exe_a_str.clone(), window, cx);
            assert_eq!(view.manual_exe_path, exe_a_str);
            assert_eq!(view.manual_name_input.read(cx).value().as_ref(), "CoolGame");

            // Confirming adds the game and closes the modal.
            view.confirm_add_manual_game(cx);
            assert!(!view.manual_modal_open);
            assert_eq!(view.games.len(), 1);
            assert_eq!(view.games[0].name, "CoolGame");
            assert!(view.games[0].is_manual);
        });
    });
    visual_cx.refresh().unwrap();
}
