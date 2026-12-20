use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::mem::{size_of, zeroed};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
use windows_sys::core::{BOOL, BSTR, GUID, HRESULT};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SysAllocString, SysFreeString, ERROR_ACCESS_DENIED, HWND,
    INVALID_HANDLE_VALUE, LPARAM, STILL_ACTIVE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, DETACHED_PROCESS,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
#[cfg(windows)]
use windows_sys::Win32::System::Variant::{
    VariantClear, VariantInit, VARIANT, VT_BSTR, VT_EMPTY, VT_I4,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, ShellWindows, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, SW_SHOWNORMAL,
};

#[derive(Clone, Debug)]
pub struct RunningProcessInfo {
    pub id: u32,
    pub process_name: String,
    pub main_window_handle: isize,
    pub working_set64: u64,
    pub path: Option<String>,
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let map = unsafe { &mut *(lparam as *mut HashMap<u32, isize>) };
    if unsafe { IsWindowVisible(hwnd) } != 0 {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != 0 {
            map.entry(pid).or_insert(hwnd as isize);
        }
    }
    1
}

#[cfg(windows)]
fn collect_visible_windows_by_pid() -> HashMap<u32, isize> {
    let mut map: HashMap<u32, isize> = HashMap::new();
    unsafe {
        EnumWindows(
            Some(enum_windows_cb),
            (&mut map as *mut HashMap<u32, isize>) as LPARAM,
        );
    }
    map
}

#[cfg(windows)]
fn query_process_details(
    pid: u32,
    need_ws: bool,
    path_buf: &mut [u16; 512],
) -> (Option<String>, u64) {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return (None, 0);
        }

        let mut size = path_buf.len() as u32;
        let path = if QueryFullProcessImageNameW(handle, 0, path_buf.as_mut_ptr(), &mut size) != 0
        {
            Some(String::from_utf16_lossy(&path_buf[..(size as usize)]))
        } else {
            None
        };

        let ws = if need_ws {
            let mut counters: PROCESS_MEMORY_COUNTERS = zeroed();
            counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if K32GetProcessMemoryInfo(handle, &mut counters, counters.cb) != 0 {
                counters.WorkingSetSize as u64
            } else {
                0
            }
        } else {
            0
        };

        CloseHandle(handle);
        (path, ws)
    }
}

/// Fast single-PID liveness check without enumerating all processes or windows.
/// Returns `Some(true)` if alive, `Some(false)` if exited, or `None` if protected/access denied
/// (caller should fall back to a process snapshot).
#[cfg(windows)]
pub fn is_pid_running(pid: u32) -> Option<bool> {
    if pid == 0 {
        return Some(false);
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return if GetLastError() == ERROR_ACCESS_DENIED {
                None
            } else {
                Some(false)
            };
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        if ok == 0 {
            None
        } else {
            Some(exit_code == STILL_ACTIVE as u32)
        }
    }
}

#[cfg(not(windows))]
pub fn is_pid_running(_pid: u32) -> Option<bool> {
    Some(false)
}

/// Captures a single OS process snapshot and returns all currently running lowercase
/// executable names so callers can check N games in O(1) OS snapshots instead of N.
#[cfg(windows)]
pub fn snapshot_running_exe_names() -> HashSet<String> {
    let mut names = HashSet::with_capacity(128);
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                names.insert(String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase());
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    names
}

#[cfg(not(windows))]
pub fn snapshot_running_exe_names() -> HashSet<String> {
    HashSet::new()
}

#[cfg(windows)]
pub fn is_any_exe_running(target_exes_lower: &HashSet<String>) -> bool {
    if target_exes_lower.is_empty() {
        return false;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
                if target_exes_lower.contains(&name) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(not(windows))]
pub fn is_any_exe_running(_target_exes_lower: &HashSet<String>) -> bool {
    false
}

#[cfg(windows)]
pub fn has_visible_window_for_exe(exe_name_lower: &str) -> bool {
    let windows = collect_visible_windows_by_pid();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
                if name == exe_name_lower && windows.contains_key(&entry.th32ProcessID) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

#[cfg(not(windows))]
pub fn has_visible_window_for_exe(_exe_name_lower: &str) -> bool {
    false
}

#[cfg(windows)]
pub fn query_running_processes(
    target_exes_lower: &HashSet<String>,
    install_roots: &[String],
) -> Vec<RunningProcessInfo> {
    if target_exes_lower.is_empty() && install_roots.is_empty() {
        return Vec::new();
    }

    let roots_lower: Vec<String> = install_roots
        .iter()
        .map(|r| r.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase())
        .filter(|r| !r.is_empty())
        .collect();
    let windows = collect_visible_windows_by_pid();

    let mut results = Vec::new();
    let mut path_buf = [0u16; 512];
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return results;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let pid = entry.th32ProcessID;
                if pid > 4 {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let exe_lower = exe_name.to_lowercase();

                    let mut matched = target_exes_lower.contains(&exe_lower);
                    let mut cached_path: Option<String> = None;

                    if !matched && !roots_lower.is_empty() {
                        let (path, _) = query_process_details(pid, false, &mut path_buf);
                        if let Some(ref p) = path {
                            let p_lower = p.to_lowercase();
                            if roots_lower.iter().any(|root| p_lower.starts_with(root)) {
                                matched = true;
                            }
                        }
                        cached_path = path;
                    }

                    if matched {
                        let (path, working_set64) = query_process_details(pid, true, &mut path_buf);
                        let path = path.or(cached_path);
                        let proc_name = exe_name
                            .strip_suffix(".exe")
                            .or_else(|| exe_name.strip_suffix(".EXE"))
                            .unwrap_or(&exe_name)
                            .to_string();
                        let hwnd = windows.get(&pid).copied().unwrap_or(0);
                        results.push(RunningProcessInfo {
                            id: pid,
                            process_name: proc_name,
                            main_window_handle: hwnd,
                            working_set64,
                            path,
                        });
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    results.sort_by(|a, b| b.working_set64.cmp(&a.working_set64));
    results
}

#[cfg(not(windows))]
pub fn query_running_processes(
    _target_exes_lower: &HashSet<String>,
    _install_roots: &[String],
) -> Vec<RunningProcessInfo> {
    Vec::new()
}

#[cfg(windows)]
pub fn kill_processes_by_exe_names(target_exes_lower: &HashSet<String>) {
    if target_exes_lower.is_empty() {
        return;
    }

    let mut matched_names: HashSet<String> = HashSet::new();
    let mut matched_pids: Vec<u32> = Vec::new();

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if !snap.is_null() && snap != INVALID_HANDLE_VALUE {
            let mut entry: PROCESSENTRY32W = zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    if target_exes_lower.contains(&exe_name.to_lowercase()) {
                        matched_names.insert(exe_name);
                        matched_pids.push(entry.th32ProcessID);
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
    }

    // Use taskkill /F /IM /T to terminate process trees cleanly (just like Electron)
    for exe in &matched_names {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", exe, "/T"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }

    // Direct Win32 fallback in case taskkill missed any PID
    for pid in matched_pids {
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                let _ = TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }
    }
}

#[cfg(not(windows))]
pub fn kill_processes_by_exe_names(_target_exes_lower: &HashSet<String>) {}

/// Formats an argument slice into a single Windows command-line string following
/// standard `CommandLineToArgvW` / MSVC quoting rules.
pub fn format_windows_command_args(args: &[String]) -> String {
    let mut out = String::new();
    for (idx, arg) in args.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let needs_quotes =
            arg.is_empty() || arg.bytes().any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'"'));
        if !needs_quotes {
            out.push_str(arg);
            continue;
        }
        out.push('"');
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
    }
    out
}

/// Normalizes local Windows filesystem paths to canonical backslashes while
/// preserving URI schemes (`steam://`, `https://`, `shell:...`, etc.).
pub fn normalize_windows_shell_path(target: &str) -> String {
    let trimmed = target.trim();
    if trimmed.contains("://") || trimmed.to_ascii_lowercase().starts_with("shell:") {
        trimmed.to_string()
    } else {
        trimmed.replace('/', "\\")
    }
}

#[cfg(windows)]
mod explorer_shell {
    use super::*;

    const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as i32;
    const S_OK: HRESULT = 0;
    const S_FALSE: HRESULT = 1;

    // Official Microsoft Windows SDK GUIDs (verified against SDK 10.0.26100.0 headers)
    const IID_ISHELL_WINDOWS: GUID = GUID::from_u128(0x85cb6900_4d95_11cf_960c_0080c7f4ee85);
    const IID_ISERVICE_PROVIDER: GUID = GUID::from_u128(0x6d5140c1_7436_11ce_8034_00aa006009fa);
    const SID_STOP_LEVEL_BROWSER: GUID = GUID::from_u128(0x4c96be40_915c_11cf_99d3_00aa004ae837);
    const IID_ISHELL_BROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);
    const IID_IDISPATCH: GUID = GUID::from_u128(0x00020400_0000_0000_c000_000000000046);
    const IID_ISHELL_FOLDER_VIEW_DUAL: GUID =
        GUID::from_u128(0xe7a1af80_4d96_11cf_960c_0080c7f4ee85);
    const IID_ISHELL_DISPATCH2: GUID = GUID::from_u128(0xa4c6892c_3ba9_11d2_9dea_00c04fb16162);

    struct ComGuard {
        should_uninit: bool,
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ComPtr(*mut c_void);

    impl ComPtr {
        fn new(ptr: *mut c_void) -> Option<Self> {
            if ptr.is_null() {
                None
            } else {
                Some(Self(ptr))
            }
        }

        fn as_ptr(&self) -> *mut c_void {
            self.0
        }

        unsafe fn vtbl_slot(&self, slot: usize) -> *const c_void {
            unsafe {
                let vtbl = *(self.0 as *const *const *const c_void);
                *vtbl.add(slot)
            }
        }

        unsafe fn query_interface(&self, iid: &GUID) -> Option<Self> {
            type QueryInterfaceFn =
                unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
            let func: QueryInterfaceFn = unsafe { std::mem::transmute(self.vtbl_slot(0)) };
            let mut out: *mut c_void = std::ptr::null_mut();
            let hr = unsafe { func(self.0, iid as *const GUID, &mut out) };
            if hr >= 0 {
                Self::new(out)
            } else {
                None
            }
        }
    }

    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
                unsafe {
                    let func: ReleaseFn = std::mem::transmute(self.vtbl_slot(2));
                    func(self.0);
                }
            }
        }
    }

    struct BstrGuard(BSTR);

    impl BstrGuard {
        fn from_str(s: &str) -> Option<Self> {
            let wide = to_wide_null(s);
            let bstr = unsafe { SysAllocString(wide.as_ptr()) };
            if bstr.is_null() {
                None
            } else {
                Some(Self(bstr))
            }
        }

        fn as_raw(&self) -> BSTR {
            self.0
        }
    }

    impl Drop for BstrGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { SysFreeString(self.0) };
            }
        }
    }

    struct VariantGuard(VARIANT);

    impl VariantGuard {
        fn empty() -> Self {
            let mut v = VARIANT::default();
            unsafe {
                VariantInit(&mut v);
                v.Anonymous.Anonymous.vt = VT_EMPTY;
            }
            Self(v)
        }

        fn from_bstr(s: &str) -> Option<Self> {
            let wide = to_wide_null(s);
            let bstr = unsafe { SysAllocString(wide.as_ptr()) };
            if bstr.is_null() {
                return None;
            }
            let mut v = VARIANT::default();
            unsafe {
                VariantInit(&mut v);
                v.Anonymous.Anonymous.vt = VT_BSTR;
                v.Anonymous.Anonymous.Anonymous.bstrVal = bstr;
            }
            Some(Self(v))
        }

        fn from_i32(val: i32) -> Self {
            let mut v = VARIANT::default();
            unsafe {
                VariantInit(&mut v);
                v.Anonymous.Anonymous.vt = VT_I4;
                v.Anonymous.Anonymous.Anonymous.lVal = val;
            }
            Self(v)
        }
    }

    impl Drop for VariantGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    fn shell_execute_sta(file: &str, args: Option<&str>, cwd: Option<&str>, show_cmd: i32) -> bool {
        let hr_init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr_init == RPC_E_CHANGED_MODE {
            // Thread already initialized as MTA; run on a tiny STA helper thread.
            let file_owned = file.to_string();
            let args_owned = args.map(str::to_string);
            let cwd_owned = cwd.map(str::to_string);
            return std::thread::spawn(move || {
                shell_execute_sta(
                    &file_owned,
                    args_owned.as_deref(),
                    cwd_owned.as_deref(),
                    show_cmd,
                )
            })
            .join()
            .unwrap_or(false);
        }
        if hr_init < 0 {
            return false;
        }
        let _com_guard = ComGuard {
            should_uninit: hr_init == S_OK || hr_init == S_FALSE,
        };

        unsafe {
            // 1. Connect to Explorer's ShellWindows local COM server
            let mut raw_sw: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &ShellWindows,
                std::ptr::null_mut(),
                CLSCTX_LOCAL_SERVER,
                &IID_ISHELL_WINDOWS,
                &mut raw_sw,
            );
            let Some(shell_windows) = (hr >= 0).then(|| ComPtr::new(raw_sw)).flatten() else {
                return false;
            };

            // 2. IShellWindows::FindWindowSW (slot 15) -> Desktop Explorer IDispatch
            type FindWindowSwFn = unsafe extern "system" fn(
                *mut c_void,
                *mut VARIANT,
                *mut VARIANT,
                i32,
                *mut i32,
                i32,
                *mut *mut c_void,
            ) -> HRESULT;
            let find_window_sw: FindWindowSwFn = std::mem::transmute(shell_windows.vtbl_slot(15));
            let mut vt_loc = VariantGuard::empty();
            let mut vt_root = VariantGuard::empty();
            let mut hwnd: i32 = 0;
            let mut raw_disp: *mut c_void = std::ptr::null_mut();
            let hr = find_window_sw(
                shell_windows.as_ptr(),
                &mut vt_loc.0,
                &mut vt_root.0,
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
                &mut raw_disp,
            );
            let Some(desktop_disp) = (hr >= 0).then(|| ComPtr::new(raw_disp)).flatten() else {
                return false;
            };

            // 3. IServiceProvider::QueryService(SID_STopLevelBrowser, IID_IShellBrowser) (slot 3)
            let Some(service_provider) = desktop_disp.query_interface(&IID_ISERVICE_PROVIDER)
            else {
                return false;
            };
            type QueryServiceFn = unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT;
            let query_service: QueryServiceFn = std::mem::transmute(service_provider.vtbl_slot(3));
            let mut raw_browser: *mut c_void = std::ptr::null_mut();
            let hr = query_service(
                service_provider.as_ptr(),
                &SID_STOP_LEVEL_BROWSER,
                &IID_ISHELL_BROWSER,
                &mut raw_browser,
            );
            let Some(shell_browser) = (hr >= 0).then(|| ComPtr::new(raw_browser)).flatten() else {
                return false;
            };

            // 4. IShellBrowser::QueryActiveShellView (slot 15)
            type QueryActiveShellViewFn =
                unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            let query_active_view: QueryActiveShellViewFn =
                std::mem::transmute(shell_browser.vtbl_slot(15));
            let mut raw_view: *mut c_void = std::ptr::null_mut();
            let hr = query_active_view(shell_browser.as_ptr(), &mut raw_view);
            let Some(shell_view) = (hr >= 0).then(|| ComPtr::new(raw_view)).flatten() else {
                return false;
            };

            // 5. IShellView::GetItemObject(SVGIO_BACKGROUND, IID_IDispatch) (slot 15)
            type GetItemObjectFn =
                unsafe extern "system" fn(*mut c_void, u32, *const GUID, *mut *mut c_void) -> HRESULT;
            let get_item_object: GetItemObjectFn = std::mem::transmute(shell_view.vtbl_slot(15));
            let mut raw_view_disp: *mut c_void = std::ptr::null_mut();
            let hr = get_item_object(
                shell_view.as_ptr(),
                SVGIO_BACKGROUND as u32,
                &IID_IDISPATCH,
                &mut raw_view_disp,
            );
            let Some(view_disp) = (hr >= 0).then(|| ComPtr::new(raw_view_disp)).flatten() else {
                return false;
            };

            // 6. IShellFolderViewDual::get_Application (slot 7)
            let Some(folder_view) = view_disp.query_interface(&IID_ISHELL_FOLDER_VIEW_DUAL) else {
                return false;
            };
            type GetApplicationFn =
                unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            let get_application: GetApplicationFn = std::mem::transmute(folder_view.vtbl_slot(7));
            let mut raw_app_disp: *mut c_void = std::ptr::null_mut();
            let hr = get_application(folder_view.as_ptr(), &mut raw_app_disp);
            let Some(app_disp) = (hr >= 0).then(|| ComPtr::new(raw_app_disp)).flatten() else {
                return false;
            };

            // 7. IShellDispatch2::ShellExecute (slot 31) inside unelevated explorer.exe
            let Some(shell_dispatch) = app_disp.query_interface(&IID_ISHELL_DISPATCH2) else {
                return false;
            };
            let Some(bstr_file) = BstrGuard::from_str(file) else {
                return false;
            };
            let vt_args = match args.filter(|s| !s.is_empty()) {
                Some(a) => match VariantGuard::from_bstr(a) {
                    Some(v) => v,
                    None => return false,
                },
                None => VariantGuard::empty(),
            };
            let vt_dir = match cwd.filter(|s| !s.is_empty()) {
                Some(d) => match VariantGuard::from_bstr(d) {
                    Some(v) => v,
                    None => return false,
                },
                None => VariantGuard::empty(),
            };
            let Some(vt_op) = VariantGuard::from_bstr("open") else {
                return false;
            };
            let vt_show = VariantGuard::from_i32(show_cmd);

            type ShellExecuteFn = unsafe extern "system" fn(
                *mut c_void,
                BSTR,
                VARIANT,
                VARIANT,
                VARIANT,
                VARIANT,
            ) -> HRESULT;
            let shell_execute: ShellExecuteFn = std::mem::transmute(shell_dispatch.vtbl_slot(31));
            let hr = shell_execute(
                shell_dispatch.as_ptr(),
                bstr_file.as_raw(),
                vt_args.0,
                vt_dir.0,
                vt_op.0,
                vt_show.0,
            );
            hr >= 0
        }
    }

    /// Delegates launching an executable or shell URI to Windows Explorer (`explorer.exe`)
    /// via Microsoft's documented `IShellDispatch2::ShellExecute` Desktop COM automation.
    ///
    /// This guarantees that even when Game Optima runs elevated (`requireAdministrator`):
    /// - The launched game/launcher runs **unelevated** (normal Medium Integrity user token),
    ///   preventing Riot/Steam/Battle.net elevation conflicts and UIPI overlay breaks.
    /// - Its parent process is **`explorer.exe`**, NOT `Game Optima.exe`, so Windows Task Manager
    ///   displays the game/launcher as an independent top-level app rather than a subprocess of Game Optima.
    pub fn shell_execute_via_explorer_with_show(
        file: &str,
        args: Option<&str>,
        cwd: Option<&Path>,
        show_cmd: i32,
    ) -> bool {
        let norm_file = normalize_windows_shell_path(file);
        if norm_file.is_empty() {
            return false;
        }
        let norm_cwd = cwd.map(|p| normalize_windows_shell_path(&p.to_string_lossy()));
        shell_execute_sta(&norm_file, args, norm_cwd.as_deref(), show_cmd)
    }
}

#[cfg(windows)]
pub fn open_shell_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return false;
    }
    if explorer_shell::shell_execute_via_explorer_with_show(trimmed, None, None, SW_SHOWNORMAL) {
        return true;
    }
    let verb = to_wide_null("open");
    let target = to_wide_null(trimmed);
    let res = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (res as isize) > 32
}

#[cfg(not(windows))]
pub fn open_shell_uri(_uri: &str) -> bool {
    false
}

pub fn spawn_detached(command_path: &str, args: &[String], cwd: Option<&Path>) -> bool {
    if command_path.trim().is_empty() {
        return false;
    }
    let norm_cmd = normalize_windows_shell_path(command_path);
    let inferred_parent = Path::new(&norm_cmd).parent().filter(|p| !p.as_os_str().is_empty());
    let effective_cwd = cwd.or(inferred_parent);

    #[cfg(windows)]
    {
        let formatted_args = format_windows_command_args(args);
        let args_opt = (!formatted_args.is_empty()).then_some(formatted_args.as_str());
        if explorer_shell::shell_execute_via_explorer_with_show(
            &norm_cmd,
            args_opt,
            effective_cwd,
            SW_SHOWNORMAL,
        ) {
            return true;
        }
    }

    let mut cmd = Command::new(&norm_cmd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = effective_cwd {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(
            CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB,
        );
    }
    cmd.spawn().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_command_arg_quoting_and_path_normalization() {
        assert_eq!(
            format_windows_command_args(&[
                "--launch-product=valorant".to_string(),
                "--launch-patchline=live".to_string(),
            ]),
            "--launch-product=valorant --launch-patchline=live"
        );
        assert_eq!(
            format_windows_command_args(&["--exec".to_string(), "launch Pro".to_string()]),
            "--exec \"launch Pro\""
        );
        assert_eq!(
            format_windows_command_args(&["say \"hi\"".to_string(), "".to_string()]),
            "\"say \\\"hi\\\"\" \"\""
        );
        assert_eq!(
            normalize_windows_shell_path("E:/Games/Riot Games/Riot Client/RiotClientServices.exe"),
            "E:\\Games\\Riot Games\\Riot Client\\RiotClientServices.exe"
        );
        assert_eq!(
            normalize_windows_shell_path("steam://rungameid/730"),
            "steam://rungameid/730"
        );
        assert_eq!(
            normalize_windows_shell_path("shell:AppsFolder\\Microsoft.HaloInfinite_8wekyb3d8bbwe!App"),
            "shell:AppsFolder\\Microsoft.HaloInfinite_8wekyb3d8bbwe!App"
        );
    }

    #[cfg(windows)]
    #[test]
    fn explorer_shell_execute_spawns_detached_under_explorer_not_self() {
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

        fn decode_sz_exe(buf: &[u16]) -> String {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len]).to_ascii_lowercase()
        }

        fn snapshot_procs() -> Vec<(u32, u32, String)> {
            let mut out = Vec::new();
            unsafe {
                let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
                if snap != INVALID_HANDLE_VALUE && !snap.is_null() {
                    let mut entry: PROCESSENTRY32W = zeroed();
                    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
                    if Process32FirstW(snap, &mut entry) != 0 {
                        loop {
                            out.push((
                                entry.th32ProcessID,
                                entry.th32ParentProcessID,
                                decode_sz_exe(&entry.szExeFile),
                            ));
                            if Process32NextW(snap, &mut entry) == 0 {
                                break;
                            }
                        }
                    }
                    CloseHandle(snap);
                }
            }
            out
        }

        // Verify explorer.exe is running in this interactive session; skip only in headless CI.
        let explorer_pids: HashSet<u32> = snapshot_procs()
            .into_iter()
            .filter(|(_, _, name)| name == "explorer.exe")
            .map(|(pid, _, _)| pid)
            .collect();
        if explorer_pids.is_empty() {
            return;
        }

        // 1. Verify argument passing + working directory via Explorer ShellExecute
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("explorer_launch_ok.txt");
        let cmd_exe =
            std::env::var("ComSpec").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string());
        let args = format!("/C echo ok>\"{}\"", marker.display());
        let launched = explorer_shell::shell_execute_via_explorer_with_show(
            &cmd_exe,
            Some(&args),
            Some(tmp.path()),
            SW_HIDE,
        );
        assert!(
            launched,
            "IShellDispatch2::ShellExecute via Desktop Explorer COM must succeed"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !marker.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            marker.exists(),
            "Explorer-delegated hidden command should have created marker file"
        );

        // 2. Verify ParentProcessId of a launched executable is explorer.exe, NOT our process
        let self_pid = std::process::id();
        let before_ping_pids: HashSet<u32> = snapshot_procs()
            .into_iter()
            .filter(|(_, _, name)| name == "ping.exe")
            .map(|(pid, _, _)| pid)
            .collect();
        let ping_exe = "C:\\Windows\\System32\\ping.exe";
        assert!(explorer_shell::shell_execute_via_explorer_with_show(
            ping_exe,
            Some("-n 3 127.0.0.1"),
            None,
            SW_HIDE,
        ));

        let mut observed_ppid: Option<u32> = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            for (pid, ppid, name) in snapshot_procs() {
                if name == "ping.exe" && !before_ping_pids.contains(&pid) {
                    observed_ppid = Some(ppid);
                    break;
                }
            }
            if observed_ppid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        let ppid = observed_ppid.expect("Should observe spawned ping.exe in process table");
        assert_ne!(
            ppid, self_pid,
            "Spawned process MUST NOT be a child subprocess of Game Optima (self_pid={self_pid})"
        );
        assert!(
            explorer_pids.contains(&ppid),
            "Spawned process ParentProcessId ({ppid}) MUST be explorer.exe ({explorer_pids:?})"
        );
    }
}
