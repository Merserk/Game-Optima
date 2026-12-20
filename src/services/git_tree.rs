//! Zero-REST-API GitHub tree resolver using Git Smart HTTP Protocol v2.
//!
//! GitHub's unauthenticated REST API (`api.github.com`) is strictly capped at
//! 60 requests/hour per IP. By speaking Git Smart HTTP v2 (`ls-refs` +
//! `fetch` with `deepen 1` and `filter blob:none`) directly to
//! `https://github.com/{repo}.git/git-upload-pack`, we resolve branches/tags
//! and extract exact Git blob SHA-1s for any directory in ~5-75 KB with
//! **zero** `api.github.com` quota consumed and **zero** DLL bytes transferred.

use std::collections::HashMap;
use std::io::Read;

use flate2::{Decompress, FlushDecompress, Status};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::models::package::GitRefSpec;

const MAX_PACK_OBJECTS: u32 = 200_000;
const MAX_OBJECT_BYTES: usize = 32 * 1024 * 1024;
const MAX_PACK_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedGitRef {
    /// Branch or tag name usable in `raw.githubusercontent.com/{repo}/{ref_name}/...`
    pub ref_name: String,
    /// 40-character lowercase hex commit SHA (peeled if annotated tag)
    pub commit_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitTreeFile {
    /// Exact filename casing in the repository (needed for case-sensitive raw URLs)
    pub name: String,
    /// Exact 40-character Git blob SHA-1 (`sha1("blob <size>\0<bytes>")`)
    pub sha: String,
}

#[derive(Debug, PartialEq, Eq)]
enum PktItem<'a> {
    Flush,
    Delim,
    ResponseEnd,
    Data(&'a [u8]),
}

fn push_pkt_line(out: &mut Vec<u8>, payload: &str) {
    let total = payload.len() + 4;
    let hdr = format!("{total:04x}");
    out.extend_from_slice(hdr.as_bytes());
    out.extend_from_slice(payload.as_bytes());
}

fn parse_pkt_lines(data: &[u8]) -> Result<Vec<PktItem<'_>>, String> {
    let mut items = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if pos + 4 > data.len() {
            return Err("Truncated pkt-line length header".to_string());
        }
        let hex_len = std::str::from_utf8(&data[pos..pos + 4])
            .map_err(|_| "Invalid UTF-8 in pkt-line header".to_string())?;
        let len = usize::from_str_radix(hex_len, 16)
            .map_err(|_| format!("Invalid pkt-line hex length: {hex_len}"))?;
        pos += 4;
        match len {
            0 => items.push(PktItem::Flush),
            1 => items.push(PktItem::Delim),
            2 => items.push(PktItem::ResponseEnd),
            3 => return Err("Invalid pkt-line length 0003".to_string()),
            n => {
                let payload_len = n - 4;
                if pos + payload_len > data.len() {
                    return Err("Truncated pkt-line payload".to_string());
                }
                items.push(PktItem::Data(&data[pos..pos + payload_len]));
                pos += payload_len;
            }
        }
    }
    Ok(items)
}

/// Parses a version tag like `v1.1.4`, `v1.10.2611`, or `v2.0.0-rc1` into
/// `(numeric_parts, is_stable)` for deterministic semver sorting.
pub fn parse_semver_tag_key(tag: &str) -> Option<(Vec<u64>, bool)> {
    let stripped = tag.trim().trim_start_matches(['v', 'V']);
    if stripped.is_empty() {
        return None;
    }
    let (core, is_stable) = match stripped.split_once('-') {
        Some((c, _)) => (c, false),
        None => (stripped, true),
    };
    let mut nums = Vec::new();
    for seg in core.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(seg.parse::<u64>().ok()?);
    }
    if nums.is_empty() {
        return None;
    }
    Some((nums, is_stable))
}

fn compare_semver_keys(a: &(Vec<u64>, bool), b: &(Vec<u64>, bool)) -> std::cmp::Ordering {
    let max_len = a.0.len().max(b.0.len());
    for i in 0..max_len {
        let av = a.0.get(i).copied().unwrap_or(0);
        let bv = b.0.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            std::cmp::Ordering::Equal => {}
            ord => return ord,
        }
    }
    // Stable release beats prerelease with identical numeric tuple
    a.1.cmp(&b.1)
}

fn is_hex40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses a Git protocol v2 `ls-refs` response into `(full_ref_name, commit_sha)` pairs.
fn parse_ls_refs_response(data: &[u8]) -> Result<Vec<(String, String)>, String> {
    let items = parse_pkt_lines(data)?;
    let mut refs = Vec::new();
    for item in items {
        if let PktItem::Data(bytes) = item {
            let line = std::str::from_utf8(bytes)
                .map_err(|_| "Non-UTF8 ls-refs line".to_string())?
                .trim_end_matches(['\r', '\n']);
            let mut parts = line.split_whitespace();
            let Some(primary_oid) = parts.next() else {
                continue;
            };
            let Some(ref_name) = parts.next() else {
                continue;
            };
            if !is_hex40(primary_oid) {
                continue;
            }
            let mut commit_oid = primary_oid;
            for attr in parts {
                if let Some(peeled) = attr.strip_prefix("peeled:") {
                    if is_hex40(peeled) {
                        commit_oid = peeled;
                    }
                }
            }
            refs.push((ref_name.to_string(), commit_oid.to_ascii_lowercase()));
        }
    }
    Ok(refs)
}

/// Resolves a `GitRefSpec` (`Branch` or `LatestTagPrefix`) using a tiny
/// Git Smart HTTP v2 `ls-refs` call (~200-800 bytes, zero `api.github.com` calls).
pub fn resolve_git_ref(
    agent: &ureq::Agent,
    repo: &str,
    git_ref: GitRefSpec,
) -> Result<ResolvedGitRef, String> {
    let prefix = match git_ref {
        GitRefSpec::Branch(branch) => format!("refs/heads/{branch}"),
        GitRefSpec::LatestTagPrefix { prefix, .. } => format!("refs/tags/{prefix}"),
    };

    let mut body = Vec::with_capacity(160);
    push_pkt_line(&mut body, "command=ls-refs\n");
    push_pkt_line(&mut body, "agent=game-optima/1.0\n");
    body.extend_from_slice(b"0001");
    push_pkt_line(&mut body, "peel\n");
    push_pkt_line(&mut body, &format!("ref-prefix {prefix}\n"));
    body.extend_from_slice(b"0000");

    let url = format!("https://github.com/{repo}.git/git-upload-pack");
    let mut resp = agent
        .post(&url)
        .header("Git-Protocol", "version=2")
        .header("User-Agent", "git/2.45.0")
        .header("Content-Type", "application/x-git-upload-pack-request")
        .header("Accept", "application/x-git-upload-pack-result")
        .send(&body)
        .map_err(|e| format!("git ls-refs failed for {repo}: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("git ls-refs HTTP {status} for {repo}"));
    }

    let mut raw = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|e| format!("git ls-refs read error: {e}"))?;

    let refs = parse_ls_refs_response(&raw)?;
    select_resolved_ref(&refs, git_ref)
}

fn select_resolved_ref(
    refs: &[(String, String)],
    git_ref: GitRefSpec,
) -> Result<ResolvedGitRef, String> {
    match git_ref {
        GitRefSpec::Branch(branch) => {
            let want = format!("refs/heads/{branch}");
            refs.iter()
                .find(|(name, _)| name == &want)
                .map(|(_, sha)| ResolvedGitRef {
                    ref_name: branch.to_string(),
                    commit_sha: sha.clone(),
                })
                .ok_or_else(|| format!("Branch {branch} not found in ls-refs"))
        }
        GitRefSpec::LatestTagPrefix { prefix, fallback } => {
            let mut candidates: Vec<(String, String, (Vec<u64>, bool))> = Vec::new();
            for (full_name, sha) in refs {
                let Some(tag_name) = full_name.strip_prefix("refs/tags/") else {
                    continue;
                };
                if !tag_name.starts_with(prefix) {
                    continue;
                }
                if let Some(key) = parse_semver_tag_key(tag_name) {
                    candidates.push((tag_name.to_string(), sha.clone(), key));
                }
            }

            // Prefer stable tags if any exist; fall back to prereleases only if none are stable.
            let has_stable = candidates.iter().any(|(_, _, (_, stable))| *stable);
            if has_stable {
                candidates.retain(|(_, _, (_, stable))| *stable);
            }

            candidates.sort_by(|a, b| compare_semver_keys(&a.2, &b.2));
            if let Some((best_tag, best_sha, _)) = candidates.pop() {
                return Ok(ResolvedGitRef {
                    ref_name: best_tag,
                    commit_sha: best_sha,
                });
            }

            // Exact fallback tag lookup if prefix didn't parse as semver
            let fb_ref = format!("refs/tags/{fallback}");
            refs.iter()
                .find(|(name, _)| name == &fb_ref)
                .map(|(_, sha)| ResolvedGitRef {
                    ref_name: fallback.to_string(),
                    commit_sha: sha.clone(),
                })
                .ok_or_else(|| format!("No tags matching prefix {prefix} (fallback {fallback})"))
        }
    }
}

/// Fetches a shallow, blobless (`filter blob:none`, `deepen 1`) packfile for
/// `commit_sha` and extracts exact Git blob SHA-1s for all files in
/// `directory_path` (zero `api.github.com` calls, zero DLL bytes downloaded).
pub fn fetch_directory_tree_files(
    agent: &ureq::Agent,
    repo: &str,
    commit_sha: &str,
    directory_path: &str,
) -> Result<HashMap<String, GitTreeFile>, String> {
    if !is_hex40(commit_sha) {
        return Err(format!("Invalid commit SHA: {commit_sha}"));
    }

    let mut body = Vec::with_capacity(256);
    push_pkt_line(&mut body, "command=fetch\n");
    push_pkt_line(&mut body, "agent=game-optima/1.0\n");
    body.extend_from_slice(b"0001");
    push_pkt_line(&mut body, "ofs-delta\n");
    push_pkt_line(&mut body, "no-progress\n");
    push_pkt_line(&mut body, "deepen 1\n");
    push_pkt_line(&mut body, "filter blob:none\n");
    push_pkt_line(&mut body, &format!("want {commit_sha}\n"));
    push_pkt_line(&mut body, "done\n");
    body.extend_from_slice(b"0000");

    let url = format!("https://github.com/{repo}.git/git-upload-pack");
    let mut resp = agent
        .post(&url)
        .header("Git-Protocol", "version=2")
        .header("User-Agent", "git/2.45.0")
        .header("Content-Type", "application/x-git-upload-pack-request")
        .header("Accept", "application/x-git-upload-pack-result")
        .send(&body)
        .map_err(|e| format!("git fetch failed for {repo}: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("git fetch HTTP {status} for {repo}"));
    }

    let mut raw = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_PACK_RESPONSE_BYTES)
        .read_to_end(&mut raw)
        .map_err(|e| format!("git fetch read error: {e}"))?;

    let pack_bytes = extract_sideband_packfile(&raw)?;
    extract_directory_files_from_pack(&pack_bytes, commit_sha, directory_path)
}

fn extract_sideband_packfile(response: &[u8]) -> Result<Vec<u8>, String> {
    let items = parse_pkt_lines(response)?;
    let mut in_packfile = false;
    let mut pack = Vec::new();
    for item in items {
        match item {
            PktItem::Data(bytes) => {
                if !in_packfile {
                    if bytes == b"packfile\n" || bytes == b"packfile" {
                        in_packfile = true;
                    }
                } else if let Some((&band, payload)) = bytes.split_first() {
                    match band {
                        1 => pack.extend_from_slice(payload),
                        2 => {} // progress message
                        3 => {
                            let msg = String::from_utf8_lossy(payload).trim().to_string();
                            return Err(format!("git server error: {msg}"));
                        }
                        _ => {}
                    }
                }
            }
            PktItem::Flush => {
                if in_packfile {
                    break;
                }
            }
            PktItem::Delim | PktItem::ResponseEnd => {}
        }
    }
    if pack.len() < 12 {
        return Err("Missing or empty packfile in git-upload-pack response".to_string());
    }
    Ok(pack)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitObjType {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl GitObjType {
    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Commit),
            2 => Some(Self::Tree),
            3 => Some(Self::Blob),
            4 => Some(Self::Tag),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }
}

fn git_object_sha(obj_type: GitObjType, data: &[u8]) -> [u8; 20] {
    let header = format!("{} {}\0", obj_type.as_str(), data.len());
    let mut hasher = Sha1::new();
    hasher.update(header.as_bytes());
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest);
    out
}

fn inflate_zlib_at(pack: &[u8], start: usize, expected_size: usize) -> Result<(Vec<u8>, usize), String> {
    if expected_size > MAX_OBJECT_BYTES {
        return Err(format!("Pack object exceeds max size: {expected_size}"));
    }
    let mut decomp = Decompress::new(true);
    let mut out = Vec::with_capacity(expected_size.min(64 * 1024));
    let mut in_pos = start;
    let mut scratch = [0u8; 16 * 1024];

    loop {
        let before_in = decomp.total_in();
        let before_out = decomp.total_out();
        let status = decomp
            .decompress(&pack[in_pos..], &mut scratch, FlushDecompress::None)
            .map_err(|e| format!("zlib inflate error at offset {start}: {e}"))?;
        let consumed = (decomp.total_in() - before_in) as usize;
        let produced = (decomp.total_out() - before_out) as usize;
        in_pos += consumed;
        if produced > 0 {
            if out.len() + produced > MAX_OBJECT_BYTES {
                return Err("Inflated pack object exceeded safety cap".to_string());
            }
            out.extend_from_slice(&scratch[..produced]);
        }
        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                if consumed == 0 && produced == 0 {
                    return Err(format!("Stalled zlib stream at offset {start}"));
                }
            }
        }
    }

    Ok((out, in_pos - start))
}

fn read_delta_varint(delta: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut val: usize = 0;
    let mut shift: u32 = 0;
    loop {
        if *pos >= delta.len() {
            return Err("Truncated delta varint".to_string());
        }
        let b = delta[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as usize) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 63 {
            return Err("Delta varint overflow".to_string());
        }
    }
}

fn apply_git_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let base_len = read_delta_varint(delta, &mut pos)?;
    let target_len = read_delta_varint(delta, &mut pos)?;
    if base_len != base.len() {
        return Err(format!(
            "Delta base size mismatch: expected {base_len}, got {}",
            base.len()
        ));
    }
    if target_len > MAX_OBJECT_BYTES {
        return Err(format!("Delta target exceeds safety cap: {target_len}"));
    }

    let mut out = Vec::with_capacity(target_len);
    while pos < delta.len() {
        let cmd = delta[pos];
        pos += 1;
        if cmd & 0x80 != 0 {
            // Copy from base
            let mut cp_off: usize = 0;
            let mut cp_size: usize = 0;
            if cmd & 0x01 != 0 {
                cp_off |= *delta.get(pos).ok_or("Truncated delta copy offset")? as usize;
                pos += 1;
            }
            if cmd & 0x02 != 0 {
                cp_off |= (*delta.get(pos).ok_or("Truncated delta copy offset")? as usize) << 8;
                pos += 1;
            }
            if cmd & 0x04 != 0 {
                cp_off |= (*delta.get(pos).ok_or("Truncated delta copy offset")? as usize) << 16;
                pos += 1;
            }
            if cmd & 0x08 != 0 {
                cp_off |= (*delta.get(pos).ok_or("Truncated delta copy offset")? as usize) << 24;
                pos += 1;
            }
            if cmd & 0x10 != 0 {
                cp_size |= *delta.get(pos).ok_or("Truncated delta copy size")? as usize;
                pos += 1;
            }
            if cmd & 0x20 != 0 {
                cp_size |= (*delta.get(pos).ok_or("Truncated delta copy size")? as usize) << 8;
                pos += 1;
            }
            if cmd & 0x40 != 0 {
                cp_size |= (*delta.get(pos).ok_or("Truncated delta copy size")? as usize) << 16;
                pos += 1;
            }
            if cp_size == 0 {
                cp_size = 0x10000;
            }
            let end = cp_off
                .checked_add(cp_size)
                .ok_or("Delta copy range overflow")?;
            if end > base.len() {
                return Err("Delta copy out of bounds".to_string());
            }
            out.extend_from_slice(&base[cp_off..end]);
        } else if cmd != 0 {
            // Insert literal bytes
            let len = cmd as usize;
            let end = pos.checked_add(len).ok_or("Delta insert overflow")?;
            if end > delta.len() {
                return Err("Delta insert out of bounds".to_string());
            }
            out.extend_from_slice(&delta[pos..end]);
            pos = end;
        } else {
            return Err("Reserved delta opcode 0x00".to_string());
        }
    }

    if out.len() != target_len {
        return Err(format!(
            "Delta output size mismatch: expected {target_len}, got {}",
            out.len()
        ));
    }
    Ok(out)
}

/// Parses a Git v2 packfile and extracts `(lowercase_name -> GitTreeFile)` for
/// `directory_path` under `commit_sha`.
pub fn extract_directory_files_from_pack(
    pack: &[u8],
    commit_sha_hex: &str,
    directory_path: &str,
) -> Result<HashMap<String, GitTreeFile>, String> {
    if pack.len() < 12 || &pack[0..4] != b"PACK" {
        return Err("Invalid PACK magic header".to_string());
    }
    let version = u32::from_be_bytes([pack[4], pack[5], pack[6], pack[7]]);
    if version != 2 {
        return Err(format!("Unsupported PACK version: {version}"));
    }
    let num_objects = u32::from_be_bytes([pack[8], pack[9], pack[10], pack[11]]);
    if num_objects > MAX_PACK_OBJECTS {
        return Err(format!("PACK object count too large: {num_objects}"));
    }

    let mut pos = 12usize;
    let mut by_offset: HashMap<usize, (GitObjType, Vec<u8>)> =
        HashMap::with_capacity(num_objects as usize);
    let mut by_sha: HashMap<[u8; 20], (GitObjType, Vec<u8>)> =
        HashMap::with_capacity(num_objects as usize);
    let mut pending_ref_deltas: Vec<(usize, [u8; 20], Vec<u8>)> = Vec::new();

    for _ in 0..num_objects {
        let obj_offset = pos;
        if pos >= pack.len() {
            return Err("Unexpected EOF in PACK object header".to_string());
        }
        let mut byte = pack[pos];
        pos += 1;
        let type_code = (byte >> 4) & 0x07;
        let mut size = (byte & 0x0F) as usize;
        let mut shift = 4u32;
        while byte & 0x80 != 0 {
            if pos >= pack.len() {
                return Err("Unexpected EOF in PACK size varint".to_string());
            }
            byte = pack[pos];
            pos += 1;
            size |= ((byte & 0x7F) as usize) << shift;
            shift += 7;
            if shift >= 63 {
                return Err("PACK object size overflow".to_string());
            }
        }

        match type_code {
            1 | 2 | 3 | 4 => {
                let obj_type = GitObjType::from_code(type_code).unwrap();
                let (data, consumed) = inflate_zlib_at(pack, pos, size)?;
                pos += consumed;
                let sha = git_object_sha(obj_type, &data);
                by_offset.insert(obj_offset, (obj_type, data.clone()));
                by_sha.insert(sha, (obj_type, data));
            }
            6 => {
                // OFS_DELTA
                if pos >= pack.len() {
                    return Err("Unexpected EOF in OFS_DELTA offset".to_string());
                }
                let mut b = pack[pos];
                pos += 1;
                let mut neg_off = (b & 0x7F) as usize;
                while b & 0x80 != 0 {
                    if pos >= pack.len() {
                        return Err("Unexpected EOF in OFS_DELTA offset".to_string());
                    }
                    b = pack[pos];
                    pos += 1;
                    neg_off = ((neg_off + 1) << 7) | ((b & 0x7F) as usize);
                }
                let base_offset = obj_offset
                    .checked_sub(neg_off)
                    .ok_or("OFS_DELTA base offset underflow")?;
                let (delta, consumed) = inflate_zlib_at(pack, pos, size)?;
                pos += consumed;
                let (base_type, base_data) = by_offset
                    .get(&base_offset)
                    .ok_or_else(|| format!("OFS_DELTA missing base at offset {base_offset}"))?;
                let reconstructed = apply_git_delta(base_data, &delta)?;
                let obj_type = *base_type;
                let sha = git_object_sha(obj_type, &reconstructed);
                by_offset.insert(obj_offset, (obj_type, reconstructed.clone()));
                by_sha.insert(sha, (obj_type, reconstructed));
            }
            7 => {
                // REF_DELTA
                if pos + 20 > pack.len() {
                    return Err("Unexpected EOF in REF_DELTA base SHA".to_string());
                }
                let mut base_sha = [0u8; 20];
                base_sha.copy_from_slice(&pack[pos..pos + 20]);
                pos += 20;
                let (delta, consumed) = inflate_zlib_at(pack, pos, size)?;
                pos += consumed;
                if let Some((base_type, base_data)) = by_sha.get(&base_sha) {
                    let obj_type = *base_type;
                    let reconstructed = apply_git_delta(base_data, &delta)?;
                    let sha = git_object_sha(obj_type, &reconstructed);
                    by_offset.insert(obj_offset, (obj_type, reconstructed.clone()));
                    by_sha.insert(sha, (obj_type, reconstructed));
                } else {
                    pending_ref_deltas.push((obj_offset, base_sha, delta));
                }
            }
            other => return Err(format!("Unknown PACK object type: {other}")),
        }
    }

    // Resolve any forward-referenced REF_DELTAs (rare, bounded passes)
    for _ in 0..8 {
        if pending_ref_deltas.is_empty() {
            break;
        }
        let mut remaining = Vec::new();
        let mut progressed = false;
        for (obj_offset, base_sha, delta) in pending_ref_deltas {
            if let Some((base_type, base_data)) = by_sha.get(&base_sha) {
                let obj_type = *base_type;
                let reconstructed = apply_git_delta(base_data, &delta)?;
                let sha = git_object_sha(obj_type, &reconstructed);
                by_offset.insert(obj_offset, (obj_type, reconstructed.clone()));
                by_sha.insert(sha, (obj_type, reconstructed));
                progressed = true;
            } else {
                remaining.push((obj_offset, base_sha, delta));
            }
        }
        pending_ref_deltas = remaining;
        if !progressed {
            break;
        }
    }

    let mut target_sha = [0u8; 20];
    hex::decode_to_slice(commit_sha_hex, &mut target_sha)
        .map_err(|_| format!("Invalid target SHA hex: {commit_sha_hex}"))?;

    // Unwrap annotated tag if commit_sha pointed to a tag object
    let mut current_sha = target_sha;
    for _ in 0..4 {
        let Some((obj_type, data)) = by_sha.get(&current_sha) else {
            return Err(format!(
                "Object {} not found in packfile",
                hex::encode(current_sha)
            ));
        };
        match obj_type {
            GitObjType::Tag => {
                let text = std::str::from_utf8(data).map_err(|_| "Invalid UTF-8 in tag")?;
                let next_hex = text
                    .lines()
                    .find_map(|l| l.strip_prefix("object "))
                    .ok_or("Annotated tag missing object line")?
                    .trim();
                hex::decode_to_slice(next_hex, &mut current_sha)
                    .map_err(|_| "Invalid object SHA in tag")?;
            }
            GitObjType::Commit => {
                let text = std::str::from_utf8(data).map_err(|_| "Invalid UTF-8 in commit")?;
                let tree_hex = text
                    .lines()
                    .find_map(|l| l.strip_prefix("tree "))
                    .ok_or("Commit missing tree line")?
                    .trim();
                hex::decode_to_slice(tree_hex, &mut current_sha)
                    .map_err(|_| "Invalid tree SHA in commit")?;
                break;
            }
            GitObjType::Tree => break,
            GitObjType::Blob => return Err("Expected commit/tree object, got blob".to_string()),
        }
    }

    // Walk directory_path components through tree objects
    let segments: Vec<&str> = directory_path
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut dir_tree_sha = current_sha;
    for seg in segments {
        let (obj_type, tree_data) = by_sha
            .get(&dir_tree_sha)
            .ok_or_else(|| format!("Tree {} missing from packfile", hex::encode(dir_tree_sha)))?;
        if *obj_type != GitObjType::Tree {
            return Err(format!("Expected tree while walking path segment '{seg}'"));
        }
        let entries = parse_git_tree_entries(tree_data)?;
        let next = entries
            .into_iter()
            .find(|e| e.is_dir && e.name.eq_ignore_ascii_case(seg))
            .ok_or_else(|| format!("Directory segment '{seg}' not found in Git tree"))?;
        dir_tree_sha = next.sha;
    }

    let (obj_type, final_tree_data) = by_sha
        .get(&dir_tree_sha)
        .ok_or_else(|| format!("Target tree {} missing", hex::encode(dir_tree_sha)))?;
    if *obj_type != GitObjType::Tree {
        return Err("Target path is not a tree".to_string());
    }

    let mut files = HashMap::new();
    for entry in parse_git_tree_entries(final_tree_data)? {
        if entry.is_dir {
            continue;
        }
        let key = entry.name.to_ascii_lowercase();
        files.insert(
            key,
            GitTreeFile {
                name: entry.name,
                sha: hex::encode(entry.sha),
            },
        );
    }
    Ok(files)
}

struct RawTreeEntry {
    is_dir: bool,
    name: String,
    sha: [u8; 20],
}

fn parse_git_tree_entries(data: &[u8]) -> Result<Vec<RawTreeEntry>, String> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let space = data[pos..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or("Malformed Git tree entry (missing space)")?;
        let mode = std::str::from_utf8(&data[pos..pos + space])
            .map_err(|_| "Non-UTF8 tree mode")?;
        pos += space + 1;

        let nul = data[pos..]
            .iter()
            .position(|&b| b == 0)
            .ok_or("Malformed Git tree entry (missing NUL)")?;
        let name = std::str::from_utf8(&data[pos..pos + nul])
            .map_err(|_| "Non-UTF8 tree entry name")?
            .to_string();
        pos += nul + 1;

        if pos + 20 > data.len() {
            return Err("Truncated SHA in Git tree entry".to_string());
        }
        let mut sha = [0u8; 20];
        sha.copy_from_slice(&data[pos..pos + 20]);
        pos += 20;

        let is_dir = mode == "40000" || mode == "040000";
        entries.push(RawTreeEntry { is_dir, name, sha });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn build_tree_bytes(entries: &[(&str, &str, [u8; 20])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (mode, name, sha) in entries {
            out.extend_from_slice(mode.as_bytes());
            out.push(b' ');
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            out.extend_from_slice(sha);
        }
        out
    }

    fn encode_pack_obj(type_code: u8, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut size = data.len();
        let mut b = (type_code << 4) | ((size & 0x0F) as u8);
        size >>= 4;
        if size > 0 {
            b |= 0x80;
        }
        out.push(b);
        while size > 0 {
            let mut nb = (size & 0x7F) as u8;
            size >>= 7;
            if size > 0 {
                nb |= 0x80;
            }
            out.push(nb);
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        out.extend_from_slice(&enc.finish().unwrap());
        out
    }

    #[test]
    fn selects_highest_stable_semver_tag_over_prerelease_and_older_tags() {
        let refs = vec![
            (
                "refs/tags/v1.0.0".to_string(),
                "1111111111111111111111111111111111111111".to_string(),
            ),
            (
                "refs/tags/v1.1.4".to_string(),
                "4444444444444444444444444444444444444444".to_string(),
            ),
            (
                "refs/tags/v1.1.10".to_string(),
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            ),
            (
                "refs/tags/v1.2.0-preview".to_string(),
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            ),
            (
                "refs/tags/v2.4.0".to_string(),
                "2222222222222222222222222222222222222222".to_string(),
            ),
        ];

        let resolved = select_resolved_ref(
            &refs,
            GitRefSpec::LatestTagPrefix {
                prefix: "v1.",
                fallback: "v1.1.4",
            },
        )
        .unwrap();
        assert_eq!(resolved.ref_name, "v1.1.10");
        assert_eq!(
            resolved.commit_sha,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
    }

    #[test]
    fn parses_peeled_annotated_tags_in_ls_refs() {
        let mut pkt = Vec::new();
        push_pkt_line(
            &mut pkt,
            "95f2f13bf45d5427f32266954647a090becaf4fa refs/tags/v310.9.16 peeled:9981c6350dc58c0ce21f024fd65e31e851c31689\n",
        );
        pkt.extend_from_slice(b"0000");

        let parsed = parse_ls_refs_response(&pkt).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].0, "refs/tags/v310.9.16");
        assert_eq!(parsed[0].1, "9981c6350dc58c0ce21f024fd65e31e851c31689");
    }

    #[test]
    fn parses_synthetic_packfile_and_walks_nested_directory_tree() {
        let blob_sha_a = [0xAA; 20];
        let blob_sha_b = [0xBB; 20];
        let leaf_tree = build_tree_bytes(&[
            ("100644", "amd_fidelityfx_dx12.dll", blob_sha_a),
            ("100644", "amd_fidelityfx_vk.dll", blob_sha_b),
        ]);
        let leaf_sha = git_object_sha(GitObjType::Tree, &leaf_tree);

        let root_tree = build_tree_bytes(&[("40000", "PrebuiltSignedDLL", leaf_sha)]);
        let root_sha = git_object_sha(GitObjType::Tree, &root_tree);

        let commit_data = format!(
            "tree {}\nauthor AMD <dev@amd.com> 1700000000 +0000\ncommitter AMD <dev@amd.com> 1700000000 +0000\n\nv1.1.4\n",
            hex::encode(root_sha)
        )
        .into_bytes();
        let commit_sha = git_object_sha(GitObjType::Commit, &commit_data);

        let mut pack = Vec::new();
        pack.extend_from_slice(b"PACK");
        pack.extend_from_slice(&2u32.to_be_bytes());
        pack.extend_from_slice(&3u32.to_be_bytes());
        pack.extend_from_slice(&encode_pack_obj(1, &commit_data));
        pack.extend_from_slice(&encode_pack_obj(2, &root_tree));
        pack.extend_from_slice(&encode_pack_obj(2, &leaf_tree));

        let files =
            extract_directory_files_from_pack(&pack, &hex::encode(commit_sha), "PrebuiltSignedDLL")
                .unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            files.get("amd_fidelityfx_dx12.dll").unwrap().sha,
            hex::encode(blob_sha_a)
        );
        assert_eq!(
            files.get("amd_fidelityfx_vk.dll").unwrap().sha,
            hex::encode(blob_sha_b)
        );
    }

    #[test]
    fn applies_git_delta_copy_and_insert_instructions() {
        let base = b"hello world from game optima";
        // Target: "hello RUST world!"
        // base_len = 28 (0x1c), target_len = 17 (0x11)
        let mut delta = Vec::new();
        delta.push(28); // base len
        delta.push(17); // target len
        // Copy 6 bytes from offset 0 ("hello ") -> cmd = 0x80 | 0x10 (size byte 0 only, offset=0)
        delta.push(0x80 | 0x10);
        delta.push(6);
        // Insert 5 bytes ("RUST ")
        delta.push(5);
        delta.extend_from_slice(b"RUST ");
        // Copy 5 bytes from offset 6 ("world") -> cmd = 0x80 | 0x01 | 0x10
        delta.push(0x80 | 0x01 | 0x10);
        delta.push(6);
        delta.push(5);
        // Insert 1 byte ("!")
        delta.push(1);
        delta.push(b'!');

        let out = apply_git_delta(base, &delta).unwrap();
        assert_eq!(out, b"hello RUST world!");
    }
}
