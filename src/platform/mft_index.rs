//! Native NTFS MFT index + binary cache (v7) + USN Journal delta updates + Win32 fallbacks.
//!
//! Optimized for low memory usage:
//! - Filters entries on ingest (`is_dir || *.exe || appxmanifest.xml`) instead of retaining all files.
//! - Uses compact `Box<str>` names and tracks only `appxmanifest.xml` refs directly instead of
//!   maintaining a second full `HashMap<String, HashSet<u64>>` across hundreds of thousands of files.
//! - Supports per-drive eviction (`evict_drive_cache`) and full teardown (`invalidate_cache`) so
//!   transient scan memory drops to 0 bytes as soon as game discovery completes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::RwLock;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetFileAttributesW, GetLogicalDriveStringsW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, INVALID_FILE_ATTRIBUTES,
    OPEN_EXISTING,
};
#[cfg(windows)]
use windows_sys::Win32::System::IO::DeviceIoControl;

const DRIVE_FIXED_VAL: u32 = 3;
const FSCTL_ENUM_USN_DATA_CODE: u32 = 0x0009_00B3;
const FSCTL_QUERY_USN_JOURNAL_CODE: u32 = 0x0009_00F4;
const FSCTL_READ_USN_JOURNAL_CODE: u32 = 0x0009_00BB;

const USN_REASON_FILE_CREATE: u32 = 0x0000_0100;
const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;
const USN_REASON_RENAME_OLD_NAME: u32 = 0x0000_1000;
const USN_REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;
const DELTA_REASON_MASK: u32 = USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_RENAME_OLD_NAME;

const MFT_CACHE_MAGIC: u32 = 0x4D46_5443; // "MFTC"
const MFT_CACHE_VERSION: u8 = 7;
const HEADER_SIZE: usize = 29;
const REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const APPX_MANIFEST_NAME: &str = "appxmanifest.xml";

#[derive(Clone, Debug)]
struct MftEntry {
    name: Box<str>,
    parent_ref: u64,
    is_dir: bool,
}

#[derive(Default)]
struct DriveIndex {
    files_by_ref: HashMap<u64, MftEntry>,
    appx_manifest_refs: HashSet<u64>,
    children_by_parent: HashMap<u64, Vec<u64>>,
    last_usn: i64,
    journal_id: u64,
}

#[derive(Clone, Debug)]
pub struct DirEntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub full_path: String,
}

static DRIVE_CACHE: OnceLock<RwLock<HashMap<char, DriveIndex>>> = OnceLock::new();

fn drive_cache() -> &'static RwLock<HashMap<char, DriveIndex>> {
    DRIVE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn ends_with_exe(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe")
}

fn is_tracked_mft_entry(name: &str, is_dir: bool) -> bool {
    is_dir || ends_with_exe(name) || name.eq_ignore_ascii_case(APPX_MANIFEST_NAME)
}

fn mft_cache_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("GameOptima").join("mft_cache")
}

fn cache_file_path(drive: char) -> PathBuf {
    mft_cache_dir().join(format!("mft_{}.bin", drive.to_ascii_uppercase()))
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
pub fn get_fixed_drive_letters() -> Vec<char> {
    let mut buf = [0u16; 256];
    let written = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    if written == 0 {
        return vec!['C'];
    }

    let mut drives = Vec::new();
    let slice = &buf[..written.min(buf.len())];
    for part in slice.split(|&c| c == 0) {
        if part.len() >= 3 && part[1] == b':' as u16 && part[2] == b'\\' as u16 {
            let root_w = [part[0], part[1], part[2], 0];
            let drive_type = unsafe { GetDriveTypeW(root_w.as_ptr()) };
            if drive_type == DRIVE_FIXED_VAL
                && let Some(ch) = char::from_u32(part[0] as u32)
            {
                drives.push(ch.to_ascii_uppercase());
            }
        }
    }

    if drives.is_empty() {
        vec!['C']
    } else {
        drives
    }
}

#[cfg(not(windows))]
pub fn get_fixed_drive_letters() -> Vec<char> {
    vec!['C']
}

#[cfg(windows)]
pub fn native_file_exists(full_path: &str) -> bool {
    if full_path.is_empty() {
        return false;
    }
    let w = to_wide_null(full_path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES
}

#[cfg(not(windows))]
pub fn native_file_exists(full_path: &str) -> bool {
    Path::new(full_path).exists()
}

#[cfg(windows)]
pub fn native_is_directory(full_path: &str) -> bool {
    if full_path.is_empty() {
        return false;
    }
    let w = to_wide_null(full_path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
}

#[cfg(not(windows))]
pub fn native_is_directory(full_path: &str) -> bool {
    Path::new(full_path).is_dir()
}

fn build_children_index(files_by_ref: &HashMap<u64, MftEntry>) -> HashMap<u64, Vec<u64>> {
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for (&file_ref, entry) in files_by_ref {
        children.entry(entry.parent_ref).or_default().push(file_ref);
    }
    children
}

fn remove_from_index(
    files_by_ref: &mut HashMap<u64, MftEntry>,
    appx_manifest_refs: &mut HashSet<u64>,
    file_ref: u64,
) {
    files_by_ref.remove(&file_ref);
    appx_manifest_refs.remove(&file_ref);
}

fn upsert_index(
    files_by_ref: &mut HashMap<u64, MftEntry>,
    appx_manifest_refs: &mut HashSet<u64>,
    file_ref: u64,
    name: String,
    parent_ref: u64,
    is_dir: bool,
) {
    if !is_tracked_mft_entry(&name, is_dir) {
        remove_from_index(files_by_ref, appx_manifest_refs, file_ref);
        return;
    }
    if !is_dir && name.eq_ignore_ascii_case(APPX_MANIFEST_NAME) {
        appx_manifest_refs.insert(file_ref);
    } else {
        appx_manifest_refs.remove(&file_ref);
    }
    files_by_ref.insert(
        file_ref,
        MftEntry {
            name: name.into_boxed_str(),
            parent_ref,
            is_dir,
        },
    );
}

fn save_drive_cache(drive: char, index: &DriveIndex, next_usn: i64, journal_id: u64) {
    let dir = mft_cache_dir();
    if fs::create_dir_all(&dir).is_err() {
        return;
    }

    let mut filtered: Vec<(u64, &MftEntry)> = Vec::with_capacity(index.files_by_ref.len());
    let mut total_size = HEADER_SIZE;

    for (&file_ref, entry) in &index.files_by_ref {
        if is_tracked_mft_entry(&entry.name, entry.is_dir) {
            let name_bytes = entry.name.encode_utf16().count() * 2;
            if name_bytes <= u16::MAX as usize {
                filtered.push((file_ref, entry));
                total_size += 8 + 8 + 1 + 2 + name_bytes;
            }
        }
    }

    let mut buf = Vec::with_capacity(total_size);
    buf.extend_from_slice(&MFT_CACHE_MAGIC.to_le_bytes());
    buf.push(MFT_CACHE_VERSION);
    buf.push(drive.to_ascii_uppercase() as u8);
    buf.extend_from_slice(&journal_id.to_le_bytes());
    buf.extend_from_slice(&next_usn.to_le_bytes());
    buf.extend_from_slice(&(filtered.len() as u32).to_le_bytes());
    buf.extend_from_slice(&[0u8; 3]);

    let mut utf16_scratch = Vec::with_capacity(128);
    for (file_ref, entry) in filtered {
        utf16_scratch.clear();
        utf16_scratch.extend(entry.name.encode_utf16());
        let name_byte_len = (utf16_scratch.len() * 2) as u16;
        buf.extend_from_slice(&file_ref.to_le_bytes());
        buf.extend_from_slice(&entry.parent_ref.to_le_bytes());
        buf.push(if entry.is_dir { 1 } else { 0 });
        buf.extend_from_slice(&name_byte_len.to_le_bytes());
        for &unit in &utf16_scratch {
            buf.extend_from_slice(&unit.to_le_bytes());
        }
    }

    let _ = fs::write(cache_file_path(drive), buf);
}

fn load_drive_cache(drive: char) -> Option<DriveIndex> {
    let buf = fs::read(cache_file_path(drive)).ok()?;
    if buf.len() < HEADER_SIZE {
        return None;
    }

    let magic = u32::from_le_bytes(buf[0..4].try_into().ok()?);
    if magic != MFT_CACHE_MAGIC {
        return None;
    }
    let version = buf[4];
    if version != MFT_CACHE_VERSION {
        return None;
    }
    let drive_char = buf[5];
    if drive_char != drive.to_ascii_uppercase() as u8 {
        return None;
    }

    let journal_id = u64::from_le_bytes(buf[6..14].try_into().ok()?);
    let next_usn = i64::from_le_bytes(buf[14..22].try_into().ok()?);
    let entry_count = u32::from_le_bytes(buf[22..26].try_into().ok()?) as usize;

    let mut offset = HEADER_SIZE;
    let mut files_by_ref = HashMap::with_capacity(entry_count);
    let mut appx_manifest_refs = HashSet::new();
    let mut u16_scratch = Vec::with_capacity(128);

    for _ in 0..entry_count {
        if offset + 19 > buf.len() {
            break;
        }
        let file_ref = u64::from_le_bytes(buf[offset..offset + 8].try_into().ok()?) & REF_MASK;
        offset += 8;
        let parent_ref = u64::from_le_bytes(buf[offset..offset + 8].try_into().ok()?) & REF_MASK;
        offset += 8;
        let is_dir = buf[offset] == 1;
        offset += 1;
        let name_len = u16::from_le_bytes(buf[offset..offset + 2].try_into().ok()?) as usize;
        offset += 2;
        if offset + name_len > buf.len() {
            break;
        }
        u16_scratch.clear();
        for c in buf[offset..offset + name_len].as_chunks::<2>().0 {
            u16_scratch.push(u16::from_le_bytes(*c));
        }
        offset += name_len;

        let name = String::from_utf16_lossy(&u16_scratch);
        if !is_tracked_mft_entry(&name, is_dir) {
            continue;
        }
        if !is_dir && name.eq_ignore_ascii_case(APPX_MANIFEST_NAME) {
            appx_manifest_refs.insert(file_ref);
        }
        files_by_ref.insert(
            file_ref,
            MftEntry {
                name: name.into_boxed_str(),
                parent_ref,
                is_dir,
            },
        );
    }

    drop(buf);
    let children_by_parent = build_children_index(&files_by_ref);
    Some(DriveIndex {
        files_by_ref,
        appx_manifest_refs,
        children_by_parent,
        last_usn: next_usn,
        journal_id,
    })
}

#[cfg(windows)]
fn open_volume_handle(drive: char) -> Option<HANDLE> {
    let vol = format!("\\\\.\\{}:", drive.to_ascii_uppercase());
    let wide = to_wide_null(&vol);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(handle)
    }
}

#[cfg(windows)]
struct UsnJournalInfo {
    journal_id: u64,
    next_usn: i64,
    lowest_valid_usn: i64,
}

#[cfg(windows)]
fn query_usn_journal(handle: HANDLE) -> Option<UsnJournalInfo> {
    let mut out_buf = [0u8; 80];
    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL_CODE,
            std::ptr::null(),
            0,
            out_buf.as_mut_ptr().cast(),
            out_buf.len() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || bytes_returned < 32 {
        return None;
    }

    Some(UsnJournalInfo {
        journal_id: u64::from_le_bytes(out_buf[0..8].try_into().ok()?),
        next_usn: i64::from_le_bytes(out_buf[16..24].try_into().ok()?),
        lowest_valid_usn: i64::from_le_bytes(out_buf[24..32].try_into().ok()?),
    })
}

#[cfg(windows)]
fn apply_usn_deltas(
    handle: HANDLE,
    journal_id: u64,
    mut start_usn: i64,
    files_by_ref: &mut HashMap<u64, MftEntry>,
    appx_manifest_refs: &mut HashSet<u64>,
) -> (i64, usize) {
    let mut in_buf = [0u8; 40];
    in_buf[0..8].copy_from_slice(&start_usn.to_le_bytes());
    in_buf[8..12].copy_from_slice(&DELTA_REASON_MASK.to_le_bytes());
    in_buf[32..40].copy_from_slice(&journal_id.to_le_bytes());

    let mut out_buf = vec![0u8; 64 * 1024];
    let mut u16_scratch = Vec::with_capacity(128);
    let mut bytes_returned: u32 = 0;
    let mut current_next_usn = start_usn;
    let mut total_changes = 0usize;

    loop {
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_READ_USN_JOURNAL_CODE,
                in_buf.as_ptr().cast(),
                in_buf.len() as u32,
                out_buf.as_mut_ptr().cast(),
                out_buf.len() as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || bytes_returned <= 8 {
            break;
        }

        let total_bytes = bytes_returned as usize;
        let next_usn = i64::from_le_bytes(out_buf[0..8].try_into().unwrap_or([0; 8]));

        let mut offset = 8usize;
        while offset + 60 <= total_bytes {
            let record_len =
                u32::from_le_bytes(out_buf[offset..offset + 4].try_into().unwrap_or([0; 4]))
                    as usize;
            if record_len < 60 || offset + record_len > total_bytes {
                break;
            }

            let reason = u32::from_le_bytes(
                out_buf[offset + 40..offset + 44]
                    .try_into()
                    .unwrap_or([0; 4]),
            );
            let file_ref = u64::from_le_bytes(
                out_buf[offset + 8..offset + 16].try_into().unwrap_or([0; 8]),
            ) & REF_MASK;
            let parent_ref = u64::from_le_bytes(
                out_buf[offset + 16..offset + 24]
                    .try_into()
                    .unwrap_or([0; 8]),
            ) & REF_MASK;
            let attrs = u32::from_le_bytes(
                out_buf[offset + 52..offset + 56]
                    .try_into()
                    .unwrap_or([0; 4]),
            );
            let name_len = u16::from_le_bytes(
                out_buf[offset + 56..offset + 58]
                    .try_into()
                    .unwrap_or([0; 2]),
            ) as usize;
            let name_off = u16::from_le_bytes(
                out_buf[offset + 58..offset + 60]
                    .try_into()
                    .unwrap_or([0; 2]),
            ) as usize;

            if name_len > 0 && name_off >= 60 && offset + name_off + name_len <= total_bytes {
                u16_scratch.clear();
                for c in out_buf[offset + name_off..offset + name_off + name_len]
                    .as_chunks::<2>()
                    .0
                {
                    u16_scratch.push(u16::from_le_bytes(*c));
                }
                let name = String::from_utf16_lossy(&u16_scratch);
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;

                if (reason & USN_REASON_FILE_DELETE) != 0 {
                    if files_by_ref.contains_key(&file_ref) {
                        remove_from_index(files_by_ref, appx_manifest_refs, file_ref);
                        total_changes += 1;
                    }
                } else if (reason & (USN_REASON_FILE_CREATE | USN_REASON_RENAME_NEW_NAME)) != 0 {
                    if is_tracked_mft_entry(&name, is_dir) || files_by_ref.contains_key(&file_ref) {
                        upsert_index(
                            files_by_ref,
                            appx_manifest_refs,
                            file_ref,
                            name,
                            parent_ref,
                            is_dir,
                        );
                        total_changes += 1;
                    }
                } else if (reason & USN_REASON_RENAME_OLD_NAME) != 0
                    && files_by_ref.contains_key(&file_ref)
                {
                    remove_from_index(files_by_ref, appx_manifest_refs, file_ref);
                    total_changes += 1;
                }
            }

            offset += record_len;
        }

        current_next_usn = next_usn;
        if next_usn <= start_usn {
            break;
        }
        in_buf[0..8].copy_from_slice(&next_usn.to_le_bytes());
        start_usn = next_usn;
    }

    (current_next_usn, total_changes)
}

#[cfg(windows)]
fn scan_drive_mft(drive: char) -> Option<DriveIndex> {
    let handle = open_volume_handle(drive)?;
    let mut files_by_ref: HashMap<u64, MftEntry> = HashMap::new();
    let mut appx_manifest_refs: HashSet<u64> = HashSet::new();

    let mut in_buf = [0u8; 24];
    in_buf[16..24].copy_from_slice(&i64::MAX.to_le_bytes());
    let mut out_buf = vec![0u8; 128 * 1024];
    let mut u16_scratch = Vec::with_capacity(128);
    let mut bytes_returned: u32 = 0;
    let mut got_any_data = false;

    loop {
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA_CODE,
                in_buf.as_ptr().cast(),
                in_buf.len() as u32,
                out_buf.as_mut_ptr().cast(),
                out_buf.len() as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || bytes_returned <= 8 {
            break;
        }

        got_any_data = true;
        let total_bytes = bytes_returned as usize;
        let next_ref = u64::from_le_bytes(out_buf[0..8].try_into().unwrap_or([0; 8]));

        let mut offset = 8usize;
        while offset + 60 <= total_bytes {
            let record_len =
                u32::from_le_bytes(out_buf[offset..offset + 4].try_into().unwrap_or([0; 4]))
                    as usize;
            if record_len < 60 || offset + record_len > total_bytes {
                break;
            }

            let attrs = u32::from_le_bytes(
                out_buf[offset + 52..offset + 56]
                    .try_into()
                    .unwrap_or([0; 4]),
            );
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let name_len = u16::from_le_bytes(
                out_buf[offset + 56..offset + 58]
                    .try_into()
                    .unwrap_or([0; 2]),
            ) as usize;
            let name_off = u16::from_le_bytes(
                out_buf[offset + 58..offset + 60]
                    .try_into()
                    .unwrap_or([0; 2]),
            ) as usize;

            if name_len > 0 && name_off >= 60 && offset + name_off + name_len <= total_bytes {
                u16_scratch.clear();
                for c in out_buf[offset + name_off..offset + name_off + name_len]
                    .as_chunks::<2>()
                    .0
                {
                    u16_scratch.push(u16::from_le_bytes(*c));
                }
                let name = String::from_utf16_lossy(&u16_scratch);
                if is_tracked_mft_entry(&name, is_dir) {
                    let file_ref = u64::from_le_bytes(
                        out_buf[offset + 8..offset + 16].try_into().unwrap_or([0; 8]),
                    ) & REF_MASK;
                    let parent_ref = u64::from_le_bytes(
                        out_buf[offset + 16..offset + 24]
                            .try_into()
                            .unwrap_or([0; 8]),
                    ) & REF_MASK;
                    if !is_dir && name.eq_ignore_ascii_case(APPX_MANIFEST_NAME) {
                        appx_manifest_refs.insert(file_ref);
                    }
                    files_by_ref.insert(
                        file_ref,
                        MftEntry {
                            name: name.into_boxed_str(),
                            parent_ref,
                            is_dir,
                        },
                    );
                }
            }

            offset += record_len;
        }

        in_buf[0..8].copy_from_slice(&next_ref.to_le_bytes());
    }

    unsafe {
        CloseHandle(handle);
    }

    if !got_any_data {
        return None;
    }

    let children_by_parent = build_children_index(&files_by_ref);
    Some(DriveIndex {
        files_by_ref,
        appx_manifest_refs,
        children_by_parent,
        last_usn: 0,
        journal_id: 0,
    })
}

pub fn refresh_drive_index(drive_letter: char) {
    let upper = drive_letter.to_ascii_uppercase();

    #[cfg(windows)]
    {
        // Strategy 1: In-memory delta
        {
            let mut cache = drive_cache().write();
            if let Some(existing) = cache.get_mut(&upper)
                && !existing.files_by_ref.is_empty()
                && existing.journal_id != 0
                && let Some(handle) = open_volume_handle(upper)
            {
                let applied = if let Some(ji) = query_usn_journal(handle)
                    && ji.journal_id == existing.journal_id
                    && existing.last_usn >= ji.lowest_valid_usn
                {
                    let (next_usn, changes) = apply_usn_deltas(
                        handle,
                        ji.journal_id,
                        existing.last_usn,
                        &mut existing.files_by_ref,
                        &mut existing.appx_manifest_refs,
                    );
                    if changes > 0 {
                        existing.children_by_parent = build_children_index(&existing.files_by_ref);
                    }
                    existing.last_usn = next_usn;
                    existing.journal_id = ji.journal_id;
                    true
                } else {
                    false
                };
                unsafe {
                    CloseHandle(handle);
                }
                if applied {
                    return;
                }
            }
        }

        // Strategy 2: Disk cache + delta (only load disk cache when volume handle is accessible!)
        if let Some(handle) = open_volume_handle(upper) {
            let ji_opt = query_usn_journal(handle);
            if let Some(ji) = ji_opt
                && let Some(mut cached) = load_drive_cache(upper)
                && !cached.files_by_ref.is_empty()
                && ji.journal_id == cached.journal_id
                && cached.last_usn >= ji.lowest_valid_usn
            {
                let (next_usn, changes) = apply_usn_deltas(
                    handle,
                    ji.journal_id,
                    cached.last_usn,
                    &mut cached.files_by_ref,
                    &mut cached.appx_manifest_refs,
                );
                if changes > 0 {
                    cached.children_by_parent = build_children_index(&cached.files_by_ref);
                    save_drive_cache(upper, &cached, next_usn, ji.journal_id);
                }
                cached.last_usn = next_usn;
                cached.journal_id = ji.journal_id;
                unsafe {
                    CloseHandle(handle);
                }
                drive_cache().write().insert(upper, cached);
                return;
            }
            unsafe {
                CloseHandle(handle);
            }

            // Strategy 3: Full MFT scan (already filtered to tracked entries)
            if let Some(mut index) = scan_drive_mft(upper) {
                if let Some(h2) = open_volume_handle(upper) {
                    if let Some(ji) = query_usn_journal(h2) {
                        index.last_usn = ji.next_usn;
                        index.journal_id = ji.journal_id;
                        save_drive_cache(upper, &index, ji.next_usn, ji.journal_id);
                    }
                    unsafe {
                        CloseHandle(h2);
                    }
                }
                drive_cache().write().insert(upper, index);
                return;
            }
        }
    }

    // Strategy 4: Fallback (no admin / non-NTFS)
    drive_cache().write().insert(upper, DriveIndex::default());
}

pub fn ensure_mft_index() {
    for drive in get_fixed_drive_letters() {
        refresh_drive_index(drive);
    }
}

/// Immediately drops the in-memory MFT structures for a single drive.
pub fn evict_drive_cache(drive_letter: char) {
    let upper = drive_letter.to_ascii_uppercase();
    let mut guard = drive_cache().write();
    guard.remove(&upper);
    if guard.is_empty() {
        guard.shrink_to_fit();
    }
}

/// Drops all in-memory MFT structures across all drives so idle RAM drops to zero.
pub fn invalidate_cache() {
    let mut guard = drive_cache().write();
    guard.clear();
    guard.shrink_to_fit();
}

fn split_drive_and_segments(full_path: &str) -> Option<(char, String, Vec<String>)> {
    let normalized = full_path.trim().replace('/', "\\");
    let bytes = normalized.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_uppercase();
    let rest = if normalized.len() > 2 {
        normalized[2..].trim_start_matches('\\')
    } else {
        ""
    };
    let segments: Vec<String> = rest
        .split('\\')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let canonical = if segments.is_empty() {
        format!("{drive}:\\")
    } else {
        format!("{drive}:\\{}", segments.join("\\"))
    };
    Some((drive, canonical, segments))
}

fn resolve_full_path(
    drive: char,
    file_ref: u64,
    files_by_ref: &HashMap<u64, MftEntry>,
) -> String {
    let mut parts = Vec::new();
    let mut current = file_ref;
    let mut visited = HashSet::new();

    while current != 0 && visited.insert(current) {
        let Some(entry) = files_by_ref.get(&current) else {
            break;
        };
        parts.push(&*entry.name);
        current = entry.parent_ref;
    }

    parts.reverse();
    let start = parts
        .iter()
        .position(|p| !p.starts_with('$'))
        .unwrap_or(parts.len());

    format!("{drive}:\\{}", parts[start..].join("\\"))
}

fn find_dir_ref(segments: &[String], index: &DriveIndex) -> Option<u64> {
    if segments.is_empty() {
        return Some(5);
    }
    let mut current_ref = 5u64;
    for segment in segments {
        let children = index.children_by_parent.get(&current_ref)?;
        let mut found = None;
        for &child_ref in children {
            if let Some(entry) = index.files_by_ref.get(&child_ref)
                && entry.is_dir
                && entry.name.eq_ignore_ascii_case(segment)
            {
                found = Some(child_ref);
                break;
            }
        }
        current_ref = found?;
    }
    Some(current_ref)
}

fn collect_child_dirs(
    parent_ref: u64,
    index: &DriveIndex,
    result: &mut HashSet<u64>,
    depth: usize,
    max_depth: usize,
) {
    if depth >= max_depth {
        return;
    }
    let Some(children) = index.children_by_parent.get(&parent_ref) else {
        return;
    };
    for &child_ref in children {
        if let Some(entry) = index.files_by_ref.get(&child_ref)
            && entry.is_dir
            && result.insert(child_ref)
        {
            collect_child_dirs(child_ref, index, result, depth + 1, max_depth);
        }
    }
}

pub fn mft_file_exists(full_path: &str) -> bool {
    if full_path.is_empty() {
        return false;
    }
    native_file_exists(full_path)
}

pub fn mft_is_directory(full_path: &str) -> bool {
    if full_path.is_empty() {
        return false;
    }
    native_is_directory(full_path)
}

pub fn mft_is_file(full_path: &str) -> bool {
    if full_path.is_empty() || native_is_directory(full_path) {
        return false;
    }
    native_file_exists(full_path)
}

pub fn mft_find_by_name(file_name: &str) -> Vec<String> {
    if file_name.is_empty() {
        return Vec::new();
    }
    let is_appx = file_name.eq_ignore_ascii_case(APPX_MANIFEST_NAME);
    let mut results = Vec::new();
    let cache = drive_cache().read();
    for (&drive, index) in cache.iter() {
        if is_appx {
            for &file_ref in &index.appx_manifest_refs {
                results.push(resolve_full_path(drive, file_ref, &index.files_by_ref));
            }
        } else {
            for (&file_ref, entry) in &index.files_by_ref {
                if entry.name.eq_ignore_ascii_case(file_name) {
                    results.push(resolve_full_path(drive, file_ref, &index.files_by_ref));
                }
            }
        }
    }
    results
}

pub fn mft_find_exes_under_dir(dir_path: &str, max_depth: usize) -> Vec<String> {
    if dir_path.is_empty() {
        return Vec::new();
    }
    let Some((drive, canonical, segments)) = split_drive_and_segments(dir_path) else {
        return fs_walk_for_exes(Path::new(dir_path), max_depth, 0);
    };

    let cache = drive_cache().read();
    if let Some(index) = cache.get(&drive)
        && !index.files_by_ref.is_empty()
    {
        let Some(dir_ref) = find_dir_ref(&segments, index) else {
            return Vec::new();
        };
        let mut allowed = HashSet::new();
        allowed.insert(dir_ref);
        collect_child_dirs(dir_ref, index, &mut allowed, 0, max_depth);

        let mut results = Vec::new();
        for parent_dir in allowed {
            if let Some(children) = index.children_by_parent.get(&parent_dir) {
                for &child_ref in children {
                    if let Some(entry) = index.files_by_ref.get(&child_ref)
                        && !entry.is_dir
                        && ends_with_exe(&entry.name)
                    {
                        results.push(resolve_full_path(drive, child_ref, &index.files_by_ref));
                    }
                }
            }
        }
        return results;
    }
    drop(cache);

    fs_walk_for_exes(Path::new(&canonical), max_depth, 0)
}

pub fn mft_list_dir(dir_path: &str) -> Vec<DirEntryInfo> {
    if dir_path.is_empty() {
        return Vec::new();
    }
    fs_list_dir(Path::new(dir_path))
}

fn fs_list_dir(dir: &Path) -> Vec<DirEntryInfo> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            DirEntryInfo {
                name: entry.file_name().to_string_lossy().to_string(),
                is_dir,
                full_path: path.to_string_lossy().to_string(),
            }
        })
        .collect()
}

pub fn fs_walk_for_exes(dir: &Path, max_depth: usize, depth: usize) -> Vec<String> {
    if depth > max_depth {
        return Vec::new();
    }
    let mut results = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return results;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_file() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if ends_with_exe(&name) {
                results.push(path.to_string_lossy().to_string());
            }
        } else if ft.is_dir() {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            if !name.eq_ignore_ascii_case(".git")
                && !name.eq_ignore_ascii_case("node_modules")
                && !name.eq_ignore_ascii_case("__pycache__")
            {
                results.extend(fs_walk_for_exes(&path, max_depth, depth + 1));
            }
        }
    }
    results
}

pub fn find_executable(executable_name: &str) -> Option<String> {
    let trimmed = executable_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let file_name = if ends_with_exe(trimmed) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.exe")
    };
    mft_find_by_name(&file_name).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_entry_filter_keeps_only_dirs_exes_and_appx_manifest() {
        assert!(is_tracked_mft_entry("Games", true));
        assert!(is_tracked_mft_entry("Overwatch.exe", false));
        assert!(is_tracked_mft_entry("GAME.EXE", false));
        assert!(is_tracked_mft_entry("AppxManifest.xml", false));
        assert!(!is_tracked_mft_entry("texture.png", false));
        assert!(!is_tracked_mft_entry("config.json", false));
        assert!(!is_tracked_mft_entry("readme.txt", false));
    }

    #[test]
    fn evict_and_invalidate_clear_drive_cache() {
        let mut idx = DriveIndex::default();
        upsert_index(
            &mut idx.files_by_ref,
            &mut idx.appx_manifest_refs,
            10,
            "AppxManifest.xml".to_string(),
            5,
            false,
        );
        upsert_index(
            &mut idx.files_by_ref,
            &mut idx.appx_manifest_refs,
            11,
            "ignored.png".to_string(),
            5,
            false,
        );
        assert_eq!(idx.files_by_ref.len(), 1);
        assert!(idx.appx_manifest_refs.contains(&10));

        drive_cache().write().insert('Z', idx);
        assert!(drive_cache().read().contains_key(&'Z'));
        evict_drive_cache('z');
        assert!(!drive_cache().read().contains_key(&'Z'));
    }
}
