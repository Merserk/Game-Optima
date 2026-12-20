//! Unified pre-launch gaming RAM optimizer.
//!
//! Designed specifically for PC gaming before a game launches: maximizes truly
//! usable free/zeroed physical RAM while preventing the post-cleanup stutters
//! and hard-fault hitches caused by naive cleaners.
//!
//! ## Pipeline & Ordering (Windows Kernel Memory Manager)
//! 1. **Smart Selective Working-Set Trim**: Trims heavy background/user apps
//!    (`>= 8 MiB` WS: browsers, Electron apps, webhelpers, idle tools) while
//!    *protecting* critical OS processes (`IsProcessCritical`), display/audio/input
//!    subsystems (`dwm.exe`, `audiodg.exe`, `fontdrvhost.exe`, healthy `explorer.exe`),
//!    GPU/anti-cheat services, lightweight core launcher daemons, and any target
//!    game executable — so their hot pages are never evicted and hard-faulted.
//! 2. **System File-Cache Working-Set Flush**: Calls `SetSystemFileCacheSize(-1, -1, 0)`
//!    (single flush without modifying permanent cache limits) *before* flushing
//!    modified pages so dirty cache pages drain cleanly.
//! 3. **Adaptive System-Wide Trim (Pressure Relief Only)**: Only runs kernel
//!    `MemoryEmptyWorkingSets` if selective trim failed *or* available physical RAM
//!    is still critically low (`< 25%` of total RAM or `< 4 GiB` on >= 8 GiB PCs).
//!    Healthy PCs skip this to preserve zero-stutter DWM/audio/launcher responsiveness.
//! 4. **Modified Page List Flush + Dynamic Writeback Settle**: Queries kernel
//!    `SYSTEM_MEMORY_LIST_INFORMATION` and, when `modified >= 8 MiB`, flushes dirty
//!    pages *before* purging standby (never after), dynamically waiting up to ~720 ms
//!    until writeback drains or stabilizes.
//! 5. **Standby List Purge + Late-Writeback Catch**: Converts trimmed background
//!    pages, drained modified pages, and stale previous-app caches into fresh
//!    Free/Zeroed physical RAM (preventing Windows' Standby-list allocation stutter)
//!    while leaving protected active working sets untouched. Performs a single
//!    verified second pass only if substantial late writeback (`>= 64 MiB`) lands
//!    in Standby.
//! 6. **Self Trim & Post-Settle Measurement**: Trims Game Optima itself, waits
//!    briefly for counters to settle, and reports both truthful newly-available
//!    RAM (`freed`) and cleared standby / free-zero gains.

use std::collections::HashSet;
use std::time::Duration;

#[cfg(windows)]
use std::mem::{offset_of, size_of, transmute, zeroed};
#[cfg(windows)]
use std::thread;

#[cfg(windows)]
use windows_sys::core::BOOL;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
    INVALID_HANDLE_VALUE, LUID,
};
#[cfg(windows)]
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::SetSystemFileCacheSize;
#[cfg(windows)]
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS,
};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetCurrentProcessId, IsProcessCritical, OpenProcess,
    OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};

#[cfg(windows)]
use crate::platform::admin::trim_app_memory;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Minimum process working set size eligible for selective background trimming.
const MIN_TRIM_WORKING_SET_BYTES: u64 = 8 * MIB;

/// `explorer.exe` stays protected while healthy, but gets trimmed if it has leaked past this cap.
const EXPLORER_BLOAT_THRESHOLD_BYTES: u64 = 300 * MIB;

/// Thresholds for dynamic Modified-list flushing, writeback settling, and Standby purging.
const MODIFIED_FLUSH_MIN_BYTES: u64 = 8 * MIB;
const MODIFIED_SETTLED_BYTES: u64 = 8 * MIB;
const STANDBY_PURGE_MIN_BYTES: u64 = 64 * MIB;
const LATE_WRITEBACK_BATCH_BYTES: u64 = 64 * MIB;

const WRITEBACK_POLL_INTERVAL: Duration = Duration::from_millis(80);
const WRITEBACK_MAX_POLLS: usize = 9;
const LATE_WRITEBACK_WAIT: Duration = Duration::from_millis(180);
const POST_SETTLE_WAIT: Duration = Duration::from_millis(200);

#[cfg(windows)]
const SYSTEM_MEMORY_LIST_INFORMATION_CLASS: u32 = 80;
#[cfg(windows)]
const STATUS_PRIVILEGE_NOT_HELD: u32 = 0xC000_0061;

#[cfg(windows)]
const MEMORY_EMPTY_WORKING_SETS: u32 = 2;
#[cfg(windows)]
const MEMORY_FLUSH_MODIFIED_LIST: u32 = 3;
#[cfg(windows)]
const MEMORY_PURGE_STANDBY_LIST: u32 = 4;
#[cfg(windows)]
const MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST: u32 = 5;

/// Core OS, display, audio, input, GPU driver, anti-cheat, and lightweight launcher
/// daemons whose working sets must stay warm to avoid post-cleanup hard-fault stutter.
/// Note: heavy Chromium webhelpers (`steamwebhelper.exe`, `epicwebhelper.exe`,
/// `riotclientuxrender.exe`, `blizzardbrowser.exe`, `cefprocess.exe`) are intentionally
/// NOT in this list so their multi-hundred-MB caches ARE reclaimed.
const PROTECTED_PROCESS_NAMES: &[&str] = &[
    // Core Windows kernel/session subsystems
    "system",
    "registry",
    "memory compression",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "audiodg.exe",
    "ctfmon.exe",
    "sihost.exe",
    "conhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "textinputhost.exe",
    // GPU driver & display runtime services
    "nvcontainer.exe",
    "nvdisplay.container.exe",
    "amdrsserv.exe",
    "igfxem.exe",
    "igcctray.exe",
    // Anti-cheat kernel/user services
    "vgc.exe",
    "vgtray.exe",
    "beservice.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "eanticheat.gameservice.exe",
    "faceitservice.exe",
    // Lightweight core launcher daemons (webhelpers are still trimmed)
    "steam.exe",
    "steamservice.exe",
    "riotclientservices.exe",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub has_lists: bool,
    pub has_performance: bool,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub free_zero_bytes: u64,
    pub standby_bytes: u64,
    pub modified_bytes: u64,
    pub system_cache_bytes: u64,
}

impl MemorySnapshot {
    pub fn available_mb(&self) -> u64 {
        bytes_to_mib_rounded(self.available_bytes)
    }

    pub fn standby_mb(&self) -> u64 {
        bytes_to_mib_rounded(self.standby_bytes)
    }

    pub fn free_zero_mb(&self) -> u64 {
        bytes_to_mib_rounded(self.free_zero_bytes)
    }

    /// Returns true if the system is still under heavy physical memory pressure
    /// after selective background trimming and file-cache flushing, justifying a
    /// deeper kernel-wide working-set trim pass.
    pub fn is_under_memory_pressure(&self) -> bool {
        if self.total_bytes == 0 || self.available_bytes > self.total_bytes {
            return false;
        }
        let low_floor = if self.total_bytes >= 8 * GIB {
            4 * GIB
        } else {
            2 * GIB
        };
        let quarter_total = self.total_bytes / 4;
        self.available_bytes < low_floor || self.available_bytes < quarter_total
    }
}

#[derive(Clone, Debug)]
pub struct RamProgressEvent {
    pub step_key: &'static str,
    pub step: &'static str,
    pub progress: f32,
    pub freed: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct RamOptimizeResult {
    pub success: bool,
    /// True increase in Available physical RAM (MiB) reclaimed from background apps,
    /// system file cache, and flushed modified pages.
    pub freed: u64,
    /// Stale Standby cache (MiB) converted into immediately-allocatable Free/Zeroed RAM.
    pub standby_cleared_mb: u64,
    /// Net increase in Free + Zeroed physical RAM (MiB).
    pub free_zero_gained_mb: u64,
    /// Number of background/user processes selectively trimmed.
    pub trimmed_processes: usize,
    /// Whether adaptive high-pressure system-wide working-set trimming engaged.
    pub used_system_working_set_trim: bool,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CleanupStep {
    SelectiveBackgroundTrim,
    FileCacheFlush,
    SystemWorkingSetTrim,
    ModifiedListFlush,
    StandbyListPurge,
    LowPriorityStandbyPurge,
    SelfTrim,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StepOutcome {
    Applied(usize),
    NothingToDo,
    PrivilegeMissing(String),
    Failed(String),
}

fn bytes_to_mib_rounded(bytes: u64) -> u64 {
    ((bytes as f64) / (MIB as f64)).round() as u64
}

/// Pure policy check deciding whether a process should be selectively trimmed before gaming.
pub fn should_trim_process(
    exe_name_lower: &str,
    working_set_bytes: u64,
    is_critical: bool,
    extra_protected_lower: &HashSet<String>,
) -> bool {
    if is_critical || working_set_bytes < MIN_TRIM_WORKING_SET_BYTES {
        return false;
    }
    if extra_protected_lower.contains(exe_name_lower) {
        return false;
    }
    if exe_name_lower == "explorer.exe" {
        return working_set_bytes >= EXPLORER_BLOAT_THRESHOLD_BYTES;
    }
    !PROTECTED_PROCESS_NAMES.contains(&exe_name_lower)
}

/// Pure orchestration state machine for pre-launch gaming RAM optimization.
/// Separated from OS syscalls so writeback timing, adaptive escalation, and error
/// handling are deterministically unit-tested without touching host RAM.
fn run_cleanup_pipeline<Snap, Exec, Wait, Prog>(
    mut read_snapshot: Snap,
    mut execute: Exec,
    mut wait: Wait,
    mut on_progress: Prog,
) -> RamOptimizeResult
where
    Snap: FnMut(bool) -> MemorySnapshot,
    Exec: FnMut(CleanupStep) -> StepOutcome,
    Wait: FnMut(Duration),
    Prog: FnMut(RamProgressEvent),
{
    let before = read_snapshot(true);
    let mut warnings = Vec::new();
    let mut trimmed_processes = 0usize;
    let mut used_system_trim = false;
    let mut any_reclaim_work = false;
    let mut standby_purged = false;
    let mut modified_flushed = false;

    on_progress(RamProgressEvent {
        step_key: "mem_start",
        step: "RAM Optimization Started...",
        progress: 0.0,
        freed: None,
    });

    // Step 1: Smart selective background working-set trim
    on_progress(RamProgressEvent {
        step_key: "mem_emptying_working_sets",
        step: "Reclaiming Idle App Memory...",
        progress: 15.0,
        freed: None,
    });
    let mut selective_failed = false;
    match execute(CleanupStep::SelectiveBackgroundTrim) {
        StepOutcome::Applied(count) => {
            trimmed_processes = count;
            if count > 0 {
                any_reclaim_work = true;
            }
        }
        StepOutcome::NothingToDo => {}
        StepOutcome::PrivilegeMissing(msg) => {
            selective_failed = true;
            warnings.push(msg);
        }
        StepOutcome::Failed(msg) => {
            selective_failed = true;
            warnings.push(msg);
        }
    }

    // Step 2: Flush Windows System File Cache working set (before Modified flush)
    on_progress(RamProgressEvent {
        step_key: "mem_flushing_file_cache",
        step: "Flushing System File Cache...",
        progress: 32.0,
        freed: None,
    });
    match execute(CleanupStep::FileCacheFlush) {
        StepOutcome::Applied(_) => {
            any_reclaim_work = true;
        }
        StepOutcome::NothingToDo => {}
        StepOutcome::PrivilegeMissing(msg) | StepOutcome::Failed(msg) => {
            warnings.push(msg);
        }
    }

    // Step 3: Adaptive system-wide working-set trim ONLY if selective trim failed
    // or physical RAM is still under high pressure.
    let mid_perf = read_snapshot(true);
    if selective_failed || mid_perf.is_under_memory_pressure() {
        on_progress(RamProgressEvent {
            step_key: "mem_clearing_system_working_sets",
            step: "Freeing Up System Resources...",
            progress: 48.0,
            freed: None,
        });
        match execute(CleanupStep::SystemWorkingSetTrim) {
            StepOutcome::Applied(_) => {
                used_system_trim = true;
                any_reclaim_work = true;
            }
            StepOutcome::NothingToDo => {}
            StepOutcome::PrivilegeMissing(msg) | StepOutcome::Failed(msg) => {
                warnings.push(msg);
            }
        }
    }

    // Step 4: Flush Modified Page List BEFORE purging Standby, then wait dynamically
    // for the Windows Modified Page Writer to drain dirty pages onto Standby.
    let mut current = read_snapshot(false);
    if !current.has_lists || current.modified_bytes >= MODIFIED_FLUSH_MIN_BYTES {
        on_progress(RamProgressEvent {
            step_key: "mem_emptying_modified_page_list",
            step: "Flushing Modified Memory Reserves...",
            progress: 64.0,
            freed: None,
        });
        match execute(CleanupStep::ModifiedListFlush) {
            StepOutcome::Applied(_) => {
                modified_flushed = true;
                any_reclaim_work = true;
            }
            StepOutcome::NothingToDo => {}
            StepOutcome::PrivilegeMissing(msg) | StepOutcome::Failed(msg) => {
                warnings.push(msg);
            }
        }

        if modified_flushed {
            let mut steady_ticks = 0usize;
            for _ in 0..WRITEBACK_MAX_POLLS {
                wait(WRITEBACK_POLL_INTERVAL);
                let prev = current;
                current = read_snapshot(false);
                if !current.has_lists || current.modified_bytes < MODIFIED_SETTLED_BYTES {
                    break;
                }
                let still_draining = prev.has_lists
                    && prev.modified_bytes >= current.modified_bytes + MODIFIED_SETTLED_BYTES;
                if still_draining {
                    steady_ticks = 0;
                } else {
                    steady_ticks += 1;
                    if steady_ticks >= 2 {
                        break;
                    }
                }
            }
        }
    }

    // Step 5: Purge Standby List (turns trimmed background pages, drained modified pages,
    // and stale caches into immediately-allocatable Free/Zeroed RAM without evicting our
    // protected active OS/DWM/audio/launcher working sets).
    if !current.has_lists || current.standby_bytes >= STANDBY_PURGE_MIN_BYTES {
        on_progress(RamProgressEvent {
            step_key: "mem_clearing_standby_list",
            step: "Clearing Memory Cache...",
            progress: 82.0,
            freed: None,
        });
        match execute(CleanupStep::StandbyListPurge) {
            StepOutcome::Applied(_) => {
                standby_purged = true;
            }
            StepOutcome::NothingToDo => {}
            StepOutcome::PrivilegeMissing(msg) | StepOutcome::Failed(msg) => {
                warnings.push(msg);
                // Fallback to Priority-0 low-priority standby purge only when full purge fails
                if let StepOutcome::Applied(_) = execute(CleanupStep::LowPriorityStandbyPurge) {
                    standby_purged = true;
                }
            }
        }

        // Catch substantial late async writeback (>= 64 MiB transferring Modified -> Standby)
        if modified_flushed && standby_purged && current.has_lists {
            let first = read_snapshot(false);
            if first.has_lists && first.modified_bytes >= LATE_WRITEBACK_BATCH_BYTES {
                wait(LATE_WRITEBACK_WAIT);
                let later = read_snapshot(false);
                if later.has_lists
                    && first.modified_bytes >= later.modified_bytes + LATE_WRITEBACK_BATCH_BYTES
                    && later.standby_bytes >= first.standby_bytes + LATE_WRITEBACK_BATCH_BYTES
                {
                    let _ = execute(CleanupStep::StandbyListPurge);
                }
            }
        }
    }

    // Step 6: Trim Game Optima itself and wait briefly for kernel memory counters to settle
    let _ = execute(CleanupStep::SelfTrim);
    if any_reclaim_work || standby_purged {
        wait(POST_SETTLE_WAIT);
    }

    let after = read_snapshot(true);
    let comparable = before.total_bytes > 0
        && before.total_bytes == after.total_bytes
        && before.available_bytes <= before.total_bytes
        && after.available_bytes <= after.total_bytes;

    let freed = if comparable && any_reclaim_work {
        bytes_to_mib_rounded(after.available_bytes.saturating_sub(before.available_bytes))
    } else {
        0
    };

    let standby_cleared_mb = if comparable && standby_purged && before.has_lists && after.has_lists
    {
        bytes_to_mib_rounded(before.standby_bytes.saturating_sub(after.standby_bytes))
    } else {
        0
    };

    let free_zero_gained_mb = if comparable && before.has_lists && after.has_lists {
        bytes_to_mib_rounded(after.free_zero_bytes.saturating_sub(before.free_zero_bytes))
    } else {
        0
    };

    on_progress(RamProgressEvent {
        step_key: "mem_optimization_complete",
        step: "Optimizations Complete",
        progress: 100.0,
        freed: Some(freed),
    });

    RamOptimizeResult {
        success: true,
        freed,
        standby_cleared_mb,
        free_zero_gained_mb,
        trimmed_processes,
        used_system_working_set_trim: used_system_trim,
        warnings,
        error: None,
    }
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemMemoryListInformation {
    zero_page_count: usize,
    free_page_count: usize,
    modified_page_count: usize,
    modified_no_write_page_count: usize,
    bad_page_count: usize,
    page_count_by_priority: [usize; 8],
    repurposed_pages_by_priority: [usize; 8],
    modified_page_count_page_file: usize,
}

#[cfg(windows)]
type NtQuerySystemInformationFn =
    unsafe extern "system" fn(u32, *mut std::ffi::c_void, u32, *mut u32) -> i32;
#[cfg(windows)]
type NtSetSystemInformationFn = unsafe extern "system" fn(u32, *const u32, u32) -> i32;

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
struct ScopedHandle(HANDLE);

#[cfg(windows)]
impl Drop for ScopedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Enables a Windows token privilege for the lifetime of the guard and restores
/// its previous state on drop so elevated privileges are never left permanently active.
#[cfg(windows)]
struct ScopedPrivilege {
    token: Option<ScopedHandle>,
    previous: TOKEN_PRIVILEGES,
    enabled: bool,
}

#[cfg(windows)]
impl ScopedPrivilege {
    fn enable(name: &str) -> Self {
        let mut guard = Self {
            token: None,
            previous: unsafe { zeroed() },
            enabled: false,
        };
        let wname = to_wide_null(name);
        unsafe {
            let mut raw_token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES,
                &mut raw_token,
            ) == 0
                || raw_token.is_null()
            {
                return guard;
            }
            guard.token = Some(ScopedHandle(raw_token));

            let mut luid: LUID = zeroed();
            if LookupPrivilegeValueW(std::ptr::null(), wname.as_ptr(), &mut luid) == 0 {
                return guard;
            }

            let request = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let mut return_len: u32 = 0;
            let ok = AdjustTokenPrivileges(
                raw_token,
                0,
                &request,
                size_of::<TOKEN_PRIVILEGES>() as u32,
                &mut guard.previous,
                &mut return_len,
            );
            guard.enabled = ok != 0 && GetLastError() == ERROR_SUCCESS;
        }
        guard
    }
}

#[cfg(windows)]
impl Drop for ScopedPrivilege {
    fn drop(&mut self) {
        if self.enabled
            && self.previous.PrivilegeCount > 0
            && let Some(ref token) = self.token
        {
            unsafe {
                let _ = AdjustTokenPrivileges(
                    token.0,
                    0,
                    &self.previous,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        }
    }
}

#[cfg(windows)]
struct NtMemoryApi {
    query: Option<NtQuerySystemInformationFn>,
    set: Option<NtSetSystemInformationFn>,
    page_size: u64,
}

#[cfg(windows)]
impl NtMemoryApi {
    fn resolve() -> Self {
        let page_size = unsafe {
            let mut info: SYSTEM_INFO = zeroed();
            GetSystemInfo(&mut info);
            if info.dwPageSize > 0 {
                info.dwPageSize as u64
            } else {
                4096
            }
        };

        let (query, set) = unsafe {
            let ntdll_w = to_wide_null("ntdll.dll");
            let mut hmod = GetModuleHandleW(ntdll_w.as_ptr());
            if hmod.is_null() {
                hmod = LoadLibraryW(ntdll_w.as_ptr());
            }
            if hmod.is_null() {
                (None, None)
            } else {
                let q = GetProcAddress(hmod, c"NtQuerySystemInformation".as_ptr().cast())
                    .map(|p| transmute::<_, NtQuerySystemInformationFn>(p));
                let s = GetProcAddress(hmod, c"NtSetSystemInformation".as_ptr().cast())
                    .map(|p| transmute::<_, NtSetSystemInformationFn>(p));
                (q, s)
            }
        };

        Self {
            query,
            set,
            page_size,
        }
    }

    fn read_snapshot(&self, include_perf: bool) -> MemorySnapshot {
        let mut snap = MemorySnapshot::default();

        if let Some(query_fn) = self.query {
            let mut list = SystemMemoryListInformation::default();
            let mut return_len: u32 = 0;
            let status = unsafe {
                query_fn(
                    SYSTEM_MEMORY_LIST_INFORMATION_CLASS,
                    (&mut list as *mut SystemMemoryListInformation).cast(),
                    size_of::<SystemMemoryListInformation>() as u32,
                    &mut return_len,
                )
            };
            let min_len = offset_of!(SystemMemoryListInformation, repurposed_pages_by_priority);
            if status >= 0 && (return_len as usize) >= min_len {
                snap.has_lists = true;
                snap.free_zero_bytes = (list.zero_page_count.saturating_add(list.free_page_count)
                    as u64)
                    .saturating_mul(self.page_size);
                snap.modified_bytes =
                    (list.modified_page_count as u64).saturating_mul(self.page_size);
                let standby_pages: usize = list
                    .page_count_by_priority
                    .iter()
                    .copied()
                    .fold(0usize, usize::saturating_add);
                snap.standby_bytes = (standby_pages as u64).saturating_mul(self.page_size);
            }
        }

        if !include_perf {
            return snap;
        }

        unsafe {
            let mut pi: PERFORMANCE_INFORMATION = zeroed();
            pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
            if K32GetPerformanceInfo(&mut pi, pi.cb) != 0
                && pi.PhysicalTotal > 0
                && pi.PhysicalAvailable <= pi.PhysicalTotal
            {
                let ps = if pi.PageSize > 0 {
                    pi.PageSize as u64
                } else {
                    self.page_size
                };
                snap.has_performance = true;
                snap.total_bytes = (pi.PhysicalTotal as u64).saturating_mul(ps);
                snap.available_bytes = (pi.PhysicalAvailable as u64).saturating_mul(ps);
                snap.system_cache_bytes = (pi.SystemCache as u64).saturating_mul(ps);
            } else {
                let mut status: MEMORYSTATUSEX = zeroed();
                status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
                if GlobalMemoryStatusEx(&mut status) != 0 {
                    snap.total_bytes = status.ullTotalPhys;
                    snap.available_bytes = status.ullAvailPhys;
                }
            }
        }

        snap
    }

    fn run_list_command(&self, command: u32, label: &str) -> StepOutcome {
        let Some(set_fn) = self.set else {
            return StepOutcome::Failed("NtSetSystemInformation unavailable".to_string());
        };
        let status = unsafe {
            set_fn(
                SYSTEM_MEMORY_LIST_INFORMATION_CLASS,
                &command,
                size_of::<u32>() as u32,
            )
        };
        if status >= 0 {
            StepOutcome::Applied(1)
        } else {
            let code = status as u32;
            if code == STATUS_PRIVILEGE_NOT_HELD {
                StepOutcome::PrivilegeMissing(format!(
                    "{label} skipped (missing required token privilege)."
                ))
            } else {
                StepOutcome::Failed(format!("{label} failed (NTSTATUS 0x{code:08X})."))
            }
        }
    }
}

#[cfg(windows)]
fn trim_selective_background_processes(extra_protected_lower: &HashSet<String>) -> StepOutcome {
    let self_pid = unsafe { GetCurrentProcessId() };
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return StepOutcome::Failed("Process snapshot unavailable for working-set trim.".into());
    }
    let _snap_guard = ScopedHandle(snap);

    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(snap, &mut entry) } == 0 {
        return StepOutcome::Failed("Process enumeration failed during working-set trim.".into());
    }

    let mut trimmed = 0usize;
    loop {
        let pid = entry.th32ProcessID;
        if pid > 4 && pid != self_pid {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_lower = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();

            let raw_handle = unsafe {
                OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid)
            };
            if !raw_handle.is_null() {
                let _proc_guard = ScopedHandle(raw_handle);
                let mut critical: BOOL = 0;
                let critical_ok = unsafe { IsProcessCritical(raw_handle, &mut critical) } != 0;
                // If we cannot verify whether a process is critical, err on the side of safety.
                let is_critical = !critical_ok || critical != 0;

                let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { zeroed() };
                counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                let ws_bytes = if unsafe {
                    K32GetProcessMemoryInfo(raw_handle, &mut counters, counters.cb)
                } != 0
                {
                    counters.WorkingSetSize as u64
                } else {
                    0
                };

                if should_trim_process(&exe_lower, ws_bytes, is_critical, extra_protected_lower)
                    && unsafe { K32EmptyWorkingSet(raw_handle) } != 0
                {
                    trimmed += 1;
                }
            }
        }

        if unsafe { Process32NextW(snap, &mut entry) } == 0 {
            break;
        }
    }

    if trimmed > 0 {
        StepOutcome::Applied(trimmed)
    } else {
        StepOutcome::NothingToDo
    }
}

#[cfg(windows)]
fn flush_system_file_cache() -> StepOutcome {
    let ok = unsafe { SetSystemFileCacheSize(usize::MAX, usize::MAX, 0) } != 0;
    if ok {
        StepOutcome::Applied(1)
    } else {
        let err = unsafe { GetLastError() };
        StepOutcome::Failed(format!(
            "System file-cache flush skipped (Win32 error {err})."
        ))
    }
}

/// Reads a live Windows memory snapshot (kernel page lists when privileged + performance info).
#[cfg(windows)]
pub fn read_live_memory_snapshot() -> MemorySnapshot {
    let _prof_priv = ScopedPrivilege::enable("SeProfileSingleProcessPrivilege");
    NtMemoryApi::resolve().read_snapshot(true)
}

#[cfg(not(windows))]
pub fn read_live_memory_snapshot() -> MemorySnapshot {
    MemorySnapshot::default()
}

/// Runs the unified smart pre-launch gaming RAM optimization, protecting any executables
/// listed in `protected_exes_lower` (such as the target game itself) in addition to core
/// OS, display, audio, GPU, anti-cheat, and core launcher processes.
pub fn optimize_ram_for_game<F>(
    protected_exes_lower: &HashSet<String>,
    on_progress: F,
) -> RamOptimizeResult
where
    F: FnMut(RamProgressEvent),
{
    #[cfg(not(windows))]
    {
        let _ = (protected_exes_lower, on_progress);
        return RamOptimizeResult {
            success: false,
            freed: 0,
            standby_cleared_mb: 0,
            free_zero_gained_mb: 0,
            trimmed_processes: 0,
            used_system_working_set_trim: false,
            warnings: Vec::new(),
            error: Some("RAM optimization is only supported on Windows".to_string()),
        };
    }

    #[cfg(windows)]
    {
        // Prevent overlapping RAM cleanups if triggered concurrently.
        let mutex_name = to_wide_null("Local\\GameOptima.RamCleanup");
        let raw_mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
        if raw_mutex.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            if !raw_mutex.is_null() {
                unsafe {
                    CloseHandle(raw_mutex);
                }
            }
            return RamOptimizeResult {
                success: true,
                freed: 0,
                standby_cleared_mb: 0,
                free_zero_gained_mb: 0,
                trimmed_processes: 0,
                used_system_working_set_trim: false,
                warnings: vec!["RAM optimization is already running.".to_string()],
                error: None,
            };
        }
        let _mutex_guard = ScopedHandle(raw_mutex);

        // Acquire required privileges only for the duration of this cleanup pass.
        let _priv_profile = ScopedPrivilege::enable("SeProfileSingleProcessPrivilege");
        let _priv_quota = ScopedPrivilege::enable("SeIncreaseQuotaPrivilege");
        let _priv_debug = ScopedPrivilege::enable("SeDebugPrivilege");

        let api = NtMemoryApi::resolve();
        run_cleanup_pipeline(
            |include_perf| api.read_snapshot(include_perf),
            |step| match step {
                CleanupStep::SelectiveBackgroundTrim => {
                    trim_selective_background_processes(protected_exes_lower)
                }
                CleanupStep::FileCacheFlush => {
                    if !_priv_quota.enabled {
                        StepOutcome::PrivilegeMissing(
                            "System file-cache flush skipped (SeIncreaseQuotaPrivilege unavailable)."
                                .into(),
                        )
                    } else {
                        flush_system_file_cache()
                    }
                }
                CleanupStep::SystemWorkingSetTrim => {
                    api.run_list_command(MEMORY_EMPTY_WORKING_SETS, "System working set trim")
                }
                CleanupStep::ModifiedListFlush => {
                    api.run_list_command(MEMORY_FLUSH_MODIFIED_LIST, "Modified page list flush")
                }
                CleanupStep::StandbyListPurge => {
                    api.run_list_command(MEMORY_PURGE_STANDBY_LIST, "Standby list purge")
                }
                CleanupStep::LowPriorityStandbyPurge => api.run_list_command(
                    MEMORY_PURGE_LOW_PRIORITY_STANDBY_LIST,
                    "Priority 0 standby list purge",
                ),
                CleanupStep::SelfTrim => {
                    trim_app_memory();
                    StepOutcome::Applied(1)
                }
            },
            thread::sleep,
            on_progress,
        )
    }
}

/// Convenience wrapper without game-specific protected executable names.
pub fn optimize_ram<F>(on_progress: F) -> RamOptimizeResult
where
    F: FnMut(RamProgressEvent),
{
    let empty = HashSet::new();
    optimize_ram_for_game(&empty, on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn protected_process_filter_protects_critical_and_realtime_gaming_subsystems() {
        let mut game_exes = HashSet::new();
        game_exes.insert("overwatch.exe".to_string());

        // Core OS / display / audio / GPU / anti-cheat / core launchers stay protected
        assert!(!should_trim_process("dwm.exe", 200 * MIB, false, &game_exes));
        assert!(!should_trim_process("audiodg.exe", 64 * MIB, false, &game_exes));
        assert!(!should_trim_process("steam.exe", 120 * MIB, false, &game_exes));
        assert!(!should_trim_process("vgc.exe", 100 * MIB, false, &game_exes));
        assert!(!should_trim_process("nvcontainer.exe", 100 * MIB, false, &game_exes));
        assert!(!should_trim_process("overwatch.exe", 4000 * MIB, false, &game_exes));
        assert!(!should_trim_process("anything.exe", 500 * MIB, true, &game_exes));
        assert!(!should_trim_process("tinyhelper.exe", 4 * MIB, false, &game_exes));

        // Healthy explorer stays protected; bloated explorer (>300 MiB) is trimmed
        assert!(!should_trim_process("explorer.exe", 110 * MIB, false, &game_exes));
        assert!(should_trim_process("explorer.exe", 420 * MIB, false, &game_exes));

        // Heavy background apps & Chromium webhelpers ARE trimmed
        assert!(should_trim_process("chrome.exe", 512 * MIB, false, &game_exes));
        assert!(should_trim_process("discord.exe", 350 * MIB, false, &game_exes));
        assert!(should_trim_process("steamwebhelper.exe", 600 * MIB, false, &game_exes));
        assert!(should_trim_process("code.exe", 900 * MIB, false, &game_exes));
    }

    #[test]
    fn healthy_ram_pipeline_runs_in_correct_kernel_order_without_system_ws_stutter() {
        let steps_log = RefCell::new(Vec::<CleanupStep>::new());
        let snapshots = RefCell::new(vec![
            // before
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 32 * GIB,
                available_bytes: 16 * GIB,
                free_zero_bytes: 2 * GIB,
                standby_bytes: 14 * GIB,
                modified_bytes: 400 * MIB,
                system_cache_bytes: GIB,
            },
            // mid_perf (healthy headroom -> skip SystemWorkingSetTrim!)
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 32 * GIB,
                available_bytes: 19 * GIB,
                free_zero_bytes: 2 * GIB,
                standby_bytes: 17 * GIB,
                modified_bytes: 600 * MIB,
                system_cache_bytes: 200 * MIB,
            },
            // before modified flush
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 2 * GIB,
                standby_bytes: 17 * GIB,
                modified_bytes: 600 * MIB,
                system_cache_bytes: 0,
            },
            // writeback poll 1 -> drained below 8 MiB!
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 2 * GIB,
                standby_bytes: 17 * GIB + 595 * MIB,
                modified_bytes: 5 * MIB,
                system_cache_bytes: 0,
            },
            // late-writeback check after standby purge -> low modified, no 2nd pass
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 19 * GIB,
                standby_bytes: 50 * MIB,
                modified_bytes: 5 * MIB,
                system_cache_bytes: 0,
            },
            // final after
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 32 * GIB,
                available_bytes: 19 * GIB + 512 * MIB,
                free_zero_bytes: 19 * GIB + 462 * MIB,
                standby_bytes: 50 * MIB,
                modified_bytes: 5 * MIB,
                system_cache_bytes: 180 * MIB,
            },
        ]);

        let result = run_cleanup_pipeline(
            |_| snapshots.borrow_mut().remove(0),
            |step| {
                steps_log.borrow_mut().push(step);
                match step {
                    CleanupStep::SelectiveBackgroundTrim => StepOutcome::Applied(18),
                    _ => StepOutcome::Applied(1),
                }
            },
            |_| {},
            |_| {},
        );

        assert!(result.success);
        assert_eq!(result.trimmed_processes, 18);
        assert!(!result.used_system_working_set_trim);
        assert_eq!(result.freed, 3584); // 3.5 GiB newly available
        assert_eq!(result.standby_cleared_mb, 14 * 1024 - 50);
        assert_eq!(
            *steps_log.borrow(),
            vec![
                CleanupStep::SelectiveBackgroundTrim,
                CleanupStep::FileCacheFlush,
                CleanupStep::ModifiedListFlush,
                CleanupStep::StandbyListPurge,
                CleanupStep::SelfTrim,
            ]
        );
    }

    #[test]
    fn high_memory_pressure_auto_escalates_and_catches_late_writeback() {
        let steps_log = RefCell::new(Vec::<CleanupStep>::new());
        let snapshots = RefCell::new(vec![
            // before: cramped 16 GiB PC with only 2 GiB available
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 16 * GIB,
                available_bytes: 2 * GIB,
                free_zero_bytes: 100 * MIB,
                standby_bytes: 1948 * MIB,
                modified_bytes: 500 * MIB,
                system_cache_bytes: 800 * MIB,
            },
            // mid_perf: still < 4 GiB available -> MUST engage SystemWorkingSetTrim
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 16 * GIB,
                available_bytes: 3 * GIB,
                free_zero_bytes: 100 * MIB,
                standby_bytes: 2972 * MIB,
                modified_bytes: 600 * MIB,
                system_cache_bytes: 100 * MIB,
            },
            // before modified flush
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 100 * MIB,
                standby_bytes: 4 * GIB,
                modified_bytes: 600 * MIB,
                system_cache_bytes: 0,
            },
            // writeback poll 1 -> steady check (598 MiB, drop < 8 MiB)
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 100 * MIB,
                standby_bytes: 4 * GIB,
                modified_bytes: 598 * MIB,
                system_cache_bytes: 0,
            },
            // writeback poll 2 -> steady_ticks == 2 -> breaks out
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 100 * MIB,
                standby_bytes: 4 * GIB,
                modified_bytes: 596 * MIB,
                system_cache_bytes: 0,
            },
            // late-writeback first check after 1st standby purge: 200 MiB still modified
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 4 * GIB,
                standby_bytes: 40 * MIB,
                modified_bytes: 200 * MIB,
                system_cache_bytes: 0,
            },
            // late-writeback later check: 150 MiB transferred Modified -> Standby -> triggers 2nd purge
            MemorySnapshot {
                has_lists: true,
                has_performance: false,
                total_bytes: 0,
                available_bytes: 0,
                free_zero_bytes: 4 * GIB,
                standby_bytes: 190 * MIB,
                modified_bytes: 50 * MIB,
                system_cache_bytes: 0,
            },
            // final after
            MemorySnapshot {
                has_lists: true,
                has_performance: true,
                total_bytes: 16 * GIB,
                available_bytes: 6 * GIB,
                free_zero_bytes: 6 * GIB - 30 * MIB,
                standby_bytes: 30 * MIB,
                modified_bytes: 20 * MIB,
                system_cache_bytes: 100 * MIB,
            },
        ]);

        let result = run_cleanup_pipeline(
            |_| snapshots.borrow_mut().remove(0),
            |step| {
                steps_log.borrow_mut().push(step);
                StepOutcome::Applied(if step == CleanupStep::SelectiveBackgroundTrim {
                    12
                } else {
                    1
                })
            },
            |_| {},
            |_| {},
        );

        assert!(result.success);
        assert!(result.used_system_working_set_trim);
        assert_eq!(result.freed, 4096);
        assert_eq!(
            *steps_log.borrow(),
            vec![
                CleanupStep::SelectiveBackgroundTrim,
                CleanupStep::FileCacheFlush,
                CleanupStep::SystemWorkingSetTrim,
                CleanupStep::ModifiedListFlush,
                CleanupStep::StandbyListPurge,
                CleanupStep::StandbyListPurge,
                CleanupStep::SelfTrim,
            ]
        );
    }

    #[test]
    fn skips_modified_and_standby_when_already_clean() {
        let steps_log = RefCell::new(Vec::<CleanupStep>::new());
        let clean = MemorySnapshot {
            has_lists: true,
            has_performance: true,
            total_bytes: 32 * GIB,
            available_bytes: 24 * GIB,
            free_zero_bytes: 24 * GIB - 20 * MIB,
            standby_bytes: 20 * MIB,
            modified_bytes: 2 * MIB,
            system_cache_bytes: 100 * MIB,
        };

        let result = run_cleanup_pipeline(
            |_| clean,
            |step| {
                steps_log.borrow_mut().push(step);
                StepOutcome::NothingToDo
            },
            |_| {},
            |_| {},
        );

        assert!(result.success);
        assert_eq!(result.freed, 0);
        assert_eq!(
            *steps_log.borrow(),
            vec![
                CleanupStep::SelectiveBackgroundTrim,
                CleanupStep::FileCacheFlush,
                CleanupStep::SelfTrim,
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_memory_snapshot_and_abi_sizes_are_valid() {
        // Verify exact Windows x64/x86 SYSTEM_MEMORY_LIST_INFORMATION ABI offsets
        assert_eq!(
            offset_of!(SystemMemoryListInformation, page_count_by_priority),
            5 * size_of::<usize>()
        );
        assert_eq!(
            offset_of!(SystemMemoryListInformation, repurposed_pages_by_priority),
            13 * size_of::<usize>()
        );
        assert_eq!(
            size_of::<SystemMemoryListInformation>(),
            22 * size_of::<usize>()
        );

        let snap = read_live_memory_snapshot();
        assert!(snap.total_bytes >= 512 * MIB);
        assert!(snap.available_bytes > 0);
        assert!(snap.available_bytes <= snap.total_bytes);
    }
}
