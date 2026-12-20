use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::models::game::{normalize_path, GameEntry, GameSettings, GameSource};
use crate::platform::game_registry::read_battlenet_client_path;
use crate::platform::launch_optimizer::apply_launch_options_to_process;
use crate::platform::mft_index::mft_find_exes_under_dir;
use crate::platform::process::{
    has_visible_window_for_exe, is_any_exe_running, is_pid_running, kill_processes_by_exe_names,
    open_shell_uri, query_running_processes, snapshot_running_exe_names, spawn_detached,
    RunningProcessInfo,
};
use crate::providers::riot::scan_riot_metadata_only;

const LAUNCH_OPTIONS_WATCHER_TIMEOUT: Duration = Duration::from_secs(300);
const LAUNCH_OPTIONS_REAPPLY_WINDOW: Duration = Duration::from_secs(60);
const LAUNCH_OPTIONS_REAPPLY_INTERVAL: Duration = Duration::from_secs(5);
const LAUNCH_OPTIONS_DEFERRED_INTERVAL: Duration = Duration::from_secs(2);
const LAUNCH_OPTIONS_DEFERRED_TIMEOUT: Duration = Duration::from_secs(45);
const LAUNCH_OPTIONS_INITIAL_APPLY_DELAY: Duration = Duration::from_secs(1);
const LAUNCH_OPTIONS_MAX_DENIED_RETRIES: u8 = 2;

const SUPPORT_EXE_TOKENS: &[&str] = &[
    "launcher",
    "helper",
    "webhelper",
    "crashpad",
    "updater",
    "patcher",
    "bootstrap",
    "installer",
    "service",
    "anticheat",
    "anti-cheat",
    "riotclient",
];

const AVOID_EXE_TOKENS: &[&str] = &[
    "unins",
    "crash",
    "vcredist",
    "dxsetup",
    "dotnet",
    "eassetup",
    "cleanup",
];

static GAME_EXE_CACHE: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();
static ACTIVE_PROCESS_WATCHERS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
static ACTIVE_OPT_WATCHERS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();

fn exe_cache() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    GAME_EXE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn process_watchers() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    ACTIVE_PROCESS_WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn opt_watchers() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    ACTIVE_OPT_WATCHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_likely_support_executable(exe_lower: &str) -> bool {
    SUPPORT_EXE_TOKENS.iter().any(|tok| exe_lower.contains(tok))
}

fn guess_exe_name_from_game_name(name: &str) -> Option<String> {
    let normalized: String = name
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if normalized.is_empty() {
        None
    } else {
        Some(format!("{normalized}.exe"))
    }
}

fn get_executables_in_dir(dir_path: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    if dir_path.is_empty() {
        return set;
    }

    let search_path = if Path::new(dir_path)
        .extension()
        .map(|e| e.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
    {
        Path::new(dir_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        dir_path.to_string()
    };

    let norm = search_path.trim().replace('/', "\\").to_lowercase();
    if norm.len() <= 3
        || norm.contains("c:\\windows")
        || norm == "c:\\program files"
        || norm == "c:\\program files (x86)"
    {
        return set;
    }

    for full in mft_find_exes_under_dir(&search_path, 4) {
        if let Some(name) = Path::new(&full).file_name() {
            set.insert(name.to_string_lossy().to_lowercase());
        }
    }

    set
}

pub fn get_install_roots(game: &GameEntry) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    let candidates = [
        game.install_dir.as_deref(),
        game.executable_path.as_deref(),
        game.manual_exe.as_deref(),
    ];

    for cand in candidates.into_iter().flatten() {
        if cand.trim().is_empty() {
            continue;
        }
        let root = if Path::new(cand)
            .extension()
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false)
        {
            Path::new(cand)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            cand.to_string()
        };
        let norm = root.trim().replace('/', "\\").trim_end_matches('\\').to_string();
        if !norm.is_empty() && seen.insert(norm.to_lowercase()) {
            roots.push(norm);
        }
    }

    roots
}

pub fn get_game_exe_set(game: &GameEntry) -> HashSet<String> {
    let mut exes = HashSet::new();
    let explicit_lower = game
        .primary_executable_name()
        .map(|s| s.to_lowercase());

    if let Some(ref exp) = explicit_lower {
        exes.insert(exp.clone());
    }
    if let Some(guessed) = guess_exe_name_from_game_name(&game.name) {
        exes.insert(guessed);
    }

    if let Some(ref install_dir) = game.install_dir {
        let discovered = {
            let guard = exe_cache().lock();
            if let Some(cached) = guard.get(&game.app_id) {
                cached.clone()
            } else {
                drop(guard);
                let found = get_executables_in_dir(install_dir);
                exe_cache()
                    .lock()
                    .insert(game.app_id.clone(), found.clone());
                found
            }
        };
        exes.extend(discovered);
    }

    let mut final_exes = HashSet::new();
    for exe in exes {
        if AVOID_EXE_TOKENS.iter().any(|tok| exe.contains(tok)) {
            continue;
        }
        if explicit_lower.as_deref() != Some(exe.as_str()) && is_likely_support_executable(&exe) {
            continue;
        }
        final_exes.insert(exe);
    }

    final_exes
}

fn paths_overlap(left: Option<&str>, right: Option<&str>) -> bool {
    let (Some(l), Some(r)) = (normalize_path(left), normalize_path(right)) else {
        return false;
    };
    l == r || l.starts_with(&format!("{r}\\")) || r.starts_with(&format!("{l}\\"))
}

pub fn resolve_riot_launch_game(game: &GameEntry) -> GameEntry {
    if game.source != GameSource::Riot {
        return game.clone();
    }

    let candidates = scan_riot_metadata_only();
    if candidates.is_empty() {
        return game.clone();
    }

    let current_exe = game
        .manual_exe
        .as_deref()
        .or(game.executable_path.as_deref());
    let current_install = game.install_dir.as_deref();

    let matched = game
        .source_id
        .as_deref()
        .and_then(|sid| {
            candidates
                .iter()
                .find(|c| c.source_id.as_deref() == Some(sid))
        })
        .or_else(|| {
            let norm_exe = normalize_path(current_exe)?;
            candidates
                .iter()
                .find(|c| normalize_path(c.executable_path.as_deref()).as_deref() == Some(&norm_exe))
        })
        .or_else(|| {
            current_install?;
            candidates
                .iter()
                .find(|c| paths_overlap(c.install_dir.as_deref(), current_install))
        })
        .or_else(|| {
            candidates
                .iter()
                .find(|c| c.name.trim().eq_ignore_ascii_case(game.name.trim()))
        });

    let Some(m) = matched else {
        return game.clone();
    };

    let mut updated = game.clone();
    if m.source_id.is_some() {
        updated.source_id = m.source_id.clone();
    }
    if m.install_dir.is_some() {
        updated.install_dir = m.install_dir.clone();
    }
    if m.executable_path.is_some() {
        updated.executable_path = m.executable_path.clone();
    }
    if m.icon_path.is_some() {
        updated.icon_path = m.icon_path.clone();
    }
    updated.launch = m.launch.clone();
    updated.ensure_launch_model()
}

pub fn is_game_process_running(game: &GameEntry) -> bool {
    let prepared = resolve_riot_launch_game(game);
    let exes = get_game_exe_set(&prepared);
    is_any_exe_running(&exes)
}

/// Checks running state for many games using a single OS process snapshot and
/// cached executable sets (avoids N snapshots and per-poll Riot disk scans).
pub fn check_games_running_batch(games: &[GameEntry]) -> Vec<(String, bool)> {
    if games.is_empty() {
        return Vec::new();
    }
    let running_exes = snapshot_running_exe_names();
    games
        .iter()
        .map(|g| {
            let exes = get_game_exe_set(g);
            let is_running = exes.iter().any(|exe| running_exes.contains(exe));
            (g.app_id.clone(), is_running)
        })
        .collect()
}

pub fn prune_exe_cache(valid_app_ids: &HashSet<String>) {
    let mut guard = exe_cache().lock();
    guard.retain(|id, _| valid_app_ids.contains(id));
    guard.shrink_to_fit();
}

pub fn query_running_game_processes(game: &GameEntry) -> Vec<RunningProcessInfo> {
    let exes = get_game_exe_set(game);
    let roots = get_install_roots(game);
    query_running_processes(&exes, &roots)
}

pub fn kill_running_game(game: &GameEntry) -> bool {
    let prepared = resolve_riot_launch_game(game);
    stop_process_watcher(&prepared.app_id);
    let exes = get_game_exe_set(&prepared);
    if exes.is_empty() {
        return false;
    }
    kill_processes_by_exe_names(&exes);
    true
}

fn launch_bnet_game(game: &GameEntry) -> bool {
    let Some(ref product_id) = game.source_id else {
        return false;
    };
    let Some(client_path) = read_battlenet_client_path() else {
        return false;
    };
    if !Path::new(&client_path).exists() {
        return false;
    }

    let args = vec!["--exec".to_string(), format!("launch {product_id}")];
    let mut bnet_set = HashSet::new();
    bnet_set.insert("battle.net.exe".to_string());
    let was_running = is_any_exe_running(&bnet_set);

    let client_dir = Path::new(&client_path).parent();
    spawn_detached(&client_path, &args, client_dir);
    if was_running {
        return true;
    }

    let mut ui_ready = false;
    for _ in 0..30 {
        thread::sleep(Duration::from_secs(1));
        if has_visible_window_for_exe("battle.net.exe") {
            ui_ready = true;
            break;
        }
    }

    if ui_ready {
        for _ in 0..20 {
            thread::sleep(Duration::from_secs(1));
            spawn_detached(&client_path, &args, client_dir);
            if is_game_process_running(game) {
                break;
            }
        }
    }

    true
}

pub fn launch_game_by_strategy(game: &GameEntry) -> Result<(), String> {
    if game.source == GameSource::Bnet && launch_bnet_game(game) {
        return Ok(());
    }

    let prepared = resolve_riot_launch_game(game).ensure_launch_model();
    let launch = &prepared.launch;
    let direct_exe = prepared
        .manual_exe
        .as_deref()
        .or(prepared.executable_path.as_deref());

    // Attempt 1: URI
    if let Some(uri) = launch.uri.as_deref().or(prepared.launch_uri.as_deref()) {
        if open_shell_uri(uri) {
            return Ok(());
        }
    }

    // Attempt 2: Launcher command
    if let Some(ref cmd) = launch.command_path {
        let cmd_dir = Path::new(cmd).parent();
        if spawn_detached(cmd, &launch.args, cmd_dir) {
            return Ok(());
        }
    }

    // Attempt 3: Direct executable
    if let Some(exe) = direct_exe {
        let p = Path::new(exe);
        if p.exists() && spawn_detached(exe, &[], p.parent()) {
            return Ok(());
        }
    }

    if prepared.is_manual {
        let missing = prepared.manual_exe.as_deref().unwrap_or("unknown");
        return Err(format!("Executable missing: {missing}"));
    }

    Err("Launch command failed. No valid URI, launcher command, or executable path worked.".to_string())
}

pub fn stop_process_watcher(app_id: &str) {
    if let Some(flag) = process_watchers().lock().remove(app_id) {
        flag.store(true, Ordering::SeqCst);
    }
    if let Some(flag) = opt_watchers().lock().remove(app_id) {
        flag.store(true, Ordering::SeqCst);
    }
}

const EXTRA_NON_GAME_HELPER_TOKENS: &[&str] = &[
    "crashmailer",
    "crashreport",
    "crashhandler",
    "bugreport",
    "cefsubprocess",
    "blizzardbrowser",
    "qtwebengine",
    "webview2",
    "diagnostics",
    "prereq",
];

/// Filters out crash reporters, launchers, installers, web helpers, and anti-cheat
/// utilities that live inside a game's install root so Launch Options only target
/// actual game executables (never `CrashReportClient`, `CrashMailer_64`, `*_Launcher`, etc.).
pub fn is_excluded_launch_option_target(
    process_name: &str,
    primary_exe_lower: Option<&str>,
) -> bool {
    let lower = process_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    let with_exe = if lower.ends_with(".exe") {
        lower.clone()
    } else {
        format!("{lower}.exe")
    };
    if let Some(primary) = primary_exe_lower {
        let primary_norm = primary.trim().to_ascii_lowercase();
        if !primary_norm.is_empty() && (with_exe == primary_norm || lower == primary_norm) {
            return false;
        }
    }
    AVOID_EXE_TOKENS.iter().any(|tok| lower.contains(tok))
        || SUPPORT_EXE_TOKENS.iter().any(|tok| lower.contains(tok))
        || EXTRA_NON_GAME_HELPER_TOKENS
            .iter()
            .any(|tok| lower.contains(tok))
}

#[derive(Default)]
struct PidOptionState {
    first_success_at: HashMap<&'static str, Instant>,
    deferred_since: HashMap<&'static str, Instant>,
    access_denied_count: HashMap<&'static str, u8>,
    reported_success: HashSet<&'static str>,
    reported_failure: HashSet<&'static str>,
    last_attempt_at: Option<Instant>,
}

impl PidOptionState {
    fn option_needs_apply(&self, key: &'static str, enabled: bool, now: Instant) -> bool {
        if !enabled {
            return false;
        }
        if self.access_denied_count.get(key).copied().unwrap_or(0)
            >= LAUNCH_OPTIONS_MAX_DENIED_RETRIES
        {
            return false;
        }
        if let Some(first) = self.first_success_at.get(key) {
            return now.duration_since(*first) <= LAUNCH_OPTIONS_REAPPLY_WINDOW;
        }
        if let Some(since) = self.deferred_since.get(key)
            && now.duration_since(*since) > LAUNCH_OPTIONS_DEFERRED_TIMEOUT
        {
            return false;
        }
        true
    }

    fn effective_settings(&self, base: &GameSettings, now: Instant) -> GameSettings {
        GameSettings {
            ram_optimize: false,
            cpu_core_optimization: self.option_needs_apply(
                "cpuCoreOptimization",
                base.cpu_core_optimization,
                now,
            ),
            high_priority: self.option_needs_apply("highPriority", base.high_priority, now),
            gpu_priority: self.option_needs_apply("gpuPriority", base.gpu_priority, now),
            io_priority: self.option_needs_apply("ioPriority", base.io_priority, now),
            performance_power_plan: false,
        }
    }

    fn has_deferred(&self) -> bool {
        !self.deferred_since.is_empty()
    }
}

pub fn start_launch_options_watcher<F>(game: GameEntry, on_progress: F)
where
    F: Fn(Option<&str>, String) + Send + Sync + 'static,
{
    let app_id = game.app_id.clone();
    if app_id.is_empty() {
        return;
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = opt_watchers().lock();
        if let Some(prev) = guard.insert(app_id.clone(), cancel.clone()) {
            prev.store(true, Ordering::SeqCst);
        }
    }

    let on_progress = Arc::new(on_progress);
    let primary_exe_lower = game
        .primary_executable_name()
        .map(|s| s.to_ascii_lowercase());

    thread::spawn(move || {
        if game.settings.cpu_core_optimization {
            on_progress(
                Some("mem_cpu_core_optimization"),
                "CPU Core Optimization enabled.".to_string(),
            );
            thread::sleep(Duration::from_millis(250));
        }
        if game.settings.high_priority {
            on_progress(
                Some("mem_high_priority"),
                "High CPU Priority enabled.".to_string(),
            );
            thread::sleep(Duration::from_millis(250));
        }
        if game.settings.gpu_priority {
            on_progress(
                Some("mem_gpu_priority"),
                "High GPU Priority enabled.".to_string(),
            );
            thread::sleep(Duration::from_millis(250));
        }
        if game.settings.io_priority {
            on_progress(
                Some("mem_io_priority"),
                "High I/O Priority enabled.".to_string(),
            );
            thread::sleep(Duration::from_millis(250));
        }

        on_progress(None, "[LAUNCH] Launch Options watcher started.".to_string());

        let started_at = Instant::now();
        let mut pid_states: HashMap<u32, PidOptionState> = HashMap::new();
        let mut reported_candidates: HashSet<u32> = HashSet::new();

        while !cancel.load(Ordering::SeqCst)
            && started_at.elapsed() <= LAUNCH_OPTIONS_WATCHER_TIMEOUT
        {
            let processes = query_running_game_processes(&game);
            let allow_fallback = started_at.elapsed() > Duration::from_secs(15);

            let candidates: Vec<RunningProcessInfo> = processes
                .into_iter()
                .filter(|p| {
                    !is_excluded_launch_option_target(&p.process_name, primary_exe_lower.as_deref())
                        && (p.main_window_handle != 0
                            || p.working_set64 > 50 * 1024 * 1024
                            || allow_fallback)
                })
                .collect();

            let mut any_deferred = false;
            let mut any_succeeded = false;

            for cand in candidates {
                if reported_candidates.insert(cand.id) {
                    let proc_label = if cand.process_name.is_empty() {
                        "process"
                    } else {
                        &cand.process_name
                    };
                    on_progress(
                        None,
                        format!(
                            "[LAUNCH] Launch Options target detected: {proc_label} (PID {}).",
                            cand.id
                        ),
                    );
                }

                let now = Instant::now();
                let state = pid_states.entry(cand.id).or_default();
                let effective = state.effective_settings(&game.settings, now);
                if !effective.has_launch_options() {
                    if !state.first_success_at.is_empty() {
                        any_succeeded = true;
                    }
                    continue;
                }

                let min_interval = if state.has_deferred() {
                    LAUNCH_OPTIONS_DEFERRED_INTERVAL
                } else {
                    LAUNCH_OPTIONS_REAPPLY_INTERVAL
                };

                let is_first_attempt = match state.last_attempt_at {
                    Some(last) => {
                        if now.duration_since(last) < min_interval {
                            if state.has_deferred() {
                                any_deferred = true;
                            }
                            continue;
                        }
                        false
                    }
                    None => true,
                };
                state.last_attempt_at = Some(now);

                if is_first_attempt {
                    thread::sleep(LAUNCH_OPTIONS_INITIAL_APPLY_DELAY);
                    if cancel.load(Ordering::SeqCst) {
                        break;
                    }
                }

                let result = apply_launch_options_to_process(cand.id, &effective);
                let after = Instant::now();
                let mut newly_applied = Vec::new();
                let mut newly_failed = Vec::new();

                for report in result.reports {
                    if report.success {
                        state.first_success_at.entry(report.option).or_insert(after);
                        state.deferred_since.remove(report.option);
                        any_succeeded = true;
                        if state.reported_success.insert(report.option) {
                            newly_applied.push(
                                report
                                    .message
                                    .unwrap_or_else(|| format!("{} applied.", report.option)),
                            );
                        }
                    } else if report.deferred {
                        let since = *state.deferred_since.entry(report.option).or_insert(after);
                        if after.duration_since(since) > LAUNCH_OPTIONS_DEFERRED_TIMEOUT {
                            if !state.reported_success.contains(report.option)
                                && state.reported_failure.insert(report.option)
                            {
                                newly_failed.push(format!(
                                    "{}: {}",
                                    report.option,
                                    report
                                        .reason
                                        .as_deref()
                                        .unwrap_or("timed out waiting for initialization")
                                ));
                            }
                        } else {
                            any_deferred = true;
                        }
                    } else {
                        if report.access_denied {
                            let count =
                                state.access_denied_count.entry(report.option).or_insert(0);
                            *count = count.saturating_add(1);
                        }
                        if !state.reported_success.contains(report.option)
                            && state.reported_failure.insert(report.option)
                        {
                            newly_failed.push(format!(
                                "{}: {}",
                                report.option,
                                report.reason.as_deref().unwrap_or("unknown error")
                            ));
                        }
                    }
                }

                if !newly_applied.is_empty() {
                    on_progress(None, format!("[LAUNCH] {}", newly_applied.join(" ")));
                }
                if !newly_failed.is_empty() {
                    on_progress(
                        None,
                        format!(
                            "[LAUNCH] Launch Options partially blocked: {}",
                            newly_failed.join(" ")
                        ),
                    );
                }
            }

            let sleep_duration = if any_deferred || (!any_succeeded && reported_candidates.is_empty())
            {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(3)
            };
            thread::sleep(sleep_duration);
        }

        let mut guard = opt_watchers().lock();
        if let Some(cur) = guard.get(&app_id)
            && Arc::ptr_eq(cur, &cancel)
        {
            guard.remove(&app_id);
        }
    });
}

pub fn start_process_watcher<F>(game: GameEntry, on_exited: F)
where
    F: Fn(String) + Send + 'static,
{
    let app_id = game.app_id.clone();
    if app_id.is_empty() {
        return;
    }

    let exes = get_game_exe_set(&game);
    if exes.is_empty() {
        return;
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = process_watchers().lock();
        if let Some(prev) = guard.insert(app_id.clone(), cancel.clone()) {
            prev.store(true, Ordering::SeqCst);
        }
    }

    thread::spawn(move || {
        thread::sleep(Duration::from_secs(5));
        if cancel.load(Ordering::SeqCst) {
            return;
        }

        let started_at = Instant::now();
        let mut tracked_pids: HashSet<u32> = HashSet::new();
        let mut saw_matching = false;

        while !cancel.load(Ordering::SeqCst) {
            if !tracked_pids.is_empty() {
                let mut any_alive = false;
                let mut any_unknown = false;
                for &pid in &tracked_pids {
                    match is_pid_running(pid) {
                        Some(true) => {
                            any_alive = true;
                            break;
                        }
                        Some(false) => {}
                        None => {
                            any_unknown = true;
                        }
                    }
                }
                if any_alive {
                    thread::sleep(Duration::from_secs(4));
                    continue;
                }
                if !any_unknown {
                    // All tracked PIDs exited; do one confirmation scan to see if a child process took over.
                    let processes = query_running_game_processes(&game);
                    let has_matching = !processes.is_empty() || is_any_exe_running(&exes);
                    if has_matching {
                        tracked_pids.clear();
                    } else {
                        let in_grace =
                            !saw_matching && started_at.elapsed() < Duration::from_secs(60);
                        if !in_grace {
                            stop_process_watcher(&app_id);
                            on_exited(app_id);
                            return;
                        }
                    }
                    thread::sleep(Duration::from_secs(4));
                    continue;
                }
            }

            let processes = query_running_game_processes(&game);
            let mut has_matching = !processes.is_empty();
            if !has_matching {
                has_matching = is_any_exe_running(&exes);
            }
            if has_matching {
                saw_matching = true;
            }

            if tracked_pids.is_empty() {
                let strong = processes
                    .iter()
                    .find(|p| p.main_window_handle != 0 || p.working_set64 > 50 * 1024 * 1024);
                let allow_fallback = started_at.elapsed() > Duration::from_secs(20);
                let selected =
                    strong.or_else(|| if allow_fallback { processes.first() } else { None });

                if let Some(sel) = selected {
                    tracked_pids.insert(sel.id);
                } else if !has_matching
                    && (saw_matching || started_at.elapsed() >= LAUNCH_OPTIONS_WATCHER_TIMEOUT)
                {
                    stop_process_watcher(&app_id);
                    on_exited(app_id);
                    return;
                }
            } else {
                let still_running = processes.iter().any(|p| tracked_pids.contains(&p.id));
                if !still_running {
                    if has_matching {
                        tracked_pids.clear();
                    } else {
                        let in_grace =
                            !saw_matching && started_at.elapsed() < Duration::from_secs(60);
                        if !in_grace {
                            stop_process_watcher(&app_id);
                            on_exited(app_id);
                            return;
                        }
                    }
                }
            }

            thread::sleep(Duration::from_secs(4));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_crash_reporters_and_launchers_but_keeps_real_game_and_primary_exe() {
        assert!(is_excluded_launch_option_target("CrashMailer_64", None));
        assert!(is_excluded_launch_option_target("CrashReportClient", None));
        assert!(is_excluded_launch_option_target(
            "MarvelRivals_Launcher",
            Some("marvel-win64-shipping.exe")
        ));
        assert!(is_excluded_launch_option_target(
            "UnrealCEFSubProcess",
            Some("game.exe")
        ));
        assert!(is_excluded_launch_option_target("EasyAntiCheat_EOS", None));

        // Real game executables stay eligible
        assert!(!is_excluded_launch_option_target(
            "Marvel-Win64-Shipping",
            Some("marvel-win64-shipping.exe")
        ));
        assert!(!is_excluded_launch_option_target(
            "Overwatch",
            Some("overwatch.exe")
        ));
        assert!(!is_excluded_launch_option_target(
            "TheFirstDescendant-Win64-Shipping",
            None
        ));

        // If a user explicitly targets a primary exe whose name includes "launcher", allow it
        assert!(!is_excluded_launch_option_target(
            "MyCustomLauncher",
            Some("mycustomlauncher.exe")
        ));
    }

    #[test]
    fn pid_option_state_tracks_options_independently_and_bounds_access_denied() {
        let now = Instant::now();
        let base = GameSettings {
            ram_optimize: false,
            cpu_core_optimization: true,
            high_priority: true,
            gpu_priority: true,
            io_priority: true,
            performance_power_plan: false,
        };
        let mut state = PidOptionState::default();

        // Initially all enabled options should be attempted
        let eff0 = state.effective_settings(&base, now);
        assert!(eff0.cpu_core_optimization);
        assert!(eff0.high_priority);
        assert!(eff0.gpu_priority);
        assert!(eff0.io_priority);

        // Simulate anti-cheat blocking highPriority twice, while cpuCoreOptimization & ioPriority
        // succeeded and gpuPriority is still deferred waiting for DirectX initialization
        state.first_success_at.insert("cpuCoreOptimization", now);
        state.first_success_at.insert("ioPriority", now);
        state
            .access_denied_count
            .insert("highPriority", LAUNCH_OPTIONS_MAX_DENIED_RETRIES);
        state.deferred_since.insert("gpuPriority", now);

        let eff1 = state.effective_settings(&base, now + Duration::from_secs(5));
        assert!(eff1.cpu_core_optimization); // still in 60s reapply window
        assert!(!eff1.high_priority); // stopped hammering anti-cheat
        assert!(eff1.gpu_priority); // still retrying deferred GPU init
        assert!(eff1.io_priority); // still in 60s reapply window

        // After 65s, reapply window and 45s deferred timeout both elapsed -> nothing left to do
        let eff2 = state.effective_settings(&base, now + Duration::from_secs(65));
        assert!(!eff2.has_launch_options());
    }
}
