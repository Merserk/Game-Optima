use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::i18n::I18n;
use crate::models::config::AppConfig;
use crate::models::game::{
    create_manual_game, infer_game_name_from_exe, normalize_source_filter, GameEntry,
};
use crate::models::package::PackageScanResult;
use crate::platform::admin::{is_elevated_admin, trim_app_memory};
use crate::platform::file_dialog::{browse_pkg_dir, select_manual_exe};
use crate::platform::icon_loader::load_game_icon_for_game;
use crate::platform::memory_optimizer::optimize_ram_for_game;
use crate::platform::power_plan::{
    activate_game_power_plan, handoff_power_plan_restore_on_app_exit,
    recover_orphaned_power_plan_if_needed, release_game_power_plan,
};
use crate::services::discovery::{
    build_game_catalog, merge_config_settings, sort_games_by_name, ScanProgressEvent,
};
use crate::services::lifecycle::{
    check_games_running_batch, get_game_exe_set, is_game_process_running, kill_running_game,
    launch_game_by_strategy, prune_exe_cache, resolve_riot_launch_game,
    start_launch_options_watcher, start_process_watcher,
};
use crate::services::package_updater::{find_package_files, rollback_packages, update_packages};
use crate::storage::config_store::{load_config, save_config};
use crate::storage::scan_cache::{load_cache, remove_game_from_cache, save_cache};
use crate::storage::session_logger::{append_log, init_logger};
use crate::ui::components::modals::render_overlays;
use crate::ui::components::sidebar::render_sidebar;
use crate::ui::components::titlebar::render_titlebar;
use crate::ui::theme;
use crate::ui::views::about_view::render_about_view;
use crate::ui::views::games_view::render_games_view;
use crate::ui::views::packages_view::render_packages_view;
use crate::ui::views::settings_view::render_settings_view;
use crate::ui::views::statistics_view::render_statistics_view;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveView {
    Games,
    Packages,
    Statistics,
    Settings,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusTone {
    Normal,
    Accent,
    Warning,
    Danger,
}

#[derive(Clone, Debug)]
pub struct ProgressOverlayState {
    pub title: String,
    pub progress: f32,
    pub status: String,
    pub status_tone: StatusTone,
    pub ram_freed_mb: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningContext {
    AdvancedEnter,
    PackagesUpdate,
}

#[derive(Clone, Debug)]
pub struct WarningModalState {
    pub context: WarningContext,
    pub countdown_remaining: u32,
    pub acknowledged: bool,
    pub generation: u64,
}

#[derive(Clone, Debug)]
pub enum ConfirmAction {
    RemoveManualGame(String),
    RollbackPackages,
    ResetStatistics,
}

#[derive(Clone, Debug)]
pub struct ConfirmModalState {
    pub message: String,
    pub action: ConfirmAction,
}

#[derive(Clone, Debug)]
pub struct ContextMenuState {
    pub game_id: String,
    pub position: Point<Pixels>,
}

struct EventQueueInner<T> {
    items: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

/// Zero-polling, waker-driven async channel sender usable from any OS or executor thread.
struct AsyncEventSender<T> {
    inner: Arc<parking_lot::Mutex<EventQueueInner<T>>>,
}

impl<T> Clone for AsyncEventSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> AsyncEventSender<T> {
    fn send(&self, item: T) {
        let waker = {
            let mut guard = self.inner.lock();
            if guard.closed {
                return;
            }
            guard.items.push_back(item);
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut guard = self.inner.lock();
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

struct CloseOnDrop<T>(AsyncEventSender<T>);

impl<T> CloseOnDrop<T> {
    fn send(&self, item: T) {
        self.0.send(item);
    }
}

impl<T> Drop for CloseOnDrop<T> {
    fn drop(&mut self) {
        self.0.close();
    }
}

struct AsyncEventReceiver<T> {
    inner: Arc<parking_lot::Mutex<EventQueueInner<T>>>,
}

impl<T> AsyncEventReceiver<T> {
    /// Sleeps with 0 CPU and 0 timers until at least one item arrives or the channel closes.
    async fn recv_batch(&self) -> Option<Vec<T>> {
        std::future::poll_fn(|cx| {
            let mut guard = self.inner.lock();
            if !guard.items.is_empty() {
                let batch: Vec<T> = guard.items.drain(..).collect();
                return Poll::Ready(Some(batch));
            }
            if guard.closed {
                return Poll::Ready(None);
            }
            guard.waker = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

fn async_event_channel<T>() -> (AsyncEventSender<T>, AsyncEventReceiver<T>) {
    let inner = Arc::new(parking_lot::Mutex::new(EventQueueInner {
        items: VecDeque::new(),
        waker: None,
        closed: false,
    }));
    (
        AsyncEventSender {
            inner: Arc::clone(&inner),
        },
        AsyncEventReceiver { inner },
    )
}

pub enum BgEvent {
    GameExited(String),
    LaunchProgress {
        step_key: Option<String>,
        step: String,
    },
}

pub fn format_ram_value(mb: f64) -> String {
    if !mb.is_finite() || mb <= 0.0 {
        return "0 MB".to_string();
    }
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{} MB", mb.round() as u64)
    }
}

pub struct MainWindowView {
    pub config: AppConfig,
    pub i18n: I18n,
    pub is_admin: bool,
    pub active_view: ActiveView,

    pub games: Vec<GameEntry>,
    pub selected_game_id: Option<String>,
    pub scanning: bool,

    pub icon_cache: HashMap<String, Option<Arc<RenderImage>>>,
    pub icon_cache_keys: HashMap<String, String>,
    pub icon_loading: HashSet<String>,

    pub running_games: HashSet<String>,
    pub pending_launches: HashMap<String, Instant>,
    pub busy_game_action_id: Option<String>,
    pub launch_running: bool,
    pub launch_button_override_text: Option<String>,

    pub search_input: Entity<InputState>,
    pub search_query: String,
    pub source_dropdown_open: bool,
    pub language_dropdown_open: bool,

    pub selected_pkg_app_id: Option<String>,
    pub current_pkg_dir: Option<String>,
    pub pkg_results_visible: bool,
    pub pkg_scanning: bool,
    pub pkg_scan_dots: usize,
    pub pkg_results: Option<PackageScanResult>,
    pub pkg_selections: BTreeMap<String, bool>,
    pub pkg_updating: bool,

    pub open_doc_items: HashSet<usize>,

    pub progress_overlay: Option<ProgressOverlayState>,
    pub manual_modal_open: bool,
    pub manual_name_input: Entity<InputState>,
    pub manual_exe_path: String,
    pub file_dialog_open: bool,
    pub warning_modal: Option<WarningModalState>,
    warning_generation: u64,
    pub license_modal_open: bool,
    pub confirm_modal: Option<ConfirmModalState>,
    pub context_menu: Option<ContextMenuState>,

    persist_to_disk: bool,
    window_active: bool,
    last_memory_trim: Option<Instant>,
    pending_dropped_images: Vec<Arc<RenderImage>>,
    bg_tx: AsyncEventSender<BgEvent>,
    poller_wake_tx: AsyncEventSender<()>,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl MainWindowView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_options(window, cx, true)
    }

    /// Allows tests to construct `MainWindowView` cleanly with or without automatic background scanning.
    pub fn new_with_options(
        window: &mut Window,
        cx: &mut Context<Self>,
        auto_bootstrap: bool,
    ) -> Self {
        init_logger();
        append_log(
            "Game Optima initialized. Pure Rust + GPUI-Kit v1.1 build.",
            "info",
        );

        let config = if auto_bootstrap {
            load_config()
        } else {
            AppConfig::default()
        };
        let i18n = I18n::new(&config.ui.language);
        let is_admin = if auto_bootstrap {
            is_elevated_admin()
        } else {
            true
        };
        if !is_admin {
            append_log(&i18n.t("admin_required_message"), "error");
        }

        let search_placeholder = i18n.t("search_games_placeholder");
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let manual_placeholder = i18n.t("manual_name_placeholder");
        let manual_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(manual_placeholder));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        ));

        subscriptions.push(cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            let prev = this.window_active;
            this.window_active = active;
            if !this.persist_to_disk {
                return;
            }
            if !active && prev {
                this.schedule_memory_trim(false, cx);
            } else if active && !prev {
                this.poller_wake_tx.send(());
                this.sync_selected_running_state(cx);
            }
        }));

        let (bg_tx, bg_rx) = async_event_channel::<BgEvent>();
        let (poller_wake_tx, poller_wake_rx) = async_event_channel::<()>();
        let mut tasks = Vec::new();

        // Event-driven background pump (handles process exit & launch options watcher messages
        // with 0 timers and 0 wakeups while idle).
        tasks.push(cx.spawn(async move |this, cx| {
            while let Some(events) = bg_rx.recv_batch().await {
                let alive = this.update(cx, |this, cx| {
                    for ev in events {
                        match ev {
                            BgEvent::GameExited(app_id) => {
                                this.pending_launches.remove(&app_id);
                                if this.busy_game_action_id.as_deref() == Some(app_id.as_str()) {
                                    this.busy_game_action_id = None;
                                    this.launch_button_override_text = None;
                                } else if !this.launch_running
                                    && this.selected_game_id.as_deref() == Some(app_id.as_str())
                                {
                                    this.launch_button_override_text = None;
                                }
                                this.running_games.remove(&app_id);
                                this.release_power_plan_async(app_id, cx);
                            }
                            BgEvent::LaunchProgress { step_key, step } => {
                                let text = step_key
                                    .as_deref()
                                    .map(|k| {
                                        let tr = this.i18n.t(k);
                                        if tr == k { step.clone() } else { tr }
                                    })
                                    .unwrap_or(step);
                                append_log(&text, "info");
                                if this.launch_running {
                                    this.launch_button_override_text = Some(text);
                                }
                            }
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));

        let mut view = Self {
            config,
            i18n,
            is_admin,
            active_view: ActiveView::Games,
            games: Vec::new(),
            selected_game_id: None,
            scanning: false,
            icon_cache: HashMap::new(),
            icon_cache_keys: HashMap::new(),
            icon_loading: HashSet::new(),
            running_games: HashSet::new(),
            pending_launches: HashMap::new(),
            busy_game_action_id: None,
            launch_running: false,
            launch_button_override_text: None,
            search_input,
            search_query: String::new(),
            source_dropdown_open: false,
            language_dropdown_open: false,
            selected_pkg_app_id: None,
            current_pkg_dir: None,
            pkg_results_visible: false,
            pkg_scanning: false,
            pkg_scan_dots: 0,
            pkg_results: None,
            pkg_selections: BTreeMap::new(),
            pkg_updating: false,
            open_doc_items: HashSet::new(),
            progress_overlay: None,
            manual_modal_open: false,
            manual_name_input,
            manual_exe_path: String::new(),
            file_dialog_open: false,
            warning_modal: None,
            warning_generation: 0,
            license_modal_open: false,
            confirm_modal: None,
            context_menu: None,
            persist_to_disk: auto_bootstrap,
            window_active: window.is_window_active(),
            last_memory_trim: None,
            pending_dropped_images: Vec::new(),
            bg_tx,
            poller_wake_tx,
            _subscriptions: subscriptions,
            _tasks: tasks,
        };

        if auto_bootstrap {
            view.recover_orphaned_power_plan_async(cx);
            view.start_running_state_poller(poller_wake_rx, cx);
            view.bootstrap_two_phase_loading(cx);
        }

        view
    }

    fn recover_orphaned_power_plan_async(&self, cx: &mut Context<Self>) {
        if !self.persist_to_disk {
            return;
        }
        cx.spawn(async move |_, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { recover_orphaned_power_plan_if_needed() })
                .await;
            if let Some(rep) = report
                && rep.restored
            {
                append_log(&format!("[POWER] {}", rep.message), "info");
            }
        })
        .detach();
    }

    fn release_power_plan_async(&self, app_id: String, cx: &mut Context<Self>) {
        if !self.persist_to_disk {
            return;
        }
        cx.spawn(async move |_, cx| {
            let report = cx
                .background_executor()
                .spawn(async move { release_game_power_plan(&app_id) })
                .await;
            if let Some(rep) = report {
                let tone = if rep.restored { "success" } else { "info" };
                append_log(&format!("[POWER] {}", rep.message), tone);
            }
        })
        .detach();
    }

    fn schedule_memory_trim(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.persist_to_disk {
            return;
        }
        let now = Instant::now();
        if !force
            && let Some(last) = self.last_memory_trim
            && now.duration_since(last) < Duration::from_secs(10)
        {
            return;
        }
        self.last_memory_trim = Some(now);
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            cx.background_executor()
                .spawn(async {
                    trim_app_memory();
                })
                .await;
        })
        .detach();
    }

    fn start_running_state_poller(
        &mut self,
        poller_wake_rx: AsyncEventReceiver<()>,
        cx: &mut Context<Self>,
    ) {
        self._tasks.push(cx.spawn(async move |this, cx| loop {
            let poll_interval = match this.read_with(cx, |this, _| {
                if !this.running_games.is_empty() || !this.pending_launches.is_empty() {
                    Some(Duration::from_secs(5))
                } else if this.window_active {
                    Some(Duration::from_secs(15))
                } else {
                    None
                }
            }) {
                Ok(mode) => mode,
                Err(_) => break,
            };

            match poll_interval {
                None => {
                    // Window is minimized/inactive and no game is tracked: sleep with 0 timers
                    // and 0 wakeups until the window regains focus or a game launch starts.
                    if poller_wake_rx.recv_batch().await.is_none() {
                        break;
                    }
                    continue;
                }
                Some(interval) => {
                    cx.background_executor().timer(interval).await;
                }
            }

            let tracked: Vec<GameEntry> = match this.read_with(cx, |this, _| {
                if this.launch_running || this.games.is_empty() {
                    return Vec::new();
                }
                let has_active_game =
                    !this.running_games.is_empty() || !this.pending_launches.is_empty();
                if !this.window_active && !has_active_game {
                    return Vec::new();
                }
                let mut ids: HashSet<&str> = this.running_games.iter().map(String::as_str).collect();
                ids.extend(this.pending_launches.keys().map(String::as_str));
                if let Some(ref sel) = this.selected_game_id {
                    ids.insert(sel.as_str());
                }
                if ids.is_empty() {
                    return Vec::new();
                }
                this.games
                    .iter()
                    .filter(|g| ids.contains(g.app_id.as_str()))
                    .cloned()
                    .collect()
            }) {
                Ok(v) => v,
                Err(_) => break,
            };

            if tracked.is_empty() {
                continue;
            }

            let statuses: Vec<(String, bool)> = cx
                .background_executor()
                .spawn(async move { check_games_running_batch(&tracked) })
                .await;

            let alive = this.update(cx, |this, cx| {
                let now = Instant::now();
                let mut changed = false;
                for (app_id, running) in statuses {
                    if running {
                        this.pending_launches.remove(&app_id);
                        if this.busy_game_action_id.as_deref() == Some(app_id.as_str()) {
                            this.busy_game_action_id = None;
                            this.launch_button_override_text = None;
                            changed = true;
                        } else if !this.launch_running
                            && this.selected_game_id.as_deref() == Some(app_id.as_str())
                            && this.launch_button_override_text.is_some()
                        {
                            this.launch_button_override_text = None;
                            changed = true;
                        }
                        if this.running_games.insert(app_id) {
                            changed = true;
                        }
                    } else {
                        if this.running_games.remove(&app_id) {
                            this.release_power_plan_async(app_id.clone(), cx);
                            changed = true;
                        }
                        if let Some(&deadline) = this.pending_launches.get(&app_id) {
                            if now >= deadline {
                                this.pending_launches.remove(&app_id);
                                if this.busy_game_action_id.as_deref() == Some(app_id.as_str()) {
                                    this.busy_game_action_id = None;
                                    this.launch_button_override_text = None;
                                } else if !this.launch_running
                                    && this.selected_game_id.as_deref() == Some(app_id.as_str())
                                {
                                    this.launch_button_override_text = None;
                                }
                                this.release_power_plan_async(app_id, cx);
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            });
            if alive.is_err() {
                break;
            }
        }));
    }

    fn bootstrap_two_phase_loading(&mut self, cx: &mut Context<Self>) {
        let last_id = self.config.ui.last_selected_game_id.clone();
        let mut cache_loaded = false;

        if let Some(cached) = load_cache() {
            if !cached.games.is_empty() {
                let mut merged = merge_config_settings(&self.config, cached.games);
                sort_games_by_name(&mut merged);
                self.games = merged;
                cache_loaded = true;
                if let Some(ref id) = last_id {
                    if self.games.iter().any(|g| g.app_id == *id) {
                        self.selected_game_id = Some(id.clone());
                    }
                }
                self.queue_icons_for_games(cx);
                self.sync_selected_running_state(cx);
            }
        }

        if cache_loaded && self.config.ui.disable_scan_on_launch {
            self.scanning = false;
            self.schedule_memory_trim(true, cx);
            return;
        }

        self.refresh_games(last_id, cx);
    }

    fn persist_config(&self) {
        if self.persist_to_disk {
            save_config(&self.config);
        }
    }

    fn persist_cache(&self) {
        if self.persist_to_disk {
            save_cache(&self.games);
        }
    }

    pub fn selected_game(&self) -> Option<&GameEntry> {
        let id = self.selected_game_id.as_deref()?;
        self.games.iter().find(|g| g.app_id == id)
    }

    pub fn cached_icon(&self, app_id: &str) -> Option<Arc<RenderImage>> {
        self.icon_cache.get(app_id).and_then(|v| v.clone())
    }

    fn game_icon_signature(game: &GameEntry) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            game.source.as_str(),
            game.manual_exe.as_deref().unwrap_or(""),
            game.executable_path.as_deref().unwrap_or(""),
            game.install_dir.as_deref().unwrap_or(""),
            game.icon_path.as_deref().unwrap_or(""),
            game.banner_path.as_deref().unwrap_or("")
        )
    }

    pub fn queue_icons_for_games(&mut self, cx: &mut Context<Self>) {
        let mut to_load = Vec::new();
        for game in &self.games {
            let sig = Self::game_icon_signature(game);
            let up_to_date = self.icon_cache.contains_key(&game.app_id)
                && self.icon_cache_keys.get(&game.app_id) == Some(&sig);
            if !up_to_date && self.icon_loading.insert(game.app_id.clone()) {
                to_load.push((game.app_id.clone(), sig, game.clone()));
            }
        }
        if to_load.is_empty() {
            return;
        }

        cx.spawn(async move |this, cx| {
            let loaded: Vec<(String, String, Option<Arc<RenderImage>>)> = cx
                .background_executor()
                .spawn(async move {
                    to_load
                        .into_iter()
                        .map(|(app_id, sig, game)| {
                            let img = load_game_icon_for_game(&game);
                            (app_id, sig, img)
                        })
                        .collect()
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                for (app_id, sig, img) in loaded {
                    this.icon_loading.remove(&app_id);
                    this.icon_cache_keys.insert(app_id.clone(), sig);
                    if let Some(Some(prev)) = this.icon_cache.insert(app_id, img) {
                        this.pending_dropped_images.push(prev);
                    }
                }
                if !this.scanning && this.icon_loading.is_empty() {
                    this.schedule_memory_trim(true, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn visible_games(&self) -> Vec<GameEntry> {
        let query = self.search_query.trim().to_lowercase();
        let filter = self.config.ui.source_filter.as_str();
        let show_hidden = self.config.ui.show_hidden_games;
        let hidden_set: HashSet<&str> = self
            .config
            .hidden_games
            .iter()
            .map(String::as_str)
            .collect();

        self.games
            .iter()
            .filter(|game| {
                if !show_hidden && hidden_set.contains(game.app_id.as_str()) {
                    return false;
                }
                if filter != "all" && game.source.as_str() != filter {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                let src_label = self.i18n.t(game.source.label_i18n_key());
                let hay = format!(
                    "{} {} {} {}",
                    game.name,
                    src_label,
                    game.app_id,
                    game.source_id.as_deref().unwrap_or("")
                )
                .to_lowercase();
                hay.contains(&query)
            })
            .cloned()
            .collect()
    }

    pub fn launch_button_state(&self, game: &GameEntry) -> (String, bool, bool) {
        if self.busy_game_action_id.as_deref() == Some(game.app_id.as_str()) {
            let text = self
                .launch_button_override_text
                .clone()
                .unwrap_or_else(|| self.i18n.t("preparing_launch"));
            return (text, true, false);
        }

        if self.pending_launches.contains_key(&game.app_id) {
            let text = self
                .launch_button_override_text
                .clone()
                .unwrap_or_else(|| "Waiting for game detection...".to_string());
            return (text, true, false);
        }

        if self.running_games.contains(&game.app_id) {
            return (self.i18n.t("exit_game"), false, true);
        }

        let disabled = !self.is_admin || (game.is_manual && game.is_missing_manual_exe);
        (self.i18n.t("btn_optimize_launch"), disabled, false)
    }

    pub fn switch_view(&mut self, view: ActiveView, cx: &mut Context<Self>) {
        self.active_view = view;
        self.source_dropdown_open = false;
        self.language_dropdown_open = false;
        self.context_menu = None;
        cx.notify();
    }

    pub fn on_click_nav(&mut self, target: ActiveView, cx: &mut Context<Self>) {
        self.switch_view(target, cx);
        if target == ActiveView::Packages && !self.config.ui.advanced_warning_seen {
            self.open_warning_modal(WarningContext::AdvancedEnter, cx);
        }
    }

    pub fn select_game(&mut self, app_id: Option<String>, cx: &mut Context<Self>) {
        self.selected_game_id = app_id.clone();
        if let Some(ref id) = app_id {
            self.config.ui.last_selected_game_id = Some(id.clone());
            self.persist_config();
            if let Some(game) = self.games.iter().find(|g| g.app_id == *id) {
                if game.is_manual && game.is_missing_manual_exe {
                    append_log(
                        &self
                            .i18n
                            .t_params("manual_exe_missing", &[("name", &game.name)]),
                        "warning",
                    );
                }
            }
            self.sync_selected_running_state(cx);
        }
        cx.notify();
    }

    fn sync_selected_running_state(&mut self, cx: &mut Context<Self>) {
        let Some(game) = self.selected_game().cloned() else {
            return;
        };
        let app_id = game.app_id.clone();
        cx.spawn(async move |this, cx| {
            let running = cx
                .background_executor()
                .spawn(async move {
                    check_games_running_batch(&[game])
                        .first()
                        .map(|(_, is_running)| *is_running)
                        .unwrap_or(false)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if running {
                    this.pending_launches.remove(&app_id);
                    this.running_games.insert(app_id);
                } else {
                    this.running_games.remove(&app_id);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_source_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        let norm = normalize_source_filter(filter);
        self.config.ui.source_filter = norm;
        self.persist_config();

        let visible = self.visible_games();
        let selected_visible = self
            .selected_game_id
            .as_deref()
            .map(|id| visible.iter().any(|g| g.app_id == id))
            .unwrap_or(false);
        if !selected_visible {
            if let Some(first) = visible.first() {
                self.select_game(Some(first.app_id.clone()), cx);
                return;
            }
        }
        cx.notify();
    }

    pub fn refresh_games(&mut self, preferred_game_id: Option<String>, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        cx.notify();

        let config_snapshot = self.config.clone();
        let (tx, rx) = async_event_channel::<Vec<GameEntry>>();

        cx.spawn(async move |this, cx| {
            let scan_task = cx.background_executor().spawn(async move {
                let tx_guard = CloseOnDrop(tx);
                let final_games = build_game_catalog(&config_snapshot, |progress| {
                    if let ScanProgressEvent::Games { games, .. } = progress {
                        tx_guard.send(games);
                    }
                });
                save_cache(&final_games);
                drop(tx_guard);
                final_games
            });

            // Stream incremental batches into UI as drives complete (event-driven, 0 polling timers)
            while let Some(chunk_list) = rx.recv_batch().await {
                let mut batches = Vec::new();
                for batch in chunk_list {
                    batches.extend(batch);
                }
                if !batches.is_empty() {
                    let _ = this.update(cx, |this, cx| {
                        let existing: HashSet<String> =
                            this.games.iter().map(|g| g.app_id.clone()).collect();
                        let mut added = false;
                        for g in batches {
                            if !existing.contains(&g.app_id) {
                                this.games.push(g);
                                added = true;
                            }
                        }
                        if added {
                            sort_games_by_name(&mut this.games);
                            this.queue_icons_for_games(cx);
                            cx.notify();
                        }
                    });
                }
            }

            let final_games = scan_task.await;
            let _ = this.update(cx, |this, cx| {
                let valid_ids: HashSet<String> =
                    final_games.iter().map(|g| g.app_id.clone()).collect();
                let stale_ids: Vec<String> = this
                    .icon_cache
                    .keys()
                    .filter(|id| !valid_ids.contains(*id))
                    .cloned()
                    .collect();
                for id in stale_ids {
                    if let Some(Some(img)) = this.icon_cache.remove(&id) {
                        this.pending_dropped_images.push(img);
                    }
                    this.icon_cache_keys.remove(&id);
                }
                this.icon_cache.shrink_to_fit();
                this.icon_cache_keys.shrink_to_fit();
                prune_exe_cache(&valid_ids);

                this.games = final_games;
                this.scanning = false;
                if let Some(ref pref) = preferred_game_id {
                    if this.games.iter().any(|g| g.app_id == *pref) {
                        this.selected_game_id = Some(pref.clone());
                    }
                } else if let Some(ref cur) = this.selected_game_id {
                    if !this.games.iter().any(|g| g.app_id == *cur) {
                        this.selected_game_id = None;
                    }
                }
                this.queue_icons_for_games(cx);
                this.sync_selected_running_state(cx);
                this.schedule_memory_trim(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_manual_game_scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        let pref = self
            .selected_game_id
            .clone()
            .or_else(|| self.config.ui.last_selected_game_id.clone());
        self.refresh_games(pref, cx);
    }

    // ── Per-game Launch Option Toggles ────────────────────────────────────────

    fn mutate_selected_settings<F>(&mut self, cx: &mut Context<Self>, f: F)
    where
        F: FnOnce(&mut crate::models::game::GameSettings),
    {
        let Some(app_id) = self.selected_game_id.clone() else {
            return;
        };
        let mut settings = self.config.get_game_settings(&app_id);
        f(&mut settings);
        let settings = settings.normalized();
        self.config.set_game_settings(&app_id, settings.clone());
        if let Some(game) = self.games.iter_mut().find(|g| g.app_id == app_id) {
            game.settings = settings;
        }
        self.persist_config();
        cx.notify();
    }

    pub fn toggle_game_ram_optimize(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.ram_optimize = !s.ram_optimize;
        });
    }

    pub fn toggle_game_cpu_core_opt(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.cpu_core_optimization = !s.cpu_core_optimization;
        });
    }

    pub fn toggle_game_high_priority(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.high_priority = !s.high_priority;
        });
    }

    pub fn toggle_game_gpu_priority(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.gpu_priority = !s.gpu_priority;
        });
    }

    pub fn toggle_game_io_priority(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.io_priority = !s.io_priority;
        });
    }

    pub fn toggle_game_performance_power_plan(&mut self, cx: &mut Context<Self>) {
        self.mutate_selected_settings(cx, |s| {
            s.performance_power_plan = !s.performance_power_plan;
        });
    }

    // ── Global Settings Actions ──────────────────────────────────────────────

    pub fn set_language(&mut self, lang: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.i18n.set_language(lang);
        self.config.ui.language = self.i18n.language().to_string();
        self.persist_config();

        let search_ph = self.i18n.t("search_games_placeholder");
        self.search_input.update(cx, |state, cx| {
            state.set_placeholder(search_ph, window, cx);
        });
        let manual_ph = self.i18n.t("manual_name_placeholder");
        self.manual_name_input.update(cx, |state, cx| {
            state.set_placeholder(manual_ph, window, cx);
        });

        cx.notify();
    }

    pub fn toggle_close_after_launch(&mut self, cx: &mut Context<Self>) {
        self.config.ui.close_after_launch = !self.config.ui.close_after_launch;
        self.persist_config();
        cx.notify();
    }

    pub fn toggle_disable_scan_on_launch(&mut self, cx: &mut Context<Self>) {
        self.config.ui.disable_scan_on_launch = !self.config.ui.disable_scan_on_launch;
        self.persist_config();
        cx.notify();
    }

    pub fn toggle_show_hidden_games(&mut self, cx: &mut Context<Self>) {
        self.config.ui.show_hidden_games = !self.config.ui.show_hidden_games;
        self.persist_config();

        let visible = self.visible_games();
        let selected_visible = self
            .selected_game_id
            .as_deref()
            .map(|id| visible.iter().any(|g| g.app_id == id))
            .unwrap_or(false);
        if !selected_visible {
            if let Some(first) = visible.first() {
                self.select_game(Some(first.app_id.clone()), cx);
                return;
            }
        }
        cx.notify();
    }

    pub fn toggle_selected_game_hidden(&mut self, cx: &mut Context<Self>) {
        let Some(app_id) = self.selected_game_id.clone() else {
            return;
        };
        self.config.toggle_game_hidden(&app_id);
        self.persist_config();
        cx.notify();
    }

    // ── Manual Game Add / Remove ─────────────────────────────────────────────

    pub fn on_click_add_manual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_dialog_open {
            return;
        }
        self.file_dialog_open = true;
        let window_handle = window.window_handle();
        let dialog_fut = select_manual_exe(window);

        cx.spawn(async move |this, cx| {
            let picked = dialog_fut.await;
            let updated = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.file_dialog_open = false;
                    if let Some(exe_path) = picked {
                        this.apply_picked_manual_exe(exe_path, window, cx);
                    }
                });
            });
            if updated.is_err() {
                let _ = this.update(cx, |this, _| {
                    this.file_dialog_open = false;
                });
            }
        })
        .detach();
    }

    pub fn apply_picked_manual_exe(
        &mut self,
        exe_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inferred = infer_game_name_from_exe(&exe_path);
        self.manual_exe_path = exe_path;
        self.manual_name_input.update(cx, |state, cx| {
            state.set_value(inferred, window, cx);
        });
        self.manual_modal_open = true;
        cx.notify();
    }

    pub fn browse_manual_exe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_dialog_open {
            return;
        }
        self.file_dialog_open = true;
        let window_handle = window.window_handle();
        let dialog_fut = select_manual_exe(window);

        cx.spawn(async move |this, cx| {
            let picked = dialog_fut.await;
            let updated = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.file_dialog_open = false;
                    if let Some(exe_path) = picked {
                        this.apply_browsed_manual_exe(exe_path, window, cx);
                    }
                });
            });
            if updated.is_err() {
                let _ = this.update(cx, |this, _| {
                    this.file_dialog_open = false;
                });
            }
        })
        .detach();
    }

    pub fn apply_browsed_manual_exe(
        &mut self,
        exe_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_name = self.manual_name_input.read(cx).value().trim().to_string();
        if current_name.is_empty() {
            let inferred = infer_game_name_from_exe(&exe_path);
            self.manual_name_input.update(cx, |state, cx| {
                state.set_value(inferred, window, cx);
            });
        }
        self.manual_exe_path = exe_path;
        cx.notify();
    }

    pub fn close_manual_modal(&mut self, cx: &mut Context<Self>) {
        self.manual_modal_open = false;
        cx.notify();
    }

    pub fn confirm_add_manual_game(&mut self, cx: &mut Context<Self>) {
        let exe_path = self.manual_exe_path.trim().to_string();
        if exe_path.is_empty()
            || !Path::new(&exe_path).exists()
            || !exe_path.to_ascii_lowercase().ends_with(".exe")
        {
            append_log(&self.i18n.t("provide_exe_path"), "error");
            return;
        }

        let raw_name = self.manual_name_input.read(cx).value().trim().to_string();
        let name = if raw_name.is_empty() {
            infer_game_name_from_exe(&exe_path)
        } else {
            raw_name
        };

        let game = create_manual_game(&name, &exe_path, &self.config.manual_games);
        let new_id = game.app_id.clone();
        let game_name = game.name.clone();
        self.config.add_manual_game(game.clone());
        self.persist_config();

        if let Some(Some(prev)) = self.icon_cache.remove(&new_id) {
            self.pending_dropped_images.push(prev);
        }
        self.icon_cache_keys.remove(&new_id);
        self.manual_modal_open = false;
        self.games.retain(|g| g.app_id != new_id);
        self.games.push(game);
        sort_games_by_name(&mut self.games);
        self.persist_cache();
        self.select_game(Some(new_id.clone()), cx);
        self.queue_icons_for_games(cx);

        append_log(
            &self
                .i18n
                .t_params("added_manual_game", &[("name", &game_name)]),
            "success",
        );
        cx.notify();
    }

    pub fn request_remove_selected_manual_game(&mut self, cx: &mut Context<Self>) {
        let Some(game) = self.selected_game().cloned() else {
            return;
        };
        if !game.is_manual {
            return;
        }
        let msg = self
            .i18n
            .t_params("remove_manual_confirm", &[("name", &game.name)]);
        self.confirm_modal = Some(ConfirmModalState {
            message: msg,
            action: ConfirmAction::RemoveManualGame(game.app_id),
        });
        cx.notify();
    }

    fn execute_remove_manual_game(&mut self, app_id: &str, cx: &mut Context<Self>) {
        let name = self
            .games
            .iter()
            .find(|g| g.app_id == app_id)
            .map(|g| g.name.clone())
            .unwrap_or_default();

        if !self.config.remove_manual_game(app_id) {
            append_log(&self.i18n.t("failed_remove_manual"), "error");
            return;
        }
        self.persist_config();
        if self.persist_to_disk {
            remove_game_from_cache(app_id);
        }

        self.games.retain(|g| g.app_id != app_id);
        if let Some(Some(prev)) = self.icon_cache.remove(app_id) {
            self.pending_dropped_images.push(prev);
        }
        self.icon_cache_keys.remove(app_id);
        if self.selected_game_id.as_deref() == Some(app_id) {
            self.selected_game_id = self.games.first().map(|g| g.app_id.clone());
        }
        append_log(
            &self
                .i18n
                .t_params("removed_manual_game", &[("name", &name)]),
            "warning",
        );
        cx.notify();
    }

    // ── Optimize & Launch / Kill Game ────────────────────────────────────────

    pub fn run_optimize_and_launch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut game) = self.selected_game().cloned() else {
            return;
        };
        let app_id = game.app_id.clone();

        // If already running -> kill game
        if self.running_games.contains(&app_id) {
            self.busy_game_action_id = Some(app_id.clone());
            self.launch_button_override_text = Some("Exiting...".to_string());
            cx.notify();

            cx.spawn(async move |this, cx| {
                let killed = cx
                    .background_executor()
                    .spawn(async move { kill_running_game(&game) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.busy_game_action_id = None;
                    this.launch_button_override_text = None;
                    if killed {
                        this.pending_launches.remove(&app_id);
                        this.running_games.remove(&app_id);
                        this.release_power_plan_async(app_id, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        if self.launch_running {
            return;
        }
        if !self.is_admin {
            append_log(&self.i18n.t("launch_block_admin"), "error");
            return;
        }
        if game.is_manual && game.is_missing_manual_exe {
            append_log(&self.i18n.t("launch_block_missing_exe"), "error");
            return;
        }

        let settings = self.config.get_game_settings(&app_id);
        game.settings = settings.clone();
        self.config.set_game_settings(&app_id, settings.clone());
        self.config.ui.last_selected_game_id = Some(app_id.clone());
        self.persist_config();

        self.launch_running = true;
        self.busy_game_action_id = Some(app_id.clone());
        self.pending_launches
            .insert(app_id.clone(), Instant::now() + Duration::from_secs(300));
        self.poller_wake_tx.send(());
        self.launch_button_override_text = Some(self.i18n.t("preparing_launch"));
        append_log(&self.i18n.t("preparing_launch"), "info");
        cx.notify();

        let bg_tx = self.bg_tx.clone();
        let window_handle = window.window_handle();

        cx.spawn(async move |this, cx| {
            let mut ram_freed_mb: u64 = 0;

            // Step 1: RAM optimization
            if settings.ram_optimize {
                let _ = this.update(cx, |this, _| {
                    append_log(
                        &this
                            .i18n
                            .t_params("optimizing_ram_for", &[("name", &game.name)]),
                        "info",
                    );
                });

                let tx_ram = bg_tx.clone();
                let game_for_ram = game.clone();
                let running_games_snapshot: Vec<GameEntry> = this
                    .read_with(cx, |this, _| {
                        this.games
                            .iter()
                            .filter(|g| this.running_games.contains(&g.app_id))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let ram_res = cx
                    .background_executor()
                    .spawn(async move {
                        let mut protected = get_game_exe_set(&game_for_ram);
                        for active_game in &running_games_snapshot {
                            protected.extend(get_game_exe_set(active_game));
                        }
                        optimize_ram_for_game(&protected, |ev| {
                            tx_ram.send(BgEvent::LaunchProgress {
                                step_key: Some(ev.step_key.to_string()),
                                step: ev.step.to_string(),
                            });
                        })
                    })
                    .await;

                if !ram_res.success {
                    let err_msg = ram_res.error.unwrap_or_else(|| "RAM optimization failed".into());
                    append_log(&err_msg, "error");
                    cx.background_executor()
                        .timer(Duration::from_millis(1200))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.launch_running = false;
                        this.busy_game_action_id = None;
                        this.pending_launches.remove(&app_id);
                        this.launch_button_override_text = None;
                        cx.notify();
                    });
                    return;
                }

                ram_freed_mb = ram_res.freed;
                for w in ram_res.warnings {
                    append_log(&w, "warning");
                }
                let standby_cleared = ram_res.standby_cleared_mb;
                let free_zero_gained = ram_res.free_zero_gained_mb;
                let trimmed_procs = ram_res.trimmed_processes;
                let system_trim_used = ram_res.used_system_working_set_trim;
                let _ = this.update(cx, |this, _| {
                    let amt = ram_freed_mb.to_string();
                    append_log(
                        &this
                            .i18n
                            .t_params("ram_optimization_complete", &[("amount", &amt)]),
                        "success",
                    );
                    if standby_cleared > 0 || free_zero_gained > 0 || trimmed_procs > 0 {
                        let mode_note = if system_trim_used {
                            " + pressure system trim"
                        } else {
                            ""
                        };
                        append_log(
                            &format!(
                                "[RAM] Reclaimed {ram_freed_mb} MB available, cleared {standby_cleared} MB standby (+{free_zero_gained} MB free/zeroed), trimmed {trimmed_procs} background apps{mode_note}."
                            ),
                            "info",
                        );
                    }
                });
            } else {
                let _ = this.update(cx, |this, _| {
                    append_log(&this.i18n.t("skipping_ram_optimization"), "warning");
                });
            }

            // Step 1.5: Game Optima Performance Plan (active during gameplay, auto-restored on exit)
            let mut power_plan_activated = false;
            if settings.performance_power_plan {
                let game_for_power = game.clone();
                let app_id_power = app_id.clone();
                let power_rep = cx
                    .background_executor()
                    .spawn(async move {
                        let prepared =
                            resolve_riot_launch_game(&game_for_power).ensure_launch_model();
                        let exes = get_game_exe_set(&prepared);
                        activate_game_power_plan(&app_id_power, &exes)
                    })
                    .await;
                power_plan_activated = power_rep.success;
                let _ = this.update(cx, |this, cx| {
                    if power_rep.success {
                        let step_msg = this.i18n.t("mem_performance_power_plan");
                        this.launch_button_override_text = Some(step_msg.clone());
                        append_log(&step_msg, "success");
                        append_log(&format!("[POWER] {}", power_rep.message), "info");
                    } else {
                        append_log(&format!("[POWER] {}", power_rep.message), "warning");
                    }
                    cx.notify();
                });
            }

            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |this, cx| {
                append_log("Optimizations complete", "success");
                this.launch_button_override_text = Some("Optimizations complete".to_string());
                cx.notify();
            });
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;

            // Step 2: Launch game + start watchers
            let game_for_launch = game.clone();
            let tx_opts = bg_tx.clone();
            let tx_exit = bg_tx.clone();
            let launch_res: Result<GameEntry, String> = cx
                .background_executor()
                .spawn(async move {
                    let prepared = resolve_riot_launch_game(&game_for_launch).ensure_launch_model();
                    launch_game_by_strategy(&prepared)?;

                    if prepared.settings.has_launch_options() {
                        let tx_p = tx_opts.clone();
                        start_launch_options_watcher(prepared.clone(), move |key, step| {
                            tx_p.send(BgEvent::LaunchProgress {
                                step_key: key.map(String::from),
                                step,
                            });
                        });
                    }

                    start_process_watcher(prepared.clone(), move |exited_id| {
                        tx_exit.send(BgEvent::GameExited(exited_id));
                    });

                    Ok(prepared)
                })
                .await;

            let prepared_game = match launch_res {
                Ok(g) => g,
                Err(err) => {
                    append_log(&err, "error");
                    if power_plan_activated {
                        let app_id_rel = app_id.clone();
                        let rep = cx
                            .background_executor()
                            .spawn(async move { release_game_power_plan(&app_id_rel) })
                            .await;
                        if let Some(r) = rep
                            && r.restored
                        {
                            append_log(&format!("[POWER] {}", r.message), "info");
                        }
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(2400))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.launch_running = false;
                        this.busy_game_action_id = None;
                        this.pending_launches.remove(&app_id);
                        this.running_games.remove(&app_id);
                        this.launch_button_override_text = None;
                        cx.notify();
                    });
                    return;
                }
            };

            // Record launch stats
            let _ = this.update(cx, |this, cx| {
                this.config.record_launch(&app_id, ram_freed_mb as f64);
                this.persist_config();
                cx.notify();
            });

            // Step 3: Poll up to 45s for game process detection
            let mut is_running = false;
            for check in 0..45usize {
                let dots = ".".repeat((check % 3) + 1);
                let _ = this.update(cx, |this, cx| {
                    this.launch_button_override_text =
                        Some(format!("Game launched please wait{dots}"));
                    cx.notify();
                });

                cx.background_executor().timer(Duration::from_secs(1)).await;

                let g_check = prepared_game.clone();
                is_running = cx
                    .background_executor()
                    .spawn(async move { is_game_process_running(&g_check) })
                    .await;
                if is_running {
                    break;
                }
            }

            if !is_running {
                let _ = this.update(cx, |this, cx| {
                    append_log(
                        "Game launch started. Waiting for process detection...",
                        "warning",
                    );
                    this.launch_running = false;
                    this.busy_game_action_id = None;
                    this.launch_button_override_text =
                        Some("Waiting for game detection...".to_string());
                    cx.notify();
                });
                return;
            }

            let close_after = this
                .update(cx, |this, cx| {
                    append_log("Game Successfully Launched", "success");
                    this.launch_running = false;
                    this.busy_game_action_id = None;
                    this.pending_launches.remove(&app_id);
                    this.launch_button_override_text = None;
                    this.running_games.insert(app_id.clone());
                    cx.notify();
                    this.config.ui.close_after_launch
                })
                .unwrap_or(false);

            if close_after {
                if power_plan_activated {
                    cx.background_executor()
                        .spawn(async move {
                            handoff_power_plan_restore_on_app_exit(false);
                        })
                        .await;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let _ = window_handle.update(cx, |_, window, cx| {
                    window.remove_window();
                    cx.quit();
                });
            }
        })
        .detach();
    }

    // ── Packages View Actions ────────────────────────────────────────────────

    pub fn select_pkg_game(&mut self, app_id: String, cx: &mut Context<Self>) {
        self.selected_pkg_app_id = Some(app_id);
        cx.notify();
    }

    pub fn browse_package_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_dialog_open {
            return;
        }
        self.file_dialog_open = true;
        let dialog_fut = browse_pkg_dir(window);

        cx.spawn(async move |this, cx| {
            let picked = dialog_fut.await;
            let _ = this.update(cx, |this, cx| {
                this.file_dialog_open = false;
                if let Some(dir) = picked {
                    this.apply_picked_pkg_dir(dir, cx);
                }
            });
        })
        .detach();
    }

    pub fn apply_picked_pkg_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        self.current_pkg_dir = Some(dir.clone());
        self.pkg_results_visible = true;
        self.start_package_scan(dir, cx);
    }

    pub fn scan_selected_pkg_game(&mut self, cx: &mut Context<Self>) {
        let Some(ref app_id) = self.selected_pkg_app_id else {
            return;
        };
        let Some(game) = self.games.iter().find(|g| g.app_id == *app_id).cloned() else {
            return;
        };

        let dir_path = game.install_dir.clone().or_else(|| {
            game.executable_path.as_deref().and_then(|p| {
                Path::new(p)
                    .parent()
                    .map(|d| d.to_string_lossy().to_string())
            })
        });

        let Some(dir) = dir_path.filter(|s| !s.is_empty()) else {
            append_log(
                &self
                    .i18n
                    .t_params("could_not_determine_path", &[("name", &game.name)]),
                "error",
            );
            return;
        };

        self.current_pkg_dir = Some(dir.clone());
        self.pkg_results_visible = true;
        self.start_package_scan(dir, cx);
    }

    fn start_package_scan(&mut self, dir: String, cx: &mut Context<Self>) {
        if self.pkg_scanning {
            return;
        }
        self.pkg_scanning = true;
        self.pkg_scan_dots = 0;
        self.pkg_results = None;
        self.pkg_selections.clear();
        cx.notify();

        // Dot animation while scanning
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let keep_going = this
                .update(cx, |this, cx| {
                    if !this.pkg_scanning {
                        return false;
                    }
                    this.pkg_scan_dots = (this.pkg_scan_dots + 1) % 3;
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move { find_package_files(&dir, 20) })
                .await;

            let _ = this.update(cx, |this, cx| {
                let mut selections = BTreeMap::new();
                for (key, maybe_file) in &results {
                    if let Some(file) = maybe_file {
                        let auto_check = !file.is_up_to_date();
                        selections.insert(key.clone(), auto_check);
                    } else {
                        selections.insert(key.clone(), false);
                    }
                }
                this.pkg_selections = selections;
                this.pkg_results = Some(results);
                this.pkg_scanning = false;
                this.schedule_memory_trim(true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_package_selection(&mut self, key: &str, cx: &mut Context<Self>) {
        let entry = self.pkg_selections.entry(key.to_string()).or_insert(false);
        *entry = !*entry;
        cx.notify();
    }

    pub fn any_package_selected(&self) -> bool {
        let Some(ref results) = self.pkg_results else {
            return false;
        };
        for (key, maybe_file) in results {
            if let Some(file) = maybe_file {
                if !file.is_up_to_date()
                    && self.pkg_selections.get(key).copied().unwrap_or(false)
                {
                    return true;
                }
            }
        }
        false
    }

    pub fn any_package_has_backup(&self) -> bool {
        self.pkg_results
            .as_ref()
            .map(|res| {
                res.values()
                    .any(|maybe| maybe.as_ref().map(|f| f.has_bak).unwrap_or(false))
            })
            .unwrap_or(false)
    }

    pub fn on_click_update_packages(&mut self, cx: &mut Context<Self>) {
        if !self.config.ui.update_warning_seen {
            self.open_warning_modal(WarningContext::PackagesUpdate, cx);
            return;
        }
        self.run_package_update(cx);
    }

    fn run_package_update(&mut self, cx: &mut Context<Self>) {
        let (Some(dir), Some(results)) = (self.current_pkg_dir.clone(), self.pkg_results.clone())
        else {
            return;
        };

        let selections = self.pkg_selections.clone();
        let mut found_paths = BTreeMap::new();
        for (key, maybe_file) in &results {
            if let Some(file) = maybe_file {
                found_paths.insert(key.clone(), file.path.clone());
            }
        }

        self.pkg_updating = true;
        self.progress_overlay = Some(ProgressOverlayState {
            title: self.i18n.t("updating_packages_title"),
            progress: 0.0,
            status: self.i18n.t("downloading_latest"),
            status_tone: StatusTone::Normal,
            ram_freed_mb: None,
        });
        cx.notify();

        let (tx, rx) = async_event_channel::<String>();
        cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let tx_guard = CloseOnDrop(tx);
                update_packages(&selections, &found_paths, |step| {
                    tx_guard.send(step);
                })
            });

            while let Some(steps) = rx.recv_batch().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ref mut ov) = this.progress_overlay {
                        for step in steps {
                            ov.status = step;
                            ov.progress = (ov.progress + 15.0).min(90.0);
                        }
                    }
                    cx.notify();
                });
            }

            let op_results = work.await;
            let all_ok = this
                .update(cx, |this, cx| {
                    let mut all_success = true;
                    let mut msg = String::new();
                    for (key, res) in &op_results {
                        if res.success {
                            msg.push_str(
                                &this.i18n.t_params("package_updated_short", &[("file", key)]),
                            );
                            msg.push(' ');
                            append_log(
                                &this
                                    .i18n
                                    .t_params("package_updated", &[("file", key), ("dir", &dir)]),
                                "success",
                            );
                        } else {
                            all_success = false;
                            let err = res.error.as_deref().unwrap_or("Unknown error");
                            msg.push_str(
                                &this.i18n.t_params("package_failed_short", &[("file", key)]),
                            );
                            msg.push(' ');
                            append_log(
                                &this.i18n.t_params(
                                    "package_update_failed_item",
                                    &[("file", key), ("error", err)],
                                ),
                                "error",
                            );
                        }
                    }

                    if let Some(ref mut ov) = this.progress_overlay {
                        ov.progress = 100.0;
                        if all_success {
                            ov.status = this.i18n.t("update_completed");
                            ov.status_tone = StatusTone::Accent;
                        } else {
                            let trimmed = msg.trim();
                            ov.status = if trimmed.is_empty() {
                                this.i18n.t("update_finished_errors")
                            } else {
                                trimmed.to_string()
                            };
                            ov.status_tone = StatusTone::Warning;
                        }
                    }
                    cx.notify();
                    all_success
                })
                .unwrap_or(false);

            cx.background_executor().timer(Duration::from_secs(2)).await;

            let _ = this.update(cx, |this, cx| {
                this.progress_overlay = None;
                this.pkg_updating = false;
                if all_ok {
                    this.start_package_scan(dir.clone(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn request_rollback_packages(&mut self, cx: &mut Context<Self>) {
        if self.pkg_results.is_none() || self.pkg_updating {
            return;
        }
        self.confirm_modal = Some(ConfirmModalState {
            message: self.i18n.t("rollback_confirm"),
            action: ConfirmAction::RollbackPackages,
        });
        cx.notify();
    }

    fn execute_rollback_packages(&mut self, cx: &mut Context<Self>) {
        let Some(ref results) = self.pkg_results else {
            return;
        };

        let mut selections = BTreeMap::new();
        let mut found_paths = BTreeMap::new();
        for (file, maybe) in results {
            if let Some(data) = maybe {
                if data.has_bak {
                    selections.insert(file.clone(), true);
                    found_paths.insert(file.clone(), data.path.clone());
                }
            }
        }
        if selections.is_empty() {
            return;
        }

        let dir_opt = self.current_pkg_dir.clone();
        self.pkg_updating = true;
        self.progress_overlay = Some(ProgressOverlayState {
            title: self.i18n.t("rolling_back_title"),
            progress: 0.0,
            status: self.i18n.t("restoring_backups"),
            status_tone: StatusTone::Normal,
            ram_freed_mb: None,
        });
        cx.notify();

        let (tx, rx) = async_event_channel::<String>();
        cx.spawn(async move |this, cx| {
            let work = cx.background_executor().spawn(async move {
                let tx_guard = CloseOnDrop(tx);
                rollback_packages(&selections, &found_paths, |step| {
                    tx_guard.send(step);
                })
            });

            while let Some(steps) = rx.recv_batch().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(ref mut ov) = this.progress_overlay {
                        for step in steps {
                            ov.status = step;
                            ov.progress = (ov.progress + 25.0).min(90.0);
                        }
                    }
                    cx.notify();
                });
            }

            let op_results = work.await;
            let _ = this.update(cx, |this, cx| {
                let mut all_success = true;
                for (key, res) in &op_results {
                    if res.success {
                        append_log(
                            &this
                                .i18n
                                .t_params("package_rollback_success", &[("file", key)]),
                            "success",
                        );
                    } else {
                        all_success = false;
                        let err = res.error.as_deref().unwrap_or("Unknown error");
                        append_log(
                            &this.i18n.t_params(
                                "package_rollback_failed_item",
                                &[("file", key), ("error", err)],
                            ),
                            "error",
                        );
                    }
                }
                if let Some(ref mut ov) = this.progress_overlay {
                    ov.progress = 100.0;
                    if all_success {
                        ov.status = this.i18n.t("rollback_completed");
                        ov.status_tone = StatusTone::Accent;
                    } else {
                        ov.status = this.i18n.t("rollback_finished_errors");
                        ov.status_tone = StatusTone::Warning;
                    }
                }
                cx.notify();
            });

            cx.background_executor().timer(Duration::from_secs(2)).await;

            let _ = this.update(cx, |this, cx| {
                this.progress_overlay = None;
                this.pkg_updating = false;
                if let Some(dir) = dir_opt {
                    this.start_package_scan(dir, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ── Safety Warning Modal (13s countdown) ─────────────────────────────────

    pub fn open_warning_modal(&mut self, context: WarningContext, cx: &mut Context<Self>) {
        self.warning_generation += 1;
        let gen_id = self.warning_generation;
        self.warning_modal = Some(WarningModalState {
            context,
            countdown_remaining: 13,
            acknowledged: false,
            generation: gen_id,
        });
        cx.notify();

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let keep_going = this
                .update(cx, |this, cx| {
                    let Some(ref mut modal) = this.warning_modal else {
                        return false;
                    };
                    if modal.generation != gen_id {
                        return false;
                    }
                    if modal.countdown_remaining > 0 {
                        modal.countdown_remaining -= 1;
                        cx.notify();
                        modal.countdown_remaining > 0
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();
    }

    pub fn toggle_warning_ack(&mut self, cx: &mut Context<Self>) {
        if let Some(ref mut modal) = self.warning_modal {
            modal.acknowledged = !modal.acknowledged;
            cx.notify();
        }
    }

    pub fn cancel_warning_modal(&mut self, cx: &mut Context<Self>) {
        self.warning_generation += 1;
        self.warning_modal = None;
        cx.notify();
    }

    pub fn confirm_warning_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.warning_modal.take() else {
            return;
        };
        self.warning_generation += 1;

        match modal.context {
            WarningContext::AdvancedEnter => {
                self.config.ui.advanced_warning_seen = true;
                self.persist_config();
            }
            WarningContext::PackagesUpdate => {
                self.config.ui.update_warning_seen = true;
                self.persist_config();
                self.run_package_update(cx);
            }
        }
        cx.notify();
    }

    // ── Statistics / About / License / Confirm / Context Menu ────────────────

    pub fn request_reset_statistics(&mut self, cx: &mut Context<Self>) {
        self.confirm_modal = Some(ConfirmModalState {
            message: self.i18n.t("reset_stats_confirm"),
            action: ConfirmAction::ResetStatistics,
        });
        cx.notify();
    }

    pub fn toggle_doc_item(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.open_doc_items.remove(&index) {
            self.open_doc_items.insert(index);
        }
        cx.notify();
    }

    pub fn open_license_modal(&mut self, cx: &mut Context<Self>) {
        self.license_modal_open = true;
        cx.notify();
    }

    pub fn close_license_modal(&mut self, cx: &mut Context<Self>) {
        self.license_modal_open = false;
        cx.notify();
    }

    pub fn cancel_confirm_modal(&mut self, cx: &mut Context<Self>) {
        self.confirm_modal = None;
        cx.notify();
    }

    pub fn accept_confirm_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.confirm_modal.take() else {
            return;
        };
        match modal.action {
            ConfirmAction::RemoveManualGame(app_id) => {
                self.execute_remove_manual_game(&app_id, cx);
            }
            ConfirmAction::RollbackPackages => {
                self.execute_rollback_packages(cx);
            }
            ConfirmAction::ResetStatistics => {
                self.config.reset_statistics();
                self.persist_config();
                append_log(&self.i18n.t("stats_reset"), "warning");
                cx.notify();
            }
        }
    }

    pub fn open_context_menu(
        &mut self,
        game_id: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.select_game(Some(game_id.clone()), cx);
        self.context_menu = Some(ContextMenuState { game_id, position });
        self.source_dropdown_open = false;
        self.language_dropdown_open = false;
        cx.notify();
    }

    pub fn hide_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.context_menu = None;
            cx.notify();
        }
    }

    pub fn dismiss_popups(&mut self, cx: &mut Context<Self>) {
        let changed = self.source_dropdown_open
            || self.language_dropdown_open
            || self.context_menu.is_some();
        self.source_dropdown_open = false;
        self.language_dropdown_open = false;
        self.context_menu = None;
        if changed {
            cx.notify();
        }
    }
}

impl Render for MainWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.pending_dropped_images.is_empty() {
            for img in self.pending_dropped_images.drain(..) {
                let _ = window.drop_image(img);
            }
        }
        let content_view: AnyElement = match self.active_view {
            ActiveView::Games => render_games_view(self, cx),
            ActiveView::Packages => render_packages_view(self, cx),
            ActiveView::Statistics => render_statistics_view(self, cx),
            ActiveView::Settings => render_settings_view(self, cx),
            ActiveView::About => render_about_view(self, cx),
        };

        let main_content = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .p(px(16.0))
            .overflow_hidden()
            .child(content_view);

        let body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(render_sidebar(self, cx))
            .child(main_content);

        let mut root = div()
            .id("game-optima-root")
            .relative()
            .size_full()
            .bg(theme::main_bg_gradient())
            .font_family(theme::FONT_UI)
            .text_color(theme::text_main())
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dismiss_popups(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.hide_context_menu(cx);
                }),
            )
            .child(render_titlebar())
            .child(body);

        for overlay in render_overlays(self, cx) {
            root = root.child(overlay);
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::{async_event_channel, CloseOnDrop};
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::task::{Context as TaskContext, Poll, Wake, Waker};

    struct FlagWaker(AtomicBool);

    impl Wake for FlagWaker {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn async_event_channel_wakes_and_batches_and_closes() {
        let (tx, rx) = async_event_channel::<u32>();
        let flag = Arc::new(FlagWaker(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&flag));
        let mut cx = TaskContext::from_waker(&waker);

        let mut fut = Box::pin(rx.recv_batch());
        assert!(matches!(fut.as_mut().poll(&mut cx), Poll::Pending));
        assert!(!flag.0.load(Ordering::SeqCst));

        tx.send(10);
        tx.send(20);
        assert!(flag.0.load(Ordering::SeqCst));
        assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(Some(vec![10, 20])));

        flag.0.store(false, Ordering::SeqCst);
        let mut fut2 = Box::pin(rx.recv_batch());
        assert!(matches!(fut2.as_mut().poll(&mut cx), Poll::Pending));
        {
            let _guard = CloseOnDrop(tx);
        }
        assert!(flag.0.load(Ordering::SeqCst));
        assert_eq!(fut2.as_mut().poll(&mut cx), Poll::Ready(None));
    }
}
