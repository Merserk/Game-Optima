//! Native PE VersionInfo reader (replaces slow PowerShell Get-Item VersionInfo spawns).

#[cfg(windows)]
use std::ffi::c_void;

#[cfg(windows)]
#[link(name = "version")]
unsafe extern "system" {
    fn GetFileVersionInfoSizeW(lptstrfilename: *const u16, lpdwhandle: *mut u32) -> u32;
    fn GetFileVersionInfoW(
        lptstrfilename: *const u16,
        dwhandle: u32,
        dwlen: u32,
        lpdata: *mut c_void,
    ) -> i32;
    fn VerQueryValueW(
        pblock: *const c_void,
        lpsubblock: *const u16,
        lplpbuffer: *mut *mut c_void,
        pulen: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
#[repr(C)]
struct VsFixedFileInfo {
    dw_signature: u32,
    dw_struc_version: u32,
    dw_file_version_ms: u32,
    dw_file_version_ls: u32,
    dw_product_version_ms: u32,
    dw_product_version_ls: u32,
    dw_file_flags_mask: u32,
    dw_file_flags: u32,
    dw_file_os: u32,
    dw_file_type: u32,
    dw_file_subtype: u32,
    dw_file_date_ms: u32,
    dw_file_date_ls: u32,
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn read_product_version(file_path: &str) -> String {
    let wide_path = to_wide_null(file_path);
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(wide_path.as_ptr(), &mut handle);
        if size == 0 {
            return "Unknown".to_string();
        }

        let mut buffer = vec![0u8; size as usize];
        if GetFileVersionInfoW(
            wide_path.as_ptr(),
            handle,
            size,
            buffer.as_mut_ptr().cast(),
        ) == 0
        {
            return "Unknown".to_string();
        }

        // First try StringFileInfo ProductVersion via translation table
        let trans_query = to_wide_null("\\VarFileInfo\\Translation");
        let mut trans_ptr: *mut c_void = std::ptr::null_mut();
        let mut trans_len: u32 = 0;
        if VerQueryValueW(
            buffer.as_ptr().cast(),
            trans_query.as_ptr(),
            &mut trans_ptr,
            &mut trans_len,
        ) != 0
            && !trans_ptr.is_null()
            && trans_len >= 4
        {
            let lang_cp = std::slice::from_raw_parts(trans_ptr as *const u16, 2);
            let sub = format!(
                "\\StringFileInfo\\{:04x}{:04x}\\ProductVersion",
                lang_cp[0], lang_cp[1]
            );
            let sub_w = to_wide_null(&sub);
            let mut val_ptr: *mut c_void = std::ptr::null_mut();
            let mut val_len: u32 = 0;
            if VerQueryValueW(
                buffer.as_ptr().cast(),
                sub_w.as_ptr(),
                &mut val_ptr,
                &mut val_len,
            ) != 0
                && !val_ptr.is_null()
                && val_len > 0
            {
                let slice = std::slice::from_raw_parts(val_ptr as *const u16, val_len as usize);
                let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let raw = String::from_utf16_lossy(&slice[..end])
                    .trim()
                    .replace(',', ".");
                if !raw.is_empty() {
                    return raw;
                }
            }
        }

        // Fallback to VS_FIXEDFILEINFO ProductVersion
        let root_query = to_wide_null("\\");
        let mut info_ptr: *mut c_void = std::ptr::null_mut();
        let mut info_len: u32 = 0;
        if VerQueryValueW(
            buffer.as_ptr().cast(),
            root_query.as_ptr(),
            &mut info_ptr,
            &mut info_len,
        ) != 0
            && !info_ptr.is_null()
            && (info_len as usize) >= std::mem::size_of::<VsFixedFileInfo>()
        {
            let info = &*(info_ptr as *const VsFixedFileInfo);
            let major = (info.dw_product_version_ms >> 16) & 0xFFFF;
            let minor = info.dw_product_version_ms & 0xFFFF;
            let build = (info.dw_product_version_ls >> 16) & 0xFFFF;
            let rev = info.dw_product_version_ls & 0xFFFF;
            if major != 0 || minor != 0 || build != 0 || rev != 0 {
                return format!("{major}.{minor}.{build}.{rev}");
            }
        }

        "Unknown".to_string()
    }
}

#[cfg(not(windows))]
pub fn read_product_version(_file_path: &str) -> String {
    "Unknown".to_string()
}

pub fn normalize_nuget_version(ver: &str) -> String {
    if ver.is_empty() || ver == "Unknown" {
        return "Unknown".to_string();
    }
    let trimmed = ver.trim().trim_start_matches(['v', 'V']);
    let base = trimmed.split_whitespace().next().unwrap_or(trimmed);
    let mut parts: Vec<String> = base.split('.').map(|s| s.trim().to_string()).collect();
    while parts.len() < 3 {
        parts.push("0".to_string());
    }
    parts[..3].join(".")
}

/// Normalizes DXC / GitHub release versions (e.g. `"1.10.2611.19 (b6a4228f9)"` -> `"1.10.2611.19"`,
/// `"v1.10.2611"` -> `"1.10.2611"`).
pub fn normalize_release_version(ver: &str) -> String {
    let trimmed = ver.trim();
    if trimmed.is_empty() || trimmed == "Unknown" {
        return "Unknown".to_string();
    }
    let no_v = trimmed.trim_start_matches(['v', 'V']);
    let head = no_v.split_whitespace().next().unwrap_or(no_v).trim();
    if head.is_empty() {
        "Unknown".to_string()
    } else {
        head.to_string()
    }
}

/// Inspects a file's PE COFF header and returns `Some(machine_u16)` if it is a valid PE binary,
/// or `None` if it is not a PE binary.
/// Standard constants: `0x8664` = AMD64 (x64), `0x014C` = I386 (x86), `0xAA64` = ARM64.
pub fn read_pe_machine(path: &std::path::Path) -> Option<u16> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let pe_offset = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if pe_offset < 64 || pe_offset > 16 * 1024 * 1024 {
        return None;
    }
    file.seek(SeekFrom::Start(pe_offset)).ok()?;
    let mut pe_hdr = [0u8; 6];
    file.read_exact(&mut pe_hdr).ok()?;
    if &pe_hdr[0..4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([pe_hdr[4], pe_hdr[5]]))
}

/// Returns `true` if the file is a valid PE binary whose architecture is NOT x64 (`AMD64 = 0x8664`),
/// preventing accidental replacement of x86/ARM64 DLLs with x64 binaries.
pub fn is_pe_non_x64(path: &std::path::Path) -> bool {
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    matches!(read_pe_machine(path), Some(machine) if machine != IMAGE_FILE_MACHINE_AMD64)
}

/// Returns `true` if the file is a valid x64 PE binary (`MZ` + `PE\0\0` + `AMD64`).
pub fn is_valid_x64_pe(path: &std::path::Path) -> bool {
    const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
    read_pe_machine(path) == Some(IMAGE_FILE_MACHINE_AMD64)
}
