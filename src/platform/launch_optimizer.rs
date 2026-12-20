//! Process-level launch options: CPU Core Optimization, High CPU Priority
//! (with Windows 11 EcoQoS power-throttling opt-out), High GPU Priority
//! via the WDDM DirectX Graphics Kernel (`D3DKMTSetProcessSchedulingPriorityClass`),
//! and High I/O Priority via `NtSetInformationProcess(ProcessIoPriority)` +
//! `SetProcessInformation(ProcessMemoryPriority)`.

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::mem::{size_of, transmute, zeroed};
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_SUCCESS, HANDLE, LUID,
};
#[cfg(windows)]
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, GetProcessInformation, OpenProcess, OpenProcessToken,
    ProcessMemoryPriority, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    HIGH_PRIORITY_CLASS, MEMORY_PRIORITY_NORMAL, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
};

use crate::models::game::GameSettings;
use crate::platform::cpu_optimizer::{
    apply_cpu_core_optimization, summarize_cpu_core_optimization,
};

#[cfg(windows)]
const D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL: i32 = 3;
#[cfg(windows)]
const D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH: i32 = 4;

/// Windows NT `PROCESSINFOCLASS::ProcessIoPriority` (33 / 0x21).
#[cfg(windows)]
const PROCESS_INFO_CLASS_IO_PRIORITY: u32 = 33;
/// `IO_PRIORITY_HINT` enum values (`wdm.h`).
#[cfg(windows)]
const IO_PRIORITY_VERY_LOW: u32 = 0;
#[cfg(windows)]
const IO_PRIORITY_LOW: u32 = 1;
#[cfg(windows)]
const IO_PRIORITY_NORMAL: u32 = 2;
#[cfg(windows)]
const IO_PRIORITY_HIGH: u32 = 3;

#[cfg(windows)]
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
#[cfg(windows)]
const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;
#[cfg(windows)]
const STATUS_PRIVILEGE_NOT_HELD: u32 = 0xC000_0061;
#[cfg(windows)]
const STATUS_PROCESS_IS_TERMINATING: u32 = 0xC000_010A;

#[cfg(windows)]
#[repr(C)]
struct MemoryPriorityInformation {
    memory_priority: u32,
}

#[derive(Clone, Debug)]
pub struct OptionReport {
    pub option: &'static str,
    pub success: bool,
    /// True when the target process has not yet initialized the required subsystem
    /// (for example, DirectX/Vulkan graphics device not yet created -> `0xC000000D`),
    /// so the watcher should quietly retry without logging a premature failure.
    pub deferred: bool,
    /// True when Windows or a kernel anti-cheat explicitly denied write access
    /// (`ERROR_ACCESS_DENIED` / `STATUS_ACCESS_DENIED`), so the watcher should bound retries.
    pub access_denied: bool,
    pub message: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct LaunchOptionsResult {
    pub success: bool,
    pub reports: Vec<OptionReport>,
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// RAII privilege guard enabling a Windows token privilege only while applying
/// launch options and restoring its previous state on drop.
#[cfg(windows)]
struct ScopedPrivilege {
    token: HANDLE,
    previous: TOKEN_PRIVILEGES,
    enabled: bool,
}

#[cfg(windows)]
impl ScopedPrivilege {
    fn enable(name: &str) -> Self {
        let mut guard = Self {
            token: std::ptr::null_mut(),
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
            guard.token = raw_token;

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
        if !self.token.is_null() {
            if self.enabled && self.previous.PrivilegeCount > 0 {
                unsafe {
                    let _ = AdjustTokenPrivileges(
                        self.token,
                        0,
                        &self.previous,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                }
            }
            unsafe {
                CloseHandle(self.token);
            }
        }
    }
}

#[cfg(windows)]
type D3dkmtSetPriorityFn = unsafe extern "system" fn(HANDLE, i32) -> i32;
#[cfg(windows)]
type D3dkmtGetPriorityFn = unsafe extern "system" fn(HANDLE, *mut i32) -> i32;

#[cfg(windows)]
struct D3dkmtApi {
    set_priority: Option<D3dkmtSetPriorityFn>,
    get_priority: Option<D3dkmtGetPriorityFn>,
}

#[cfg(windows)]
fn d3dkmt_api() -> &'static D3dkmtApi {
    static API: OnceLock<D3dkmtApi> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let gdi_w = to_wide_null("gdi32.dll");
        let mut hmod = GetModuleHandleW(gdi_w.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(gdi_w.as_ptr());
        }
        if hmod.is_null() {
            return D3dkmtApi {
                set_priority: None,
                get_priority: None,
            };
        }
        let set_priority =
            GetProcAddress(hmod, c"D3DKMTSetProcessSchedulingPriorityClass".as_ptr().cast())
                .map(|p| transmute::<_, D3dkmtSetPriorityFn>(p));
        let get_priority =
            GetProcAddress(hmod, c"D3DKMTGetProcessSchedulingPriorityClass".as_ptr().cast())
                .map(|p| transmute::<_, D3dkmtGetPriorityFn>(p));
        D3dkmtApi {
            set_priority,
            get_priority,
        }
    })
}

#[cfg(windows)]
type NtSetInformationProcessFn = unsafe extern "system" fn(HANDLE, u32, *const c_void, u32) -> i32;
#[cfg(windows)]
type NtQueryInformationProcessFn =
    unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;

#[cfg(windows)]
struct NtdllProcessApi {
    set_info: Option<NtSetInformationProcessFn>,
    query_info: Option<NtQueryInformationProcessFn>,
}

#[cfg(windows)]
fn ntdll_process_api() -> &'static NtdllProcessApi {
    static API: OnceLock<NtdllProcessApi> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let ntdll_w = to_wide_null("ntdll.dll");
        let mut hmod = GetModuleHandleW(ntdll_w.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(ntdll_w.as_ptr());
        }
        if hmod.is_null() {
            return NtdllProcessApi {
                set_info: None,
                query_info: None,
            };
        }
        let set_info = GetProcAddress(hmod, c"NtSetInformationProcess".as_ptr().cast())
            .map(|p| transmute::<_, NtSetInformationProcessFn>(p));
        let query_info = GetProcAddress(hmod, c"NtQueryInformationProcess".as_ptr().cast())
            .map(|p| transmute::<_, NtQueryInformationProcessFn>(p));
        NtdllProcessApi {
            set_info,
            query_info,
        }
    })
}

#[cfg(windows)]
fn query_process_io_priority(handle: HANDLE) -> Option<u32> {
    let query_fn = ntdll_process_api().query_info?;
    let mut prio: u32 = 0;
    let mut ret_len: u32 = 0;
    let status = unsafe {
        query_fn(
            handle,
            PROCESS_INFO_CLASS_IO_PRIORITY,
            (&mut prio as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
    };
    if status == 0 {
        Some(prio)
    } else {
        None
    }
}

#[cfg(windows)]
fn set_process_io_priority(handle: HANDLE, io_prio: u32) -> Result<(), i32> {
    let Some(set_fn) = ntdll_process_api().set_info else {
        return Err(-1);
    };
    let status = unsafe {
        set_fn(
            handle,
            PROCESS_INFO_CLASS_IO_PRIORITY,
            (&io_prio as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(status)
    }
}

/// Ensures the target process has full normal memory page priority (`5`), so
/// Windows keeps its loaded game assets/textures at top standby priority.
#[cfg(windows)]
fn ensure_normal_memory_priority(handle: HANDLE) -> bool {
    unsafe {
        let mut current = MemoryPriorityInformation { memory_priority: 0 };
        if GetProcessInformation(
            handle,
            ProcessMemoryPriority,
            (&mut current as *mut MemoryPriorityInformation).cast(),
            size_of::<MemoryPriorityInformation>() as u32,
        ) != 0
            && current.memory_priority >= MEMORY_PRIORITY_NORMAL
        {
            return true;
        }

        let desired = MemoryPriorityInformation {
            memory_priority: MEMORY_PRIORITY_NORMAL,
        };
        if SetProcessInformation(
            handle,
            ProcessMemoryPriority,
            (&desired as *const MemoryPriorityInformation).cast(),
            size_of::<MemoryPriorityInformation>() as u32,
        ) == 0
        {
            return false;
        }

        let mut verified = MemoryPriorityInformation { memory_priority: 0 };
        if GetProcessInformation(
            handle,
            ProcessMemoryPriority,
            (&mut verified as *mut MemoryPriorityInformation).cast(),
            size_of::<MemoryPriorityInformation>() as u32,
        ) != 0
        {
            return verified.memory_priority >= MEMORY_PRIORITY_NORMAL;
        }
        true
    }
}

#[cfg(windows)]
fn io_priority_label(prio: u32) -> &'static str {
    match prio {
        IO_PRIORITY_VERY_LOW => "Very Low",
        IO_PRIORITY_LOW => "Low",
        IO_PRIORITY_NORMAL => "Normal",
        IO_PRIORITY_HIGH => "High",
        4 => "Critical",
        _ => "Unknown",
    }
}

#[cfg(windows)]
fn format_io_ntstatus_reason(status_i32: i32) -> (bool, String) {
    let code = status_i32 as u32;
    match code {
        STATUS_ACCESS_DENIED => (
            true,
            format!(
                "Access denied (NTSTATUS 0x{code:08X}) — blocked by game anti-cheat or process protection."
            ),
        ),
        STATUS_PRIVILEGE_NOT_HELD => (
            true,
            format!(
                "Missing SeIncreaseBasePriorityPrivilege (NTSTATUS 0x{code:08X} — run as Administrator)."
            ),
        ),
        STATUS_PROCESS_IS_TERMINATING => (
            false,
            format!("Target process is already exiting (NTSTATUS 0x{code:08X})."),
        ),
        _ => (
            false,
            format!("NtSetInformationProcess(ProcessIoPriority) failed (NTSTATUS 0x{code:08X})."),
        ),
    }
}

/// Best-effort Windows 10/11 EcoQoS & timer-resolution throttling opt-out so
/// Windows never throttles a High-CPU-Priority game into Efficiency Mode.
#[cfg(windows)]
fn disable_power_throttling(handle: HANDLE) -> bool {
    unsafe {
        let full_mask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
        let state_full = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: full_mask,
            StateMask: 0,
        };
        if SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            (&state_full as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) != 0
        {
            return true;
        }

        // Fallback for older Windows 10 builds that only recognize EXECUTION_SPEED.
        let state_exec = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            (&state_exec as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        ) != 0
    }
}

#[cfg(windows)]
fn priority_class_label(cls: u32) -> &'static str {
    match cls {
        0x0000_0040 => "Idle",
        0x0000_4000 => "Below Normal",
        0x0000_0020 => "Normal",
        0x0000_8000 => "Above Normal",
        0x0000_0080 => "High",
        0x0000_0100 => "Realtime",
        _ => "Unknown",
    }
}

#[cfg(windows)]
fn format_ntstatus_reason(status_i32: i32) -> (bool, bool, String) {
    let code = status_i32 as u32;
    match code {
        STATUS_INVALID_PARAMETER => (
            true,
            false,
            format!(
                "Waiting for game graphics device to initialize (NTSTATUS 0x{code:08X})."
            ),
        ),
        STATUS_ACCESS_DENIED => (
            false,
            true,
            format!(
                "Access denied (NTSTATUS 0x{code:08X}) — blocked by game anti-cheat or process protection."
            ),
        ),
        STATUS_PRIVILEGE_NOT_HELD => (
            false,
            true,
            format!(
                "Missing scheduling privilege (NTSTATUS 0x{code:08X} — run as Administrator)."
            ),
        ),
        _ => (
            false,
            false,
            format!("D3DKMTSetProcessSchedulingPriorityClass failed (NTSTATUS 0x{code:08X})."),
        ),
    }
}

#[cfg(windows)]
fn apply_high_cpu_priority_with_handle(handle: HANDLE) -> OptionReport {
    unsafe {
        let already_high = GetPriorityClass(handle) == HIGH_PRIORITY_CLASS;
        if !already_high && SetPriorityClass(handle, HIGH_PRIORITY_CLASS) == 0 {
            let err = GetLastError();
            let denied = err == ERROR_ACCESS_DENIED;
            let reason = if denied {
                "Access denied (error 5) — blocked by game anti-cheat or process protection."
                    .to_string()
            } else {
                format!("SetPriorityClass failed with error {err}.")
            };
            return OptionReport {
                option: "highPriority",
                success: false,
                deferred: false,
                access_denied: denied,
                message: None,
                reason: Some(reason),
            };
        }

        let verified = GetPriorityClass(handle);
        if verified != 0 && verified != HIGH_PRIORITY_CLASS {
            return OptionReport {
                option: "highPriority",
                success: false,
                deferred: false,
                access_denied: false,
                message: None,
                reason: Some(format!(
                    "Windows kept CPU priority at {} (0x{verified:X}) instead of High.",
                    priority_class_label(verified)
                )),
            };
        }

        let eco_disabled = disable_power_throttling(handle);
        let msg = if eco_disabled {
            "High CPU Priority applied (High + Power Throttling disabled).".to_string()
        } else {
            "High CPU Priority applied (High).".to_string()
        };

        OptionReport {
            option: "highPriority",
            success: true,
            deferred: false,
            access_denied: false,
            message: Some(msg),
            reason: None,
        }
    }
}

#[cfg(windows)]
fn apply_high_gpu_priority_with_handle(handle: HANDLE) -> OptionReport {
    let api = d3dkmt_api();
    let Some(set_fn) = api.set_priority else {
        return OptionReport {
            option: "gpuPriority",
            success: false,
            deferred: false,
            access_denied: false,
            message: None,
            reason: Some("D3DKMTSetProcessSchedulingPriorityClass is not available.".to_string()),
        };
    };

    unsafe {
        // Check if already at High (>= 4) to avoid unnecessary kernel calls during reapply ticks
        if let Some(get_fn) = api.get_priority {
            let mut current: i32 = -1;
            if get_fn(handle, &mut current) == 0 && current >= D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH {
                return OptionReport {
                    option: "gpuPriority",
                    success: true,
                    deferred: false,
                    access_denied: false,
                    message: Some("High GPU Priority verified (WDDM High).".to_string()),
                    reason: None,
                };
            }
        }

        let status = set_fn(handle, D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH);
        if status == 0 {
            if let Some(get_fn) = api.get_priority {
                let mut verified: i32 = -1;
                if get_fn(handle, &mut verified) == 0
                    && verified < D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH
                {
                    return OptionReport {
                        option: "gpuPriority",
                        success: false,
                        deferred: false,
                        access_denied: false,
                        message: None,
                        reason: Some(format!(
                            "WDDM GPU priority remained at class {verified} instead of High (4)."
                        )),
                    };
                }
            }
            return OptionReport {
                option: "gpuPriority",
                success: true,
                deferred: false,
                access_denied: false,
                message: Some("High GPU Priority applied (WDDM High).".to_string()),
                reason: None,
            };
        }

        // If HIGH was denied strictly for missing privilege, try ABOVE_NORMAL (3) as a safe fallback
        if (status as u32) == STATUS_PRIVILEGE_NOT_HELD
            && set_fn(handle, D3DKMT_SCHEDULINGPRIORITYCLASS_ABOVE_NORMAL) == 0
        {
            return OptionReport {
                option: "gpuPriority",
                success: true,
                deferred: false,
                access_denied: false,
                message: Some(
                    "GPU Priority applied (WDDM Above Normal — High requires elevation)."
                        .to_string(),
                ),
                reason: None,
            };
        }

        let (deferred, access_denied, reason) = format_ntstatus_reason(status);
        OptionReport {
            option: "gpuPriority",
            success: false,
            deferred,
            access_denied,
            message: None,
            reason: Some(reason),
        }
    }
}

#[cfg(windows)]
fn apply_high_io_priority_with_handle(handle: HANDLE) -> OptionReport {
    if ntdll_process_api().set_info.is_none() {
        return OptionReport {
            option: "ioPriority",
            success: false,
            deferred: false,
            access_denied: false,
            message: None,
            reason: Some("NtSetInformationProcess is not available in ntdll.dll.".to_string()),
        };
    }

    let page_prio_ok = ensure_normal_memory_priority(handle);
    let current = query_process_io_priority(handle);

    if let Some(cur) = current
        && cur >= IO_PRIORITY_HIGH
    {
        let msg = if page_prio_ok {
            "High I/O Priority verified (High + Page Priority 5).".to_string()
        } else {
            "High I/O Priority verified (High).".to_string()
        };
        return OptionReport {
            option: "ioPriority",
            success: true,
            deferred: false,
            access_denied: false,
            message: Some(msg),
            reason: None,
        };
    }

    match set_process_io_priority(handle, IO_PRIORITY_HIGH) {
        Ok(()) => {
            if let Some(verified) = query_process_io_priority(handle)
                && verified < IO_PRIORITY_HIGH
            {
                return OptionReport {
                    option: "ioPriority",
                    success: false,
                    deferred: false,
                    access_denied: false,
                    message: None,
                    reason: Some(format!(
                        "Windows kept I/O priority at {} ({verified}) instead of High (3).",
                        io_priority_label(verified)
                    )),
                };
            }

            let msg = if page_prio_ok {
                "High I/O Priority applied (High + Page Priority 5).".to_string()
            } else {
                "High I/O Priority applied (High).".to_string()
            };
            OptionReport {
                option: "ioPriority",
                success: true,
                deferred: false,
                access_denied: false,
                message: Some(msg),
                reason: None,
            }
        }
        Err(status) => {
            // If process was previously throttled below Normal and High was denied for privilege,
            // restore Normal (2) best-effort, while still honestly reporting High failed.
            if (status as u32) == STATUS_PRIVILEGE_NOT_HELD
                && matches!(current, Some(cur) if cur < IO_PRIORITY_NORMAL)
            {
                let _ = set_process_io_priority(handle, IO_PRIORITY_NORMAL);
            }
            let (access_denied, reason) = format_io_ntstatus_reason(status);
            OptionReport {
                option: "ioPriority",
                success: false,
                deferred: false,
                access_denied,
                message: None,
                reason: Some(reason),
            }
        }
    }
}

pub fn apply_high_cpu_priority(pid: u32) -> OptionReport {
    #[cfg(not(windows))]
    {
        let _ = pid;
        return OptionReport {
            option: "highPriority",
            success: false,
            deferred: false,
            access_denied: false,
            message: None,
            reason: Some("Launch Options are only supported on Windows.".to_string()),
        };
    }

    #[cfg(windows)]
    {
        let _priv_debug = ScopedPrivilege::enable("SeDebugPrivilege");
        let _priv_prio = ScopedPrivilege::enable("SeIncreaseBasePriorityPrivilege");

        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
                0,
                pid,
            )
        };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            let denied = err == ERROR_ACCESS_DENIED;
            return OptionReport {
                option: "highPriority",
                success: false,
                deferred: false,
                access_denied: denied,
                message: None,
                reason: Some(if denied {
                    "OpenProcess access denied (error 5) — blocked by game anti-cheat or process protection."
                        .to_string()
                } else {
                    format!("OpenProcess failed with error {err}.")
                }),
            };
        }

        let report = apply_high_cpu_priority_with_handle(handle);
        unsafe {
            CloseHandle(handle);
        }
        report
    }
}

pub fn apply_high_gpu_priority(pid: u32) -> OptionReport {
    #[cfg(not(windows))]
    {
        let _ = pid;
        return OptionReport {
            option: "gpuPriority",
            success: false,
            deferred: false,
            access_denied: false,
            message: None,
            reason: Some("Launch Options are only supported on Windows.".to_string()),
        };
    }

    #[cfg(windows)]
    {
        let _priv_debug = ScopedPrivilege::enable("SeDebugPrivilege");
        let _priv_prio = ScopedPrivilege::enable("SeIncreaseBasePriorityPrivilege");

        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
                0,
                pid,
            )
        };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            let denied = err == ERROR_ACCESS_DENIED;
            return OptionReport {
                option: "gpuPriority",
                success: false,
                deferred: false,
                access_denied: denied,
                message: None,
                reason: Some(if denied {
                    "OpenProcess access denied (error 5) — blocked by game anti-cheat or process protection."
                        .to_string()
                } else {
                    format!("OpenProcess failed with error {err}.")
                }),
            };
        }

        let report = apply_high_gpu_priority_with_handle(handle);
        unsafe {
            CloseHandle(handle);
        }
        report
    }
}

pub fn apply_high_io_priority(pid: u32) -> OptionReport {
    #[cfg(not(windows))]
    {
        let _ = pid;
        return OptionReport {
            option: "ioPriority",
            success: false,
            deferred: false,
            access_denied: false,
            message: None,
            reason: Some("Launch Options are only supported on Windows.".to_string()),
        };
    }

    #[cfg(windows)]
    {
        let _priv_debug = ScopedPrivilege::enable("SeDebugPrivilege");
        let _priv_prio = ScopedPrivilege::enable("SeIncreaseBasePriorityPrivilege");

        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
                0,
                pid,
            )
        };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            let denied = err == ERROR_ACCESS_DENIED;
            return OptionReport {
                option: "ioPriority",
                success: false,
                deferred: false,
                access_denied: denied,
                message: None,
                reason: Some(if denied {
                    "OpenProcess access denied (error 5) — blocked by game anti-cheat or process protection."
                        .to_string()
                } else {
                    format!("OpenProcess failed with error {err}.")
                }),
            };
        }

        let report = apply_high_io_priority_with_handle(handle);
        unsafe {
            CloseHandle(handle);
        }
        report
    }
}

pub fn apply_launch_options_to_process(pid: u32, settings: &GameSettings) -> LaunchOptionsResult {
    let mut reports = Vec::new();

    #[cfg(windows)]
    let _priv_debug = ScopedPrivilege::enable("SeDebugPrivilege");
    #[cfg(windows)]
    let _priv_prio = ScopedPrivilege::enable("SeIncreaseBasePriorityPrivilege");

    if settings.cpu_core_optimization {
        let res = apply_cpu_core_optimization(pid);
        let denied = !res.success
            && res
                .reason
                .as_deref()
                .map(|r| r.contains("error 5") || r.contains("denied"))
                .unwrap_or(false);
        let msg = if res.success {
            Some(summarize_cpu_core_optimization(&res))
        } else {
            None
        };
        reports.push(OptionReport {
            option: "cpuCoreOptimization",
            success: res.success,
            deferred: false,
            access_denied: denied,
            message: msg,
            reason: res.reason,
        });
    }

    if settings.high_priority || settings.gpu_priority || settings.io_priority {
        #[cfg(windows)]
        {
            // Reuse a single process handle for CPU, GPU, and I/O priority updates.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
                    0,
                    pid,
                )
            };
            if handle.is_null() {
                let err = unsafe { GetLastError() };
                let denied = err == ERROR_ACCESS_DENIED;
                let reason = if denied {
                    "OpenProcess access denied (error 5) — blocked by game anti-cheat or process protection."
                        .to_string()
                } else {
                    format!("OpenProcess failed with error {err}.")
                };
                if settings.high_priority {
                    reports.push(OptionReport {
                        option: "highPriority",
                        success: false,
                        deferred: false,
                        access_denied: denied,
                        message: None,
                        reason: Some(reason.clone()),
                    });
                }
                if settings.gpu_priority {
                    reports.push(OptionReport {
                        option: "gpuPriority",
                        success: false,
                        deferred: false,
                        access_denied: denied,
                        message: None,
                        reason: Some(reason.clone()),
                    });
                }
                if settings.io_priority {
                    reports.push(OptionReport {
                        option: "ioPriority",
                        success: false,
                        deferred: false,
                        access_denied: denied,
                        message: None,
                        reason: Some(reason),
                    });
                }
            } else {
                if settings.high_priority {
                    reports.push(apply_high_cpu_priority_with_handle(handle));
                }
                if settings.gpu_priority {
                    reports.push(apply_high_gpu_priority_with_handle(handle));
                }
                if settings.io_priority {
                    reports.push(apply_high_io_priority_with_handle(handle));
                }
                unsafe {
                    CloseHandle(handle);
                }
            }
        }

        #[cfg(not(windows))]
        {
            if settings.high_priority {
                reports.push(apply_high_cpu_priority(pid));
            }
            if settings.gpu_priority {
                reports.push(apply_high_gpu_priority(pid));
            }
            if settings.io_priority {
                reports.push(apply_high_io_priority(pid));
            }
        }
    }

    let success = reports.iter().all(|r| r.success);
    LaunchOptionsResult { success, reports }
}

pub fn summarize_launch_options_result(result: &LaunchOptionsResult) -> String {
    if result.reports.is_empty() {
        return "No Launch Options were applied.".to_string();
    }
    let mut parts = Vec::new();
    for r in &result.reports {
        if r.success {
            parts.push(
                r.message
                    .clone()
                    .unwrap_or_else(|| format!("{} applied.", r.option)),
            );
        }
    }
    for r in &result.reports {
        if !r.success {
            let verb = if r.deferred { "pending" } else { "failed" };
            parts.push(format!(
                "{} {verb}: {}",
                r.option,
                r.reason.as_deref().unwrap_or("unknown error")
            ));
        }
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn ntstatus_classification_distinguishes_deferred_init_and_access_denied() {
        let (def, denied, msg) = format_ntstatus_reason(STATUS_INVALID_PARAMETER as i32);
        assert!(def);
        assert!(!denied);
        assert!(msg.contains("0xC000000D"));

        let (def2, denied2, msg2) = format_ntstatus_reason(STATUS_ACCESS_DENIED as i32);
        assert!(!def2);
        assert!(denied2);
        assert!(msg2.contains("0xC0000022"));

        let (io_denied_priv, io_msg_priv) =
            format_io_ntstatus_reason(STATUS_PRIVILEGE_NOT_HELD as i32);
        assert!(io_denied_priv);
        assert!(io_msg_priv.contains("SeIncreaseBasePriorityPrivilege"));

        let (io_denied_term, io_msg_term) =
            format_io_ntstatus_reason(STATUS_PROCESS_IS_TERMINATING as i32);
        assert!(!io_denied_term);
        assert!(io_msg_term.contains("0xC000010A"));
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_child_process_receives_verified_io_and_memory_priority_abi() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, MEMORY_PRIORITY_BELOW_NORMAL};

        assert_eq!(size_of::<MemoryPriorityInformation>(), 4);

        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 6 127.0.0.1 >nul"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child process");

        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(120));

        unsafe {
            let h = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION,
                0,
                pid,
            );
            assert!(!h.is_null());

            // 1. Fresh Windows process starts at IoPriorityNormal (2)
            assert_eq!(query_process_io_priority(h), Some(IO_PRIORITY_NORMAL));

            // 2. Prove live kernel NtSetInformationProcess(ProcessIoPriority = 33) read/write roundtrip
            set_process_io_priority(h, IO_PRIORITY_LOW).expect("lowering I/O priority works");
            assert_eq!(query_process_io_priority(h), Some(IO_PRIORITY_LOW));
            set_process_io_priority(h, IO_PRIORITY_NORMAL).expect("restoring Normal works");
            assert_eq!(query_process_io_priority(h), Some(IO_PRIORITY_NORMAL));

            // 3. Prove live ProcessMemoryPriority restoration from BelowNormal (4) -> Normal (5)
            let lowered = MemoryPriorityInformation {
                memory_priority: MEMORY_PRIORITY_BELOW_NORMAL,
            };
            assert_ne!(
                SetProcessInformation(
                    h,
                    ProcessMemoryPriority,
                    (&lowered as *const MemoryPriorityInformation).cast(),
                    size_of::<MemoryPriorityInformation>() as u32,
                ),
                0
            );
            assert!(ensure_normal_memory_priority(h));
            let mut readback = MemoryPriorityInformation { memory_priority: 0 };
            assert_ne!(
                GetProcessInformation(
                    h,
                    ProcessMemoryPriority,
                    (&mut readback as *mut MemoryPriorityInformation).cast(),
                    size_of::<MemoryPriorityInformation>() as u32,
                ),
                0
            );
            assert_eq!(readback.memory_priority, MEMORY_PRIORITY_NORMAL);

            CloseHandle(h);
        }

        // 4. Test apply_high_io_priority(pid):
        //    - When elevated (SeIncreaseBasePriorityPrivilege held): succeeds and verifies IoPriorityHigh (3)
        //    - When non-elevated: cleanly reports STATUS_PRIVILEGE_NOT_HELD (never fakes success)
        let priv_probe = ScopedPrivilege::enable("SeIncreaseBasePriorityPrivilege");
        let is_elevated_priv = priv_probe.enabled;
        drop(priv_probe);

        let io_report = apply_high_io_priority(pid);
        if is_elevated_priv {
            assert!(io_report.success, "expected elevated High I/O success, got: {io_report:?}");
            unsafe {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                assert!(!h.is_null());
                assert_eq!(query_process_io_priority(h), Some(IO_PRIORITY_HIGH));
                CloseHandle(h);
            }
        } else {
            assert!(!io_report.success);
            assert!(io_report.access_denied);
            assert!(
                io_report
                    .reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("0xC0000061"),
                "expected STATUS_PRIVILEGE_NOT_HELD, got: {io_report:?}"
            );
        }

        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_child_process_receives_verified_high_cpu_priority_and_gpu_deferred_on_console() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 6 127.0.0.1 >nul"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child process");

        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(120));

        // 1. High CPU Priority must succeed, verify HIGH_PRIORITY_CLASS (0x80), and disable power throttling
        let cpu_report = apply_high_cpu_priority(pid);
        assert!(cpu_report.success, "expected success, got: {cpu_report:?}");
        assert!(
            cpu_report
                .message
                .as_deref()
                .unwrap_or("")
                .contains("High CPU Priority applied")
        );

        let observed_cls = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            assert!(!h.is_null());
            let cls = GetPriorityClass(h);
            CloseHandle(h);
            cls
        };
        assert_eq!(observed_cls, HIGH_PRIORITY_CLASS);

        // 2. Non-D3D console child has no DXGK context -> GPU priority must cleanly report deferred (0xC000000D)
        let gpu_report = apply_high_gpu_priority(pid);
        assert!(!gpu_report.success);
        assert!(gpu_report.deferred, "expected deferred GPU init, got: {gpu_report:?}");
        assert!(!gpu_report.access_denied);

        let _ = child.kill();
        let _ = child.wait();
    }
}
