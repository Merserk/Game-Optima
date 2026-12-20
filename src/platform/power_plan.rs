//! Native Windows Power Plan & Power Mode manager for the
//! **Game Optima Performance Plan** (built from the verified Merserk Power Plan).
//!
//! Activates both independent Windows 10/11 power layers during gameplay:
//! 1. Dedicated Windows Power Scheme (`Game Optima Performance Plan`), imported
//!    from the embedded `GameOptimaPerformancePlan.pow` (exact Merserk tuning:
//!    15 ms policy checks, 5 ms autonomous window, 0 latency-hint EPP, 100%
//!    unparked cores, 0% min CPU state so idle cores rest, boost enabled,
//!    PCIe ASPM & USB selective suspend off, NVMe latency tolerance 0 ms).
//! 2. Windows AC Power Mode overlay (`Best Performance`,
//!    `ded574b5-45a0-4f42-8737-46345c09c238`), plus DC mode only when running
//!    on battery.
//!
//! Automatically restores the user's previous power scheme and power mode when
//! gameplay ends, including multi-game refcounting, crash/reboot recovery via
//! `%APPDATA%\gameoptima\power_plan_state.json`, and a 0%-CPU headless kernel
//! wait helper when Close After Launch or early window close is used.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::storage::user_data_dir;

/// Embedded byte-for-byte Merserk Power Plan export (`12,288` bytes).
pub const EMBEDDED_POW_BYTES: &[u8] = include_bytes!("../../assets/GameOptimaPerformancePlan.pow");
pub const GAME_OPTIMA_PLAN_NAME: &str = "Game Optima Performance Plan";
pub const GAME_OPTIMA_PLAN_DESC: &str =
    "Low-latency gaming power plan by Game Optima (Merserk Performance tuning).";

/// Dedicated deterministic GUID for Game Optima Performance Plan so it never
/// collides with standalone Merserk Power Plan (`4ffadf28-...`) or Windows built-ins.
pub const GAME_OPTIMA_PLAN_GUID_STR: &str = "a9e6c1d0-4f7b-4b88-9c31-6a0e0f10a001";
/// Windows Best Performance power mode overlay GUID.
pub const BEST_PERFORMANCE_MODE_GUID_STR: &str = "ded574b5-45a0-4f42-8737-46345c09c238";
/// Windows built-in High Performance scheme GUID (fallback base if `.pow` import ever fails).
pub const HIGH_PERFORMANCE_BASE_GUID_STR: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

pub const HEADLESS_WAIT_ARG: &str = "--wait-restore-power";

const STATE_FILE_NAME: &str = "power_plan_state.json";

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub fn parse_guid(s: &str) -> Option<WinGuid> {
    let cleaned = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = cleaned.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let data1 = u32::from_str_radix(parts[0], 16).ok()?;
    let data2 = u16::from_str_radix(parts[1], 16).ok()?;
    let data3 = u16::from_str_radix(parts[2], 16).ok()?;
    let d4_hi = u16::from_str_radix(parts[3], 16).ok()?;
    let d4_lo = u64::from_str_radix(parts[4], 16).ok()?;
    let mut data4 = [0u8; 8];
    data4[0] = (d4_hi >> 8) as u8;
    data4[1] = (d4_hi & 0xFF) as u8;
    for i in 0..6 {
        data4[2 + i] = ((d4_lo >> ((5 - i) * 8)) & 0xFF) as u8;
    }
    Some(WinGuid {
        data1,
        data2,
        data3,
        data4,
    })
}

pub fn format_guid(g: &WinGuid) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

/// Core verified Merserk Power Plan AC settings `(subgroup_guid, setting_guid, ac_value)`.
/// All 181 settings are imported verbatim from `GameOptimaPerformancePlan.pow`, and these
/// core settings are additionally verified/enforced so fallback duplication matches too.
const MERSERK_CORE_AC_SETTINGS: &[(&str, &str, u32)] = &[
    // Processor power management (54533251-82be-4824-96c1-47b60b740d00)
    // Signature Merserk latency & responsiveness tuning:
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "4d2b0152-7d5c-498b-88e2-34345392a2c5", // PERFCHECK: 15 ms
        15,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "cfeda3d0-7697-4566-a922-a9086cd49dfa", // PERFAUTONOMOUSWINDOW: 5000 us (5 ms)
        5000,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "4b70f900-cdd9-4e66-aa26-ae8417f98173", // LATENCYHINTEPP: 0
        0,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "619b7505-003b-4e82-b7a6-4dd29c300971", // LATENCYHINTPERF: 100%
        100,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "616cdaa5-695e-4545-97ad-97dc2d1bdd88", // LATENCYHINTUNPARK: 100%
        100,
    ),
    // Core processor boost, unparking & idle baseline:
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "893dee8e-2bef-41e0-89c6-b55d0929964c", // PROCTHROTTLEMIN: 0% (idle cores rest)
        0,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "bc5038f7-23e0-4960-96da-33abaf5935ec", // PROCTHROTTLEMAX: 100%
        100,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "0cc5b647-c1df-4637-891a-dec35c318583", // CPMINCORES: 100%
        100,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "ea062031-0e34-4ff1-9b6d-eb1059334028", // CPMAXCORES: 100%
        100,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "36687f9e-e3a5-4dbf-b1dc-15eb381c6863", // PERFEPP: 0
        0,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "be337238-0d82-4146-a960-4f3749d470c7", // PERFBOOSTMODE: 2 (Aggressive)
        2,
    ),
    (
        "54533251-82be-4824-96c1-47b60b740d00",
        "8baa4a8a-14c6-4451-8e8b-14bdbd197537", // PERFAUTONOMOUS: 1 (Enabled)
        1,
    ),
    // PCI Express ASPM Off:
    (
        "501a4d13-42af-4429-9fd1-a8218c268e20",
        "ee12f906-d277-404b-b6da-e5fa1a576df5", // ASPM: 0 (Off)
        0,
    ),
    // USB Selective Suspend & USB 3 LPM Off:
    (
        "2a737441-1930-4402-8d77-b2bebba308a3",
        "48e6b7a6-50f5-4782-a5d4-53bb8f07e226", // USB selective suspend: 0 (Disabled)
        0,
    ),
    (
        "2a737441-1930-4402-8d77-b2bebba308a3",
        "d4e98f31-5ffe-4ce1-be31-1b38b384c009", // USB 3 Link Power Management: 0 (Off)
        0,
    ),
    // Hard disk idle off & Device idle policy Performance:
    (
        "0012ee47-9041-4b5d-9b77-535fba8b1442",
        "6738e2c4-e8a5-4a42-b16a-e040e769756e", // DISKIDLE: 0 (Never)
        0,
    ),
    (
        "fea3413e-7e05-4911-9a71-700331f1c294",
        "4faab71a-92e5-4726-b531-224559672d19", // DEVICEIDLE: 0 (Performance)
        0,
    ),
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivePowerPlanSession {
    pub original_scheme_guid: String,
    #[serde(default)]
    pub original_scheme_name: Option<String>,
    #[serde(default)]
    pub original_ac_mode_guid: Option<String>,
    #[serde(default)]
    pub original_dc_mode_guid: Option<String>,
    #[serde(default)]
    pub activated_at_ms: u64,
    #[serde(default)]
    pub active_games: BTreeMap<String, Vec<String>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct PowerPlanActivateReport {
    pub success: bool,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct PowerPlanRestoreReport {
    pub restored: bool,
    pub message: String,
}

static ACTIVE_SESSION: OnceLock<Mutex<Option<ActivePowerPlanSession>>> = OnceLock::new();
#[cfg(windows)]
static EXIT_HANDOFF_DONE: AtomicBool = AtomicBool::new(false);

fn session_mutex() -> &'static Mutex<Option<ActivePowerPlanSession>> {
    ACTIVE_SESSION.get_or_init(|| Mutex::new(load_session_from_path(&state_file_path())))
}

fn state_file_path() -> PathBuf {
    user_data_dir().join(STATE_FILE_NAME)
}

fn load_session_from_path(path: &Path) -> Option<ActivePowerPlanSession> {
    let raw = fs::read_to_string(path).ok()?;
    let session: ActivePowerPlanSession = serde_json::from_str(&raw).ok()?;
    parse_guid(&session.original_scheme_guid)?;
    Some(session)
}

fn save_session_to_path(path: &Path, session: &ActivePowerPlanSession) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(session) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, path).or_else(|_| {
                let _ = fs::remove_file(path);
                fs::rename(&tmp, path)
            });
        }
        let _ = fs::remove_file(&tmp);
    }
}

fn delete_session_file(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::mem::{size_of, transmute};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForMultipleObjects, CREATE_NO_WINDOW, INFINITE,
    };

    const LPTR: u32 = 0x0040;
    const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct SystemPowerStatus {
        pub ac_line_status: u8,
        pub battery_flag: u8,
        pub battery_life_percent: u8,
        pub system_status_flag: u8,
        pub battery_life_time: u32,
        pub battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalAlloc(uflags: u32, ubytes: usize) -> *mut c_void;
        fn LocalFree(hmem: *mut c_void) -> *mut c_void;
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    type PowerGetActiveSchemeFn = unsafe extern "system" fn(*const c_void, *mut *mut WinGuid) -> u32;
    type PowerSetActiveSchemeFn = unsafe extern "system" fn(*const c_void, *const WinGuid) -> u32;
    type PowerImportPowerSchemeFn =
        unsafe extern "system" fn(*const c_void, *const u16, *mut *mut WinGuid) -> u32;
    type PowerDuplicateSchemeFn =
        unsafe extern "system" fn(*const c_void, *const WinGuid, *mut *mut WinGuid) -> u32;
    type PowerReadFriendlyNameFn = unsafe extern "system" fn(
        *const c_void,
        *const WinGuid,
        *const WinGuid,
        *const WinGuid,
        *mut u8,
        *mut u32,
    ) -> u32;
    type PowerWriteFriendlyNameFn = unsafe extern "system" fn(
        *const c_void,
        *const WinGuid,
        *const WinGuid,
        *const WinGuid,
        *const u8,
        u32,
    ) -> u32;
    type PowerWriteDescriptionFn = unsafe extern "system" fn(
        *const c_void,
        *const WinGuid,
        *const WinGuid,
        *const WinGuid,
        *const u8,
        u32,
    ) -> u32;
    type PowerReadACValueIndexFn = unsafe extern "system" fn(
        *const c_void,
        *const WinGuid,
        *const WinGuid,
        *const WinGuid,
        *mut u32,
    ) -> u32;
    type PowerWriteACValueIndexFn = unsafe extern "system" fn(
        *const c_void,
        *const WinGuid,
        *const WinGuid,
        *const WinGuid,
        u32,
    ) -> u32;
    type PowerGetModeFn = unsafe extern "system" fn(*mut WinGuid) -> u32;
    type PowerSetModeFn = unsafe extern "system" fn(*const WinGuid) -> u32;

    struct PowrProfApi {
        get_active_scheme: Option<PowerGetActiveSchemeFn>,
        set_active_scheme: Option<PowerSetActiveSchemeFn>,
        import_scheme: Option<PowerImportPowerSchemeFn>,
        duplicate_scheme: Option<PowerDuplicateSchemeFn>,
        read_friendly_name: Option<PowerReadFriendlyNameFn>,
        write_friendly_name: Option<PowerWriteFriendlyNameFn>,
        write_description: Option<PowerWriteDescriptionFn>,
        read_ac_value: Option<PowerReadACValueIndexFn>,
        write_ac_value: Option<PowerWriteACValueIndexFn>,
        get_ac_mode: Option<PowerGetModeFn>,
        set_ac_mode: Option<PowerSetModeFn>,
        get_dc_mode: Option<PowerGetModeFn>,
        set_dc_mode: Option<PowerSetModeFn>,
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn powrprof() -> &'static PowrProfApi {
        static API: OnceLock<PowrProfApi> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let dll_w = to_wide_null("powrprof.dll");
            let mut hmod = GetModuleHandleW(dll_w.as_ptr());
            if hmod.is_null() {
                hmod = LoadLibraryW(dll_w.as_ptr());
            }
            if hmod.is_null() {
                return PowrProfApi {
                    get_active_scheme: None,
                    set_active_scheme: None,
                    import_scheme: None,
                    duplicate_scheme: None,
                    read_friendly_name: None,
                    write_friendly_name: None,
                    write_description: None,
                    read_ac_value: None,
                    write_ac_value: None,
                    get_ac_mode: None,
                    set_ac_mode: None,
                    get_dc_mode: None,
                    set_dc_mode: None,
                };
            }
            macro_rules! load {
                ($sym:expr, $ty:ty) => {
                    GetProcAddress(hmod, $sym.as_ptr().cast()).map(|p| transmute::<_, $ty>(p))
                };
            }
            PowrProfApi {
                get_active_scheme: load!(c"PowerGetActiveScheme", PowerGetActiveSchemeFn),
                set_active_scheme: load!(c"PowerSetActiveScheme", PowerSetActiveSchemeFn),
                import_scheme: load!(c"PowerImportPowerScheme", PowerImportPowerSchemeFn),
                duplicate_scheme: load!(c"PowerDuplicateScheme", PowerDuplicateSchemeFn),
                read_friendly_name: load!(c"PowerReadFriendlyName", PowerReadFriendlyNameFn),
                write_friendly_name: load!(c"PowerWriteFriendlyName", PowerWriteFriendlyNameFn),
                write_description: load!(c"PowerWriteDescription", PowerWriteDescriptionFn),
                read_ac_value: load!(c"PowerReadACValueIndex", PowerReadACValueIndexFn),
                write_ac_value: load!(c"PowerWriteACValueIndex", PowerWriteACValueIndexFn),
                get_ac_mode: load!(c"PowerGetUserConfiguredACPowerMode", PowerGetModeFn),
                set_ac_mode: load!(c"PowerSetUserConfiguredACPowerMode", PowerSetModeFn),
                get_dc_mode: load!(c"PowerGetUserConfiguredDCPowerMode", PowerGetModeFn),
                set_dc_mode: load!(c"PowerSetUserConfiguredDCPowerMode", PowerSetModeFn),
            }
        })
    }

    pub fn is_on_battery() -> bool {
        let mut status = SystemPowerStatus {
            ac_line_status: 1,
            battery_flag: 0,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: u32::MAX,
            battery_full_life_time: u32::MAX,
        };
        if unsafe { GetSystemPowerStatus(&mut status) } != 0 {
            status.ac_line_status == 0
        } else {
            false
        }
    }

    pub fn get_active_scheme() -> Option<WinGuid> {
        let f = powrprof().get_active_scheme?;
        let mut ptr: *mut WinGuid = std::ptr::null_mut();
        let rc = unsafe { f(std::ptr::null(), &mut ptr) };
        if rc != ERROR_SUCCESS || ptr.is_null() {
            return None;
        }
        let guid = unsafe { *ptr };
        unsafe {
            LocalFree(ptr.cast());
        }
        Some(guid)
    }

    pub fn set_active_scheme(guid: &WinGuid) -> Result<(), u32> {
        let Some(f) = powrprof().set_active_scheme else {
            return Err(127);
        };
        let rc = unsafe { f(std::ptr::null(), guid) };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(rc)
        }
    }

    pub fn read_friendly_name(scheme: &WinGuid) -> Option<String> {
        let f = powrprof().read_friendly_name?;
        let mut size: u32 = 0;
        let rc1 = unsafe {
            f(
                std::ptr::null(),
                scheme,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc1 != ERROR_SUCCESS || size < 2 || size > 4096 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let rc2 = unsafe {
            f(
                std::ptr::null(),
                scheme,
                std::ptr::null(),
                std::ptr::null(),
                buf.as_mut_ptr(),
                &mut size,
            )
        };
        if rc2 != ERROR_SUCCESS {
            return None;
        }
        let u16_len = (size as usize).min(buf.len()) / 2;
        let words: Vec<u16> = (0..u16_len)
            .map(|i| u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]))
            .collect();
        let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        Some(String::from_utf16_lossy(&words[..end]).trim().to_string())
    }

    fn write_friendly_name_and_desc(scheme: &WinGuid) {
        let api = powrprof();
        if read_friendly_name(scheme).as_deref() != Some(GAME_OPTIMA_PLAN_NAME) {
            if let Some(f) = api.write_friendly_name {
                let w = to_wide_null(GAME_OPTIMA_PLAN_NAME);
                let byte_len = (w.len() * size_of::<u16>()) as u32;
                unsafe {
                    let _ = f(
                        std::ptr::null(),
                        scheme,
                        std::ptr::null(),
                        std::ptr::null(),
                        w.as_ptr().cast(),
                        byte_len,
                    );
                }
            }
        }
        if let Some(f) = api.write_description {
            let w = to_wide_null(GAME_OPTIMA_PLAN_DESC);
            let byte_len = (w.len() * size_of::<u16>()) as u32;
            unsafe {
                let _ = f(
                    std::ptr::null(),
                    scheme,
                    std::ptr::null(),
                    std::ptr::null(),
                    w.as_ptr().cast(),
                    byte_len,
                );
            }
        }
    }

    fn enforce_core_merserk_ac_settings(scheme: &WinGuid) {
        let api = powrprof();
        let Some(write_fn) = api.write_ac_value else {
            return;
        };
        for &(sub_str, set_str, desired) in MERSERK_CORE_AC_SETTINGS {
            let (Some(sub), Some(set)) = (parse_guid(sub_str), parse_guid(set_str)) else {
                continue;
            };
            let already_matches = api.read_ac_value.is_some_and(|read_fn| {
                let mut cur: u32 = 0;
                let rc = unsafe { read_fn(std::ptr::null(), scheme, &sub, &set, &mut cur) };
                rc == ERROR_SUCCESS && cur == desired
            });
            if !already_matches {
                unsafe {
                    let _ = write_fn(std::ptr::null(), scheme, &sub, &set, desired);
                }
            }
        }
    }

    /// Ensures the dedicated `Game Optima Performance Plan` scheme exists in Windows,
    /// importing the embedded `GameOptimaPerformancePlan.pow` (exact Merserk tuning)
    /// into `GAME_OPTIMA_PLAN_GUID_STR` if missing and verifying core AC values.
    pub fn ensure_game_optima_plan_installed() -> Result<WinGuid, String> {
        let target = parse_guid(GAME_OPTIMA_PLAN_GUID_STR)
            .ok_or_else(|| "Invalid built-in power scheme GUID".to_string())?;

        if read_friendly_name(&target).is_some() {
            write_friendly_name_and_desc(&target);
            enforce_core_merserk_ac_settings(&target);
            return Ok(target);
        }

        let api = powrprof();
        let mut imported = false;

        if let Some(import_fn) = api.import_scheme {
            let temp_pow = std::env::temp_dir().join(format!(
                "game-optima-perf-plan-{}.pow",
                std::process::id()
            ));
            if fs::write(&temp_pow, EMBEDDED_POW_BYTES).is_ok() {
                let wide_path = to_wide_null(&temp_pow.to_string_lossy());
                unsafe {
                    let raw = LocalAlloc(LPTR, size_of::<WinGuid>()) as *mut WinGuid;
                    if !raw.is_null() {
                        *raw = target;
                        let mut dst_ptr = raw;
                        let rc = import_fn(std::ptr::null(), wide_path.as_ptr(), &mut dst_ptr);
                        if !dst_ptr.is_null() {
                            LocalFree(dst_ptr.cast());
                        }
                        if dst_ptr != raw {
                            LocalFree(raw.cast());
                        }
                        if rc == ERROR_SUCCESS || rc == ERROR_ALREADY_EXISTS {
                            imported = true;
                        }
                    }
                }
                let _ = fs::remove_file(&temp_pow);
            }
        }

        // Fallback if `.pow` import is blocked on an unusual Windows SKU:
        // duplicate High Performance (or active scheme) into our dedicated GUID and apply Merserk values.
        if !imported {
            if let Some(dup_fn) = api.duplicate_scheme {
                let base_guid = parse_guid(HIGH_PERFORMANCE_BASE_GUID_STR)
                    .filter(|g| read_friendly_name(g).is_some())
                    .or_else(get_active_scheme)
                    .ok_or_else(|| "Could not determine base Windows power scheme".to_string())?;
                unsafe {
                    let raw = LocalAlloc(LPTR, size_of::<WinGuid>()) as *mut WinGuid;
                    if !raw.is_null() {
                        *raw = target;
                        let mut dst_ptr = raw;
                        let rc = dup_fn(std::ptr::null(), &base_guid, &mut dst_ptr);
                        if !dst_ptr.is_null() {
                            LocalFree(dst_ptr.cast());
                        }
                        if dst_ptr != raw {
                            LocalFree(raw.cast());
                        }
                        if rc == ERROR_SUCCESS || rc == ERROR_ALREADY_EXISTS {
                            imported = true;
                        }
                    }
                }
            }
        }

        if !imported && read_friendly_name(&target).is_none() {
            return Err("Failed to install Game Optima Performance Plan (Administrator privileges required).".to_string());
        }

        write_friendly_name_and_desc(&target);
        enforce_core_merserk_ac_settings(&target);
        Ok(target)
    }

    pub fn get_ac_power_mode() -> Option<WinGuid> {
        let f = powrprof().get_ac_mode?;
        let mut g = WinGuid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        let rc = unsafe { f(&mut g) };
        if rc == ERROR_SUCCESS {
            Some(g)
        } else {
            None
        }
    }

    pub fn set_ac_power_mode(mode: &WinGuid) -> bool {
        let Some(f) = powrprof().set_ac_mode else {
            return false;
        };
        let rc = unsafe { f(mode) };
        rc == ERROR_SUCCESS && get_ac_power_mode().as_ref() == Some(mode)
    }

    pub fn get_dc_power_mode() -> Option<WinGuid> {
        let f = powrprof().get_dc_mode?;
        let mut g = WinGuid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        let rc = unsafe { f(&mut g) };
        if rc == ERROR_SUCCESS {
            Some(g)
        } else {
            None
        }
    }

    pub fn set_dc_power_mode(mode: &WinGuid) -> bool {
        let Some(f) = powrprof().set_dc_mode else {
            return false;
        };
        let rc = unsafe { f(mode) };
        rc == ERROR_SUCCESS && get_dc_power_mode().as_ref() == Some(mode)
    }

    /// Blocks with 0% CPU until all specified PIDs exit using Win32 `WaitForMultipleObjects`.
    pub fn wait_for_pids_to_exit(pids: &[u32]) {
        let mut handles: Vec<HANDLE> = Vec::new();
        for &pid in pids.iter().take(64) {
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if !h.is_null() {
                handles.push(h);
            }
        }
        if handles.is_empty() {
            return;
        }
        unsafe {
            let _ = WaitForMultipleObjects(
                handles.len() as u32,
                handles.as_ptr(),
                1, // bWaitAll = TRUE
                INFINITE,
            );
            for h in handles {
                CloseHandle(h);
            }
        }
    }

    pub fn spawn_headless_restore_waiter() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let _ = Command::new(exe)
            .arg(HEADLESS_WAIT_ARG)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Pure state helper deciding whether restoring a scheme/mode should proceed
/// without clobbering a manual change the user made while the game was running.
fn should_restore_guid(
    current: Option<&str>,
    applied_by_us: &str,
    original: &str,
) -> bool {
    if original.eq_ignore_ascii_case(applied_by_us) {
        return false;
    }
    match current {
        Some(cur) => cur.eq_ignore_ascii_case(applied_by_us),
        None => true,
    }
}

/// Activates the **Game Optima Performance Plan** (and Windows Best Performance
/// AC power mode) for `app_id`, preserving the user's previous plan & mode so
/// they can be cleanly restored when all active games exit.
pub fn activate_game_power_plan(
    app_id: &str,
    game_exes: &HashSet<String>,
) -> PowerPlanActivateReport {
    #[cfg(not(windows))]
    {
        let _ = (app_id, game_exes);
        return PowerPlanActivateReport {
            success: false,
            message: "Game Optima Performance Plan is only supported on Windows.".to_string(),
        };
    }

    #[cfg(windows)]
    {
        let target_guid = match win::ensure_game_optima_plan_installed() {
            Ok(g) => g,
            Err(err) => {
                return PowerPlanActivateReport {
                    success: false,
                    message: err,
                };
            }
        };
        let best_mode = parse_guid(BEST_PERFORMANCE_MODE_GUID_STR).unwrap();
        let on_battery = win::is_on_battery();

        let mut sorted_exes: Vec<String> = game_exes
            .iter()
            .map(|e| e.to_ascii_lowercase())
            .collect();
        sorted_exes.sort();
        sorted_exes.dedup();

        let path = state_file_path();
        let mut guard = session_mutex().lock();

        // Capture the true original scheme & power mode only when starting a fresh session
        // so launching a second game concurrently never overwrites the saved rollback target.
        let prev_name = if let Some(ref mut session) = *guard {
            session.activated_at_ms = now_ms();
            session.active_games.insert(app_id.to_string(), sorted_exes);
            save_session_to_path(&path, session);
            session.original_scheme_name.clone()
        } else {
            let Some(orig_scheme) = win::get_active_scheme() else {
                return PowerPlanActivateReport {
                    success: false,
                    message: "Could not read current Windows power scheme.".to_string(),
                };
            };
            let orig_name = win::read_friendly_name(&orig_scheme);
            let orig_ac_mode = win::get_ac_power_mode().map(|g| format_guid(&g));
            let orig_dc_mode = if on_battery {
                win::get_dc_power_mode().map(|g| format_guid(&g))
            } else {
                None
            };

            let mut active_games = BTreeMap::new();
            active_games.insert(app_id.to_string(), sorted_exes);
            let session = ActivePowerPlanSession {
                original_scheme_guid: format_guid(&orig_scheme),
                original_scheme_name: orig_name.clone(),
                original_ac_mode_guid: orig_ac_mode,
                original_dc_mode_guid: orig_dc_mode,
                activated_at_ms: now_ms(),
                active_games,
            };
            save_session_to_path(&path, &session);
            *guard = Some(session);
            orig_name
        };

        // Apply scheme + verify read-back
        if let Err(rc) = win::set_active_scheme(&target_guid) {
            // Roll back session entry if we failed to activate the plan
            if let Some(ref mut session) = *guard {
                session.active_games.remove(app_id);
                if session.active_games.is_empty() {
                    *guard = None;
                    delete_session_file(&path);
                } else {
                    save_session_to_path(&path, session);
                }
            }
            return PowerPlanActivateReport {
                success: false,
                message: format!("PowerSetActiveScheme failed with Win32 error {rc}."),
            };
        }

        let verified_scheme = win::get_active_scheme();
        if verified_scheme != Some(target_guid) {
            return PowerPlanActivateReport {
                success: false,
                message: "Windows did not retain Game Optima Performance Plan as active."
                    .to_string(),
            };
        }

        // Apply Windows AC Power Mode -> Best Performance (and DC if on battery)
        let ac_ok = win::set_ac_power_mode(&best_mode);
        let dc_ok = if on_battery {
            win::set_dc_power_mode(&best_mode)
        } else {
            false
        };

        let mode_note = match (ac_ok, dc_ok) {
            (true, true) => " + Best Performance (AC/DC) mode",
            (true, false) => " + Best Performance mode",
            (false, true) => " + Best Performance (DC) mode",
            (false, false) => "",
        };
        let restore_note = prev_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .map(|n| format!(" (will restore '{n}' on exit)"))
            .unwrap_or_default();

        PowerPlanActivateReport {
            success: true,
            message: format!(
                "{GAME_OPTIMA_PLAN_NAME} activated{mode_note}{restore_note}."
            ),
        }
    }
}

#[cfg(windows)]
fn restore_session_hardware(session: &ActivePowerPlanSession) -> PowerPlanRestoreReport {
    let current_scheme = win::get_active_scheme().map(|g| format_guid(&g));
    let mut scheme_restored = false;

    if should_restore_guid(
        current_scheme.as_deref(),
        GAME_OPTIMA_PLAN_GUID_STR,
        &session.original_scheme_guid,
    ) {
        if let Some(orig_guid) = parse_guid(&session.original_scheme_guid) {
            if win::set_active_scheme(&orig_guid).is_ok() {
                scheme_restored = true;
            }
        }
    }

    let mut mode_restored = false;
    if let Some(ref orig_ac_str) = session.original_ac_mode_guid {
        let cur_ac = win::get_ac_power_mode().map(|g| format_guid(&g));
        if should_restore_guid(cur_ac.as_deref(), BEST_PERFORMANCE_MODE_GUID_STR, orig_ac_str)
            && let Some(orig_ac) = parse_guid(orig_ac_str)
        {
            mode_restored = win::set_ac_power_mode(&orig_ac);
        }
    }
    if let Some(ref orig_dc_str) = session.original_dc_mode_guid {
        let cur_dc = win::get_dc_power_mode().map(|g| format_guid(&g));
        if should_restore_guid(cur_dc.as_deref(), BEST_PERFORMANCE_MODE_GUID_STR, orig_dc_str)
            && let Some(orig_dc) = parse_guid(orig_dc_str)
        {
            let _ = win::set_dc_power_mode(&orig_dc);
        }
    }

    let label = session
        .original_scheme_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&session.original_scheme_guid);

    if scheme_restored || mode_restored {
        PowerPlanRestoreReport {
            restored: true,
            message: format!("Restored previous power plan '{label}'."),
        }
    } else {
        PowerPlanRestoreReport {
            restored: false,
            message: format!("Previous power plan '{label}' was already active or changed manually."),
        }
    }
}

/// Releases `app_id`'s hold on Game Optima Performance Plan. When the last
/// active game releases its hold, restores the user's original power plan & mode.
pub fn release_game_power_plan(app_id: &str) -> Option<PowerPlanRestoreReport> {
    let path = state_file_path();
    let mut guard = session_mutex().lock();
    let session = guard.as_mut()?;

    if session.active_games.remove(app_id).is_none() {
        return None;
    }

    if !session.active_games.is_empty() {
        save_session_to_path(&path, session);
        return None;
    }

    let finished = guard.take().unwrap();
    delete_session_file(&path);
    drop(guard);

    #[cfg(windows)]
    {
        Some(restore_session_hardware(&finished))
    }
    #[cfg(not(windows))]
    {
        let _ = finished;
        None
    }
}

/// Returns `true` if any active game currently holds the Game Optima Performance Plan.
pub fn has_active_power_plan_session() -> bool {
    let guard = session_mutex().lock();
    guard
        .as_ref()
        .map(|s| !s.active_games.is_empty())
        .unwrap_or(false)
}

/// Called once on GUI startup: if a previous session left `power_plan_state.json`
/// behind (e.g. crash/power-loss/forced kill) and none of its tracked games are
/// running anymore, automatically restores the saved power plan & AC mode.
pub fn recover_orphaned_power_plan_if_needed() -> Option<PowerPlanRestoreReport> {
    #[cfg(not(windows))]
    {
        None
    }

    #[cfg(windows)]
    {
        let path = state_file_path();
        let mut guard = session_mutex().lock();
        let session = guard.as_ref()?.clone();

        let all_exes: HashSet<String> = session
            .active_games
            .values()
            .flatten()
            .cloned()
            .collect();

        if !all_exes.is_empty() && crate::platform::process::is_any_exe_running(&all_exes) {
            // Game is still actively running; keep session intact!
            return None;
        }

        *guard = None;
        delete_session_file(&path);
        drop(guard);

        Some(restore_session_hardware(&session))
    }
}

/// Called when Game Optima exits (either via `Close After Launch`, clicking `X`, or Alt+F4):
/// - If tracked games are still running (or a launch is pending), spawns a single 0%-CPU
///   headless kernel-wait instance (`--wait-restore-power`) to restore the plan as soon as
///   the game exits.
/// - Otherwise restores synchronously right away before exiting.
pub fn handoff_power_plan_restore_on_app_exit(has_pending_launch: bool) {
    #[cfg(not(windows))]
    {
        let _ = has_pending_launch;
    }

    #[cfg(windows)]
    {
        if EXIT_HANDOFF_DONE.swap(true, Ordering::SeqCst) {
            return;
        }
        let path = state_file_path();
        let mut guard = session_mutex().lock();
        let Some(session) = guard.as_ref().cloned() else {
            return;
        };
        if session.active_games.is_empty() {
            *guard = None;
            delete_session_file(&path);
            return;
        }
        save_session_to_path(&path, &session);
        drop(guard);

        let all_exes: HashSet<String> = session
            .active_games
            .values()
            .flatten()
            .cloned()
            .collect();

        let recently_launched =
            session.activated_at_ms > 0 && now_ms().saturating_sub(session.activated_at_ms) < 45_000;

        if has_pending_launch
            || recently_launched
            || (!all_exes.is_empty() && crate::platform::process::is_any_exe_running(&all_exes))
        {
            win::spawn_headless_restore_waiter();
        } else {
            // Nothing is running -> restore cleanly before exiting.
            let mut guard = session_mutex().lock();
            if let Some(finished) = guard.take() {
                delete_session_file(&path);
                drop(guard);
                let _ = restore_session_hardware(&finished);
            }
        }
    }
}

/// Entrypoint for `Game Optima.exe --wait-restore-power`.
/// Runs before GPUI initializes (~1.5 MB RAM, 0.00% CPU via `WaitForMultipleObjects`),
/// waits until all tracked game executables have exited, and restores the saved
/// previous Windows power plan and power mode.
pub fn run_headless_power_restore_waiter() {
    #[cfg(windows)]
    {
        let path = state_file_path();
        let Some(session) = load_session_from_path(&path) else {
            return;
        };

        let all_exes: HashSet<String> = session
            .active_games
            .values()
            .flatten()
            .cloned()
            .collect();

        if !all_exes.is_empty() {
            let started = Instant::now();
            let mut saw_game = false;

            loop {
                let running = crate::platform::process::query_running_processes(&all_exes, &[]);
                let pids: Vec<u32> = running.into_iter().map(|p| p.id).collect();
                if !pids.is_empty() {
                    saw_game = true;
                    win::wait_for_pids_to_exit(&pids);
                    // Short grace pause in case launcher handed off to a child game exe
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                }

                if saw_game || started.elapsed() >= Duration::from_secs(60) {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        }

        // Re-check disk file before restoring in case GUI reopened and already restored it
        if let Some(latest) = load_session_from_path(&path) {
            delete_session_file(&path);
            let _ = restore_session_hardware(&latest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn embedded_pow_matches_verified_merserk_checksum_and_guids_parse() {
        assert_eq!(EMBEDDED_POW_BYTES.len(), 12_288);
        let digest = hex::encode(Sha256::digest(EMBEDDED_POW_BYTES));
        assert_eq!(
            digest,
            "d63761408e4843a8798b3fc18128f14b24ec6ca975f6177df7a9eee658b51445"
        );

        assert_eq!(std::mem::size_of::<WinGuid>(), 16);
        let plan = parse_guid(GAME_OPTIMA_PLAN_GUID_STR).unwrap();
        assert_eq!(format_guid(&plan), GAME_OPTIMA_PLAN_GUID_STR);
        let mode = parse_guid(BEST_PERFORMANCE_MODE_GUID_STR).unwrap();
        assert_eq!(format_guid(&mode), BEST_PERFORMANCE_MODE_GUID_STR);

        for &(sub, set, _) in MERSERK_CORE_AC_SETTINGS {
            let sg = parse_guid(sub).expect("valid subgroup GUID");
            let st = parse_guid(set).expect("valid setting GUID");
            assert_eq!(format_guid(&sg), sub);
            assert_eq!(format_guid(&st), set);
        }
    }

    #[test]
    fn restore_guard_respects_manual_user_switches_and_idempotency() {
        let orig = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
        let manual = "381b4222-f694-41f0-9685-ff5bb260df2e";

        // Still on our plan -> restore original
        assert!(should_restore_guid(
            Some(GAME_OPTIMA_PLAN_GUID_STR),
            GAME_OPTIMA_PLAN_GUID_STR,
            orig
        ));
        // User manually switched to Balanced mid-game -> do NOT clobber
        assert!(!should_restore_guid(
            Some(manual),
            GAME_OPTIMA_PLAN_GUID_STR,
            orig
        ));
        // Original was already our plan -> no-op
        assert!(!should_restore_guid(
            Some(GAME_OPTIMA_PLAN_GUID_STR),
            GAME_OPTIMA_PLAN_GUID_STR,
            GAME_OPTIMA_PLAN_GUID_STR
        ));
    }

    #[test]
    fn session_file_roundtrip_preserves_multi_game_refcount() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE_NAME);

        let mut games = BTreeMap::new();
        games.insert("730".to_string(), vec!["cs2.exe".to_string()]);
        games.insert("epic:fn".to_string(), vec!["fortnite.exe".to_string()]);

        let session = ActivePowerPlanSession {
            original_scheme_guid: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_string(),
            original_scheme_name: Some("EXM 2.0 Free Power Plan".to_string()),
            original_ac_mode_guid: Some("961cc777-2547-4f9d-8174-7d86181b8a7a".to_string()),
            original_dc_mode_guid: None,
            activated_at_ms: 1_797_761_600_000,
            active_games: games,
        };
        save_session_to_path(&path, &session);
        let loaded = load_session_from_path(&path).unwrap();
        assert_eq!(loaded, session);
        delete_session_file(&path);
        assert!(load_session_from_path(&path).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_powrprof_readonly_queries_succeed() {
        assert_eq!(std::mem::size_of::<win::SystemPowerStatus>(), 12);
        let active = win::get_active_scheme().expect("PowerGetActiveScheme should succeed");
        let active_str = format_guid(&active);
        assert_eq!(active_str.len(), 36);
        let name = win::read_friendly_name(&active);
        assert!(name.is_some(), "active scheme should have a friendly name");
        let ac_mode = win::get_ac_power_mode();
        assert!(ac_mode.is_some(), "Windows 11 AC power mode should be readable");
        let _ = win::is_on_battery();
    }
}
