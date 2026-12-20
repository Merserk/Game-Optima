#[cfg(windows)]
use std::mem::{size_of, zeroed};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(windows)]
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{GetProcessHeaps, HeapCompact};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, SetProcessWorkingSetSize,
};

#[cfg(windows)]
pub fn is_elevated_admin() -> bool {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut elevation: TOKEN_ELEVATION = zeroed();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated_admin() -> bool {
    false
}

#[cfg(windows)]
pub fn free_physical_memory_bytes() -> u64 {
    unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            status.ullAvailPhys
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
pub fn free_physical_memory_bytes() -> u64 {
    0
}

#[cfg(windows)]
pub fn total_physical_memory_bytes() -> u64 {
    unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            status.ullTotalPhys
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
pub fn total_physical_memory_bytes() -> u64 {
    0
}

pub fn free_physical_memory_mb() -> u64 {
    ((free_physical_memory_bytes() as f64) / (1024.0 * 1024.0)).round() as u64
}

/// Compacts process heaps and asks Windows to trim cold pages from Game Optima's
/// working set after transient spikes (startup scan, icon decode, package ops, minimize).
#[cfg(windows)]
pub fn trim_app_memory() {
    unsafe {
        let mut heaps: [HANDLE; 64] = [std::ptr::null_mut(); 64];
        let count = GetProcessHeaps(heaps.len() as u32, heaps.as_mut_ptr());
        let n = (count as usize).min(heaps.len());
        for &heap in &heaps[..n] {
            if !heap.is_null() {
                let _ = HeapCompact(heap, 0);
            }
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(windows))]
pub fn trim_app_memory() {}
