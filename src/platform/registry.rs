use std::collections::HashMap;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY,
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_BINARY, REG_DWORD,
    REG_EXPAND_SZ, REG_MULTI_SZ, REG_NONE, REG_SZ,
};

#[derive(Clone, Debug)]
pub struct RegValueEntry {
    pub value_type: String,
    pub value: String,
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn parse_key_path(full_key_path: &str) -> Option<(HKEY, String)> {
    let (root_str, sub_key) = match full_key_path.find('\\') {
        Some(idx) => (&full_key_path[..idx], &full_key_path[idx + 1..]),
        None => (full_key_path, ""),
    };

    let root = match root_str.to_ascii_uppercase().as_str() {
        "HKLM" | "HKEY_LOCAL_MACHINE" => HKEY_LOCAL_MACHINE,
        "HKCU" | "HKEY_CURRENT_USER" => HKEY_CURRENT_USER,
        "HKCR" | "HKEY_CLASSES_ROOT" => HKEY_CLASSES_ROOT,
        _ => return None,
    };

    Some((root, sub_key.to_string()))
}

#[cfg(windows)]
fn decode_utf16_bytes(bytes: &[u8]) -> String {
    let mut u16s: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .collect();
    while u16s.last() == Some(&0) {
        u16s.pop();
    }
    String::from_utf16_lossy(&u16s)
}

#[cfg(windows)]
fn decode_reg_data(reg_type: u32, data: &[u8]) -> String {
    match reg_type {
        REG_SZ | REG_EXPAND_SZ => decode_utf16_bytes(data),
        REG_DWORD => {
            if data.len() >= 4 {
                u32::from_le_bytes([data[0], data[1], data[2], data[3]]).to_string()
            } else {
                "0".to_string()
            }
        }
        REG_MULTI_SZ => {
            let raw = decode_utf16_bytes(data);
            raw.split('\0')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(",")
        }
        REG_BINARY => hex::encode(data),
        _ => decode_utf16_bytes(data),
    }
}

#[cfg(windows)]
fn reg_type_name(reg_type: u32) -> String {
    match reg_type {
        REG_NONE => "REG_NONE".to_string(),
        REG_SZ => "REG_SZ".to_string(),
        REG_EXPAND_SZ => "REG_EXPAND_SZ".to_string(),
        REG_BINARY => "REG_BINARY".to_string(),
        REG_DWORD => "REG_DWORD".to_string(),
        REG_MULTI_SZ => "REG_MULTI_SZ".to_string(),
        other => format!("REG_TYPE_{other}"),
    }
}

#[cfg(windows)]
fn query_open_key_value(
    hkey: HKEY,
    val_w: &[u16],
    stack_buf: &mut [u8; 512],
) -> Option<String> {
    unsafe {
        let mut reg_type: u32 = 0;
        let mut size = stack_buf.len() as u32;
        let status = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            stack_buf.as_mut_ptr(),
            &mut size,
        );
        if status == ERROR_SUCCESS {
            let valid = (size as usize).min(stack_buf.len());
            return Some(decode_reg_data(reg_type, &stack_buf[..valid]));
        }
        if status != ERROR_MORE_DATA {
            return None;
        }

        let mut heap_buf = vec![0u8; (size as usize) + 2];
        let mut size2 = heap_buf.len() as u32;
        let mut reg_type2: u32 = 0;
        let status2 = RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type2,
            heap_buf.as_mut_ptr(),
            &mut size2,
        );
        if status2 != ERROR_SUCCESS {
            return None;
        }

        let valid = (size2 as usize).min(heap_buf.len());
        Some(decode_reg_data(reg_type2, &heap_buf[..valid]))
    }
}

#[cfg(windows)]
pub fn reg_read_value(full_key_path: &str, value_name: &str) -> Option<String> {
    let (root, sub_key) = parse_key_path(full_key_path)?;
    let sub_w = to_wide_null(&sub_key);
    let val_w = to_wide_null(value_name);

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let status = RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey);
        if status != ERROR_SUCCESS {
            return None;
        }

        let mut stack_buf = [0u8; 512];
        let result = query_open_key_value(hkey, &val_w, &mut stack_buf);
        RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn reg_read_value(_full_key_path: &str, _value_name: &str) -> Option<String> {
    None
}

/// Opens a registry key once and reads only the requested value names using a small
/// stack buffer, avoiding full-key enumeration and large per-key heap allocations.
#[cfg(windows)]
pub fn reg_read_selected_values(
    full_key_path: &str,
    value_names: &[&str],
) -> HashMap<String, String> {
    let Some((root, sub_key)) = parse_key_path(full_key_path) else {
        return HashMap::new();
    };
    let sub_w = to_wide_null(&sub_key);

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return HashMap::new();
        }

        let mut result = HashMap::with_capacity(value_names.len());
        let mut stack_buf = [0u8; 512];
        let mut name_w = Vec::with_capacity(32);

        for &name in value_names {
            name_w.clear();
            name_w.extend(name.encode_utf16());
            name_w.push(0);
            if let Some(val) = query_open_key_value(hkey, &name_w, &mut stack_buf) {
                result.insert(name.to_string(), val);
            }
        }

        RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn reg_read_selected_values(
    _full_key_path: &str,
    _value_names: &[&str],
) -> HashMap<String, String> {
    HashMap::new()
}

#[cfg(windows)]
pub fn reg_enum_subkeys(full_key_path: &str) -> Vec<String> {
    let Some((root, sub_key)) = parse_key_path(full_key_path) else {
        return Vec::new();
    };
    let sub_w = to_wide_null(&sub_key);

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return Vec::new();
        }

        let mut results = Vec::new();
        let mut name_buf = vec![0u16; 260];
        let mut index = 0u32;

        loop {
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumKeyExW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if status == ERROR_NO_MORE_ITEMS || status != ERROR_SUCCESS {
                break;
            }
            let len = (name_len as usize).min(name_buf.len());
            results.push(String::from_utf16_lossy(&name_buf[..len]));
            index += 1;
        }

        RegCloseKey(hkey);
        results
    }
}

#[cfg(not(windows))]
pub fn reg_enum_subkeys(_full_key_path: &str) -> Vec<String> {
    Vec::new()
}

#[cfg(windows)]
pub fn reg_read_all_values(full_key_path: &str) -> HashMap<String, RegValueEntry> {
    let Some((root, sub_key)) = parse_key_path(full_key_path) else {
        return HashMap::new();
    };
    let sub_w = to_wide_null(&sub_key);

    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
            return HashMap::new();
        }

        let mut result = HashMap::new();
        let mut name_buf = vec![0u16; 256];
        let mut data_buf = vec![0u8; 1024];
        let mut index = 0u32;

        loop {
            let mut name_len = name_buf.len() as u32;
            let mut reg_type: u32 = 0;
            let mut data_len = data_buf.len() as u32;

            let status = RegEnumValueW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                &mut reg_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            );

            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status == ERROR_MORE_DATA {
                let mut grew = false;
                if (data_len as usize) > data_buf.len() && (data_len as usize) <= 65536 {
                    data_buf.resize((data_len as usize) + 2, 0);
                    grew = true;
                }
                if name_buf.len() < 16384 && (name_len as usize) + 1 >= name_buf.len() {
                    name_buf.resize((name_buf.len() * 2).min(16384), 0);
                    grew = true;
                }
                if grew {
                    continue;
                }
                index += 1;
                continue;
            }
            index += 1;
            if status != ERROR_SUCCESS {
                break;
            }

            let nlen = (name_len as usize).min(name_buf.len());
            let name = String::from_utf16_lossy(&name_buf[..nlen]);
            let dlen = (data_len as usize).min(data_buf.len());
            let value = decode_reg_data(reg_type, &data_buf[..dlen]);
            let key = if name.is_empty() {
                "(Default)".to_string()
            } else {
                name
            };
            result.insert(
                key,
                RegValueEntry {
                    value_type: reg_type_name(reg_type),
                    value,
                },
            );
        }

        RegCloseKey(hkey);
        result
    }
}

#[cfg(not(windows))]
pub fn reg_read_all_values(_full_key_path: &str) -> HashMap<String, RegValueEntry> {
    HashMap::new()
}
