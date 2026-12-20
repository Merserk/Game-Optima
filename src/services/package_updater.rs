use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::models::package::{
    find_spec, DiscoveredPackageFile, GitRefSpec, PackageOpOutcome, PackageOpResults,
    PackageScanResult, PackageSourceSpec, PACKAGE_SPECS,
};
use crate::platform::pe_version::{
    is_pe_non_x64, is_valid_x64_pe, normalize_nuget_version, normalize_release_version,
    read_product_version,
};
use crate::services::git_tree::{
    fetch_directory_tree_files, resolve_git_ref, GitTreeFile,
};
use crate::storage::user_data_dir;

const PACKAGE_CACHE_VERSION: u32 = 2;
const GITHUB_BRANCH_CACHE_TTL_MS: u64 = 6 * 60 * 60 * 1000;
const GITHUB_TAG_PREFIX_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const GITHUB_RELEASE_CACHE_TTL_MS: u64 = 6 * 60 * 60 * 1000;
const NUGET_CACHE_TTL_MS: u64 = 6 * 60 * 60 * 1000;
const DEFAULT_RATE_LIMIT_BACKOFF_MS: u64 = 15 * 60 * 1000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubDirCacheEntry {
    checked_at: u64,
    resolved_ref: String,
    commit_sha: Option<String>,
    etag: Option<String>,
    files: HashMap<String, GitTreeFile>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GithubReleaseZipCacheEntry {
    checked_at: u64,
    tag: String,
    version: String,
    asset_url: String,
    etag: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NugetCacheEntry {
    version: String,
    etag: Option<String>,
    fetched_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackageMetadataCache {
    version: u32,
    #[serde(default)]
    github_api_rate_limited_until: u64,
    #[serde(default)]
    github_directories: HashMap<String, GithubDirCacheEntry>,
    #[serde(default)]
    github_releases: HashMap<String, GithubReleaseZipCacheEntry>,
    #[serde(default)]
    nuget: HashMap<String, NugetCacheEntry>,
}

impl Default for PackageMetadataCache {
    fn default() -> Self {
        Self {
            version: PACKAGE_CACHE_VERSION,
            github_api_rate_limited_until: 0,
            github_directories: HashMap::new(),
            github_releases: HashMap::new(),
            nuget: HashMap::new(),
        }
    }
}

static METADATA_CACHE: OnceLock<Mutex<PackageMetadataCache>> = OnceLock::new();

fn cache_file_path() -> PathBuf {
    user_data_dir().join("package_metadata_cache.json")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn metadata_cache() -> &'static Mutex<PackageMetadataCache> {
    METADATA_CACHE.get_or_init(|| {
        let loaded = fs::read_to_string(cache_file_path())
            .ok()
            .and_then(|raw| serde_json::from_str::<PackageMetadataCache>(&raw).ok())
            .filter(|c| c.version == PACKAGE_CACHE_VERSION)
            .unwrap_or_default();
        Mutex::new(loaded)
    })
}

fn save_metadata_cache(cache: &PackageMetadataCache) {
    let target = cache_file_path();
    let tmp = target.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(cache) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &target).or_else(|_| {
                let _ = fs::remove_file(&target);
                fs::rename(&tmp, &target)
            });
        }
        let _ = fs::remove_file(&tmp);
    }
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn http_agent_no_redirect() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

fn optional_github_token() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn record_github_api_rate_limit(resp: &ureq::http::Response<ureq::Body>) {
    let status = resp.status().as_u16();
    let remaining_zero = resp
        .headers()
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim() == "0")
        .unwrap_or(false);

    if status != 403 && status != 429 && !remaining_zero {
        return;
    }

    let now = now_ms();
    let until = resp
        .headers()
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|secs| secs.saturating_mul(1000).saturating_add(5_000))
        .or_else(|| {
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|secs| now.saturating_add(secs.saturating_mul(1000)))
        })
        .unwrap_or_else(|| now.saturating_add(DEFAULT_RATE_LIMIT_BACKOFF_MS));

    let mut cache = metadata_cache().lock();
    if until > cache.github_api_rate_limited_until {
        cache.github_api_rate_limited_until = until;
        save_metadata_cache(&cache);
    }
}

fn git_ref_cache_id(git_ref: GitRefSpec) -> String {
    match git_ref {
        GitRefSpec::Branch(b) => format!("branch:{b}"),
        GitRefSpec::LatestTagPrefix { prefix, fallback } => {
            format!("tagprefix:{prefix}:{fallback}")
        }
    }
}

fn git_ref_fallback_name(git_ref: GitRefSpec) -> &'static str {
    match git_ref {
        GitRefSpec::Branch(b) => b,
        GitRefSpec::LatestTagPrefix { fallback, .. } => fallback,
    }
}

fn git_ref_ttl_ms(git_ref: GitRefSpec) -> u64 {
    match git_ref {
        GitRefSpec::Branch(_) => GITHUB_BRANCH_CACHE_TTL_MS,
        GitRefSpec::LatestTagPrefix { .. } => GITHUB_TAG_PREFIX_CACHE_TTL_MS,
    }
}

/// Computes Git blob SHA-1: `sha1("blob <size>\0<bytes>")` by streaming in 64 KB chunks
/// so large DLLs (50-120 MB) are never buffered entirely in RAM.
pub fn get_git_hash(file_path: &Path) -> Option<String> {
    let mut file = fs::File::open(file_path).ok()?;
    let size = file.metadata().ok()?.len();
    let prefix = format!("blob {size}\0");
    let mut hasher = Sha1::new();
    hasher.update(prefix.as_bytes());
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

fn get_latest_nuget_version(package_id: &str) -> String {
    let pkg_lower = package_id.to_ascii_lowercase();
    let cached_entry = {
        let cache = metadata_cache().lock();
        cache.nuget.get(&pkg_lower).cloned()
    };

    if let Some(ref entry) = cached_entry {
        if !entry.version.is_empty() && now_ms().saturating_sub(entry.fetched_at) < NUGET_CACHE_TTL_MS {
            return entry.version.clone();
        }
    }

    let url = format!("https://api.nuget.org/v3-flatcontainer/{pkg_lower}/index.json");
    let mut req = http_agent()
        .get(&url)
        .header("User-Agent", "Game-Optima-App");
    if let Some(etag) = cached_entry.as_ref().and_then(|e| e.etag.as_deref()) {
        req = req.header("If-None-Match", etag);
    }

    if let Ok(mut resp) = req.call() {
        let status = resp.status().as_u16();
        if status == 304 {
            if let Some(mut entry) = cached_entry {
                entry.fetched_at = now_ms();
                let ver = entry.version.clone();
                let mut cache = metadata_cache().lock();
                cache.nuget.insert(pkg_lower, entry);
                save_metadata_cache(&cache);
                return ver;
            }
        }
        if status == 200 {
            let etag = resp
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            if let Ok(val) = resp.body_mut().read_json::<serde_json::Value>() {
                if let Some(versions_arr) = val.get("versions").and_then(|v| v.as_array()) {
                    let versions: Vec<&str> =
                        versions_arr.iter().filter_map(|v| v.as_str()).collect();
                    let stable: Vec<&str> =
                        versions.iter().copied().filter(|v| !v.contains('-')).collect();
                    if let Some(chosen) = stable
                        .last()
                        .copied()
                        .or_else(|| versions.last().copied())
                    {
                        let ver = chosen.to_string();
                        let mut cache = metadata_cache().lock();
                        cache.nuget.insert(
                            pkg_lower,
                            NugetCacheEntry {
                                version: ver.clone(),
                                etag,
                                fetched_at: now_ms(),
                            },
                        );
                        save_metadata_cache(&cache);
                        return ver;
                    }
                }
            }
        }
    }

    cached_entry
        .map(|e| e.version)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "Unknown".to_string())
}

/// Resolves a GitHub repo directory's `(ref_name, lowercase_name -> GitTreeFile)`.
///
/// Primary path uses Git Smart HTTP v2 (`ls-refs` + `filter blob:none` shallow tree fetch),
/// which consumes **zero** `api.github.com` REST API rate-limit quota and deduplicates
/// by commit SHA so unchanged repos never even re-fetch the small tree packfile.
/// Falls back to `api.github.com` (with ETag/304 + rate-limit backoff) only if Git HTTP fails.
fn resolve_github_repo_directory(
    repo: &str,
    git_ref: GitRefSpec,
    directory_path: &str,
) -> Option<(String, HashMap<String, GitTreeFile>)> {
    let cache_key = format!("{repo}::{}::{directory_path}", git_ref_cache_id(git_ref));
    let ttl = git_ref_ttl_ms(git_ref);
    let cached_entry = {
        let cache = metadata_cache().lock();
        cache.github_directories.get(&cache_key).cloned()
    };

    if let Some(ref entry) = cached_entry {
        if !entry.files.is_empty()
            && !entry.resolved_ref.is_empty()
            && now_ms().saturating_sub(entry.checked_at) < ttl
        {
            return Some((entry.resolved_ref.clone(), entry.files.clone()));
        }
    }

    // 1) Primary zero-REST-API path: Git Smart HTTP v2
    let agent = http_agent();
    if let Ok(resolved) = resolve_git_ref(&agent, repo, git_ref) {
        if let Some(mut entry) = cached_entry.clone() {
            if entry.commit_sha.as_deref() == Some(resolved.commit_sha.as_str())
                && !entry.files.is_empty()
            {
                entry.checked_at = now_ms();
                entry.resolved_ref = resolved.ref_name.clone();
                let files = entry.files.clone();
                let mut cache = metadata_cache().lock();
                cache.github_directories.insert(cache_key, entry);
                save_metadata_cache(&cache);
                return Some((resolved.ref_name, files));
            }
        }

        if let Ok(files) =
            fetch_directory_tree_files(&agent, repo, &resolved.commit_sha, directory_path)
        {
            if !files.is_empty() {
                let mut cache = metadata_cache().lock();
                cache.github_directories.insert(
                    cache_key,
                    GithubDirCacheEntry {
                        checked_at: now_ms(),
                        resolved_ref: resolved.ref_name.clone(),
                        commit_sha: Some(resolved.commit_sha),
                        etag: cached_entry.as_ref().and_then(|e| e.etag.clone()),
                        files: files.clone(),
                    },
                );
                save_metadata_cache(&cache);
                return Some((resolved.ref_name, files));
            }
        }
    }

    // 2) Fallback: GitHub REST API with ETag + If-None-Match + persistent rate-limit backoff
    let api_allowed = {
        let cache = metadata_cache().lock();
        now_ms() >= cache.github_api_rate_limited_until
    };

    if api_allowed {
        let fallback_ref = cached_entry
            .as_ref()
            .map(|e| e.resolved_ref.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| git_ref_fallback_name(git_ref))
            .to_string();
        let url = format!(
            "https://api.github.com/repos/{repo}/contents/{directory_path}?ref={fallback_ref}"
        );
        let mut req = agent
            .get(&url)
            .header("User-Agent", "Game-Optima-App")
            .header("Accept", "application/vnd.github+json");
        if let Some(etag) = cached_entry.as_ref().and_then(|e| e.etag.as_deref()) {
            req = req.header("If-None-Match", etag);
        }
        if let Some(token) = optional_github_token() {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }

        if let Ok(mut resp) = req.call() {
            record_github_api_rate_limit(&resp);
            let status = resp.status().as_u16();
            if status == 304 {
                if let Some(mut entry) = cached_entry {
                    entry.checked_at = now_ms();
                    let ref_name = entry.resolved_ref.clone();
                    let files = entry.files.clone();
                    let mut cache = metadata_cache().lock();
                    cache.github_directories.insert(cache_key, entry);
                    save_metadata_cache(&cache);
                    return Some((ref_name, files));
                }
            }
            if status == 200 {
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                if let Ok(val) = resp.body_mut().read_json::<serde_json::Value>() {
                    if let Some(arr) = val.as_array() {
                        let mut files = HashMap::new();
                        for item in arr {
                            let name = item
                                .get("name")
                                .and_then(|v| v.as_str())
                                .map(String::from);
                            let sha = item
                                .get("sha")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_ascii_lowercase());
                            if let (Some(n), Some(s)) = (name, sha) {
                                files.insert(
                                    n.to_ascii_lowercase(),
                                    GitTreeFile { name: n, sha: s },
                                );
                            }
                        }
                        if !files.is_empty() {
                            let mut cache = metadata_cache().lock();
                            cache.github_directories.insert(
                                cache_key,
                                GithubDirCacheEntry {
                                    checked_at: now_ms(),
                                    resolved_ref: fallback_ref.clone(),
                                    commit_sha: None,
                                    etag,
                                    files: files.clone(),
                                },
                            );
                            save_metadata_cache(&cache);
                            return Some((fallback_ref, files));
                        }
                    }
                }
            }
        }
    }

    // 3) Offline / rate-limited stale-cache fallback
    cached_entry
        .filter(|e| !e.files.is_empty() && !e.resolved_ref.is_empty())
        .map(|e| (e.resolved_ref, e.files))
}

/// Extracts matching release asset download URL from GitHub's
/// `/releases/expanded_assets/{tag}` HTML fragment (zero `api.github.com` quota).
pub(crate) fn extract_release_asset_url_from_html(
    html: &str,
    asset_prefix: &str,
    asset_suffix: &str,
) -> Option<String> {
    let want_prefix = asset_prefix.to_ascii_lowercase();
    let want_suffix = asset_suffix.to_ascii_lowercase();

    let mut rest = html;
    while let Some(idx) = rest.find("href=\"") {
        rest = &rest[idx + 6..];
        let Some(end) = rest.find('"') else {
            break;
        };
        let href = &rest[..end];
        rest = &rest[end + 1..];

        if !href.contains("/releases/download/") {
            continue;
        }
        let clean_href = href.split('?').next().unwrap_or(href);
        let file_name = clean_href.rsplit('/').next().unwrap_or("");
        let lower_name = file_name.to_ascii_lowercase();
        if lower_name.starts_with(&want_prefix) && lower_name.ends_with(&want_suffix) {
            if clean_href.starts_with("https://") || clean_href.starts_with("http://") {
                return Some(clean_href.to_string());
            }
            return Some(format!("https://github.com{clean_href}"));
        }
    }
    None
}

fn extract_tag_from_redirect_location(location: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = location.find(marker)?;
    let tail = &location[idx + marker.len()..];
    let tag = tail.split(['?', '#']).next().unwrap_or(tail).trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

/// Resolves the latest stable GitHub Release tag and matching ZIP asset download URL
/// using `/releases/latest` (302 redirect) + `/releases/expanded_assets/{tag}` with
/// **zero** `api.github.com` REST API calls. Falls back to `api.github.com` with ETag
/// and rate-limit backoff only if the redirect/HTML path fails.
fn resolve_github_release_zip(
    repo: &str,
    asset_prefix: &str,
    asset_suffix: &str,
) -> Option<GithubReleaseZipCacheEntry> {
    let cache_key = format!("{repo}::{asset_prefix}*{asset_suffix}");
    let cached_entry = {
        let cache = metadata_cache().lock();
        cache.github_releases.get(&cache_key).cloned()
    };

    if let Some(ref entry) = cached_entry {
        if !entry.tag.is_empty()
            && !entry.asset_url.is_empty()
            && now_ms().saturating_sub(entry.checked_at) < GITHUB_RELEASE_CACHE_TTL_MS
        {
            return Some(entry.clone());
        }
    }

    // 1) Primary zero-REST-API path: HEAD /releases/latest -> Location: .../releases/tag/<tag>
    let no_redir = http_agent_no_redirect();
    let latest_url = format!("https://github.com/{repo}/releases/latest");
    let tag_opt = no_redir
        .head(&latest_url)
        .header("User-Agent", "Game-Optima-App")
        .call()
        .ok()
        .and_then(|resp| {
            resp.headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(extract_tag_from_redirect_location)
        });

    if let Some(tag) = tag_opt {
        if let Some(mut entry) = cached_entry.clone() {
            if entry.tag == tag && !entry.asset_url.is_empty() {
                entry.checked_at = now_ms();
                let mut cache = metadata_cache().lock();
                cache.github_releases.insert(cache_key, entry.clone());
                save_metadata_cache(&cache);
                return Some(entry);
            }
        }

        let assets_url = format!("https://github.com/{repo}/releases/expanded_assets/{tag}");
        if let Ok(mut resp) = http_agent()
            .get(&assets_url)
            .header("User-Agent", "Game-Optima-App")
            .call()
        {
            if resp.status().as_u16() == 200 {
                if let Ok(html) = resp.body_mut().read_to_string() {
                    if let Some(asset_url) =
                        extract_release_asset_url_from_html(&html, asset_prefix, asset_suffix)
                    {
                        let entry = GithubReleaseZipCacheEntry {
                            checked_at: now_ms(),
                            version: normalize_release_version(&tag),
                            tag,
                            asset_url,
                            etag: cached_entry.as_ref().and_then(|e| e.etag.clone()),
                        };
                        let mut cache = metadata_cache().lock();
                        cache.github_releases.insert(cache_key, entry.clone());
                        save_metadata_cache(&cache);
                        return Some(entry);
                    }
                }
            }
        }
    }

    // 2) Fallback: api.github.com/repos/{repo}/releases/latest with ETag + backoff
    let api_allowed = {
        let cache = metadata_cache().lock();
        now_ms() >= cache.github_api_rate_limited_until
    };

    if api_allowed {
        let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let mut req = http_agent()
            .get(&api_url)
            .header("User-Agent", "Game-Optima-App")
            .header("Accept", "application/vnd.github+json");
        if let Some(etag) = cached_entry.as_ref().and_then(|e| e.etag.as_deref()) {
            req = req.header("If-None-Match", etag);
        }
        if let Some(token) = optional_github_token() {
            req = req.header("Authorization", &format!("Bearer {token}"));
        }

        if let Ok(mut resp) = req.call() {
            record_github_api_rate_limit(&resp);
            let status = resp.status().as_u16();
            if status == 304 {
                if let Some(mut entry) = cached_entry {
                    entry.checked_at = now_ms();
                    let mut cache = metadata_cache().lock();
                    cache.github_releases.insert(cache_key, entry.clone());
                    save_metadata_cache(&cache);
                    return Some(entry);
                }
            }
            if status == 200 {
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                if let Ok(val) = resp.body_mut().read_json::<serde_json::Value>() {
                    let tag = val
                        .get("tag_name")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    let want_prefix = asset_prefix.to_ascii_lowercase();
                    let want_suffix = asset_suffix.to_ascii_lowercase();
                    let asset_url = val
                        .get("assets")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| {
                            arr.iter().find_map(|a| {
                                let name = a.get("name")?.as_str()?.to_ascii_lowercase();
                                if name.starts_with(&want_prefix) && name.ends_with(&want_suffix) {
                                    a.get("browser_download_url")
                                        .and_then(|u| u.as_str())
                                        .map(String::from)
                                } else {
                                    None
                                }
                            })
                        });
                    if let (Some(tag), Some(asset_url)) = (tag, asset_url) {
                        let entry = GithubReleaseZipCacheEntry {
                            checked_at: now_ms(),
                            version: normalize_release_version(&tag),
                            tag,
                            asset_url,
                            etag,
                        };
                        let mut cache = metadata_cache().lock();
                        cache.github_releases.insert(cache_key, entry.clone());
                        save_metadata_cache(&cache);
                        return Some(entry);
                    }
                }
            }
        }
    }

    cached_entry.filter(|e| !e.tag.is_empty() && !e.asset_url.is_empty())
}

pub fn find_package_files(dir_path: &str, max_depth: usize) -> PackageScanResult {
    let mut results: PackageScanResult = BTreeMap::new();
    for spec in PACKAGE_SPECS {
        results.insert(spec.key.to_string(), None);
    }

    walk_dir_for_packages_bfs(Path::new(dir_path), max_depth, &mut results);
    results
}

/// Breadth-first scan so shallower/main game binary folders take precedence over
/// deeply nested helper/third-party folders, skipping non-x64 PE DLLs.
fn walk_dir_for_packages_bfs(
    root: &Path,
    max_depth: usize,
    results: &mut PackageScanResult,
) {
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));

    while let Some((current, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };

        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                if depth < max_depth {
                    subdirs.push(path);
                }
            } else if ft.is_file() {
                let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let already_found = results.get(&lower).and_then(|v| v.as_ref()).is_some();
                if already_found {
                    continue;
                }
                let Some(spec) = find_spec(&lower) else {
                    continue;
                };

                // Safety guard: never match a 32-bit (x86) or ARM64 DLL for an x64 replacement.
                if is_pe_non_x64(&path) {
                    continue;
                }

                let full_str = path.to_string_lossy().to_string();
                let mut local_version = read_product_version(&full_str);
                let latest_version = match spec.source {
                    PackageSourceSpec::GitHubRepo {
                        repo,
                        git_ref,
                        directory_path,
                    } => {
                        let local_hash = get_git_hash(&path);
                        let remote_hash = resolve_github_repo_directory(
                            repo,
                            git_ref,
                            directory_path,
                        )
                        .and_then(|(_, map)| map.get(&lower).map(|f| f.sha.clone()));
                        match (local_hash, remote_hash) {
                            (Some(l), Some(r)) => {
                                if l == r {
                                    "Up to date".to_string()
                                } else {
                                    "Update Available".to_string()
                                }
                            }
                            _ => "Unknown".to_string(),
                        }
                    }
                    PackageSourceSpec::NuGet { package_id, .. } => {
                        let raw_latest = get_latest_nuget_version(package_id);
                        local_version = normalize_nuget_version(&local_version);
                        normalize_nuget_version(&raw_latest)
                    }
                    PackageSourceSpec::GitHubReleaseZip {
                        repo,
                        asset_prefix,
                        asset_suffix,
                        ..
                    } => {
                        local_version = normalize_release_version(&local_version);
                        resolve_github_release_zip(repo, asset_prefix, asset_suffix)
                            .map(|e| e.version)
                            .unwrap_or_else(|| "Unknown".to_string())
                    }
                };

                let has_bak = Path::new(&format!("{full_str}.bak")).exists();
                results.insert(
                    lower,
                    Some(DiscoveredPackageFile {
                        path: full_str,
                        local_version,
                        latest_version,
                        has_bak,
                    }),
                );
            }
        }

        subdirs.sort();
        for dir in subdirs {
            queue.push_back((dir, depth + 1));
        }
    }
}

fn download_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let mut resp = http_agent()
        .get(url)
        .header("User-Agent", "Game-Optima-App")
        .call()
        .map_err(|e| format!("Download failed for {url}: {e}"))?;

    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("Failed to download {url}: HTTP {status}"));
    }

    let expected_len = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut reader = resp.body_mut().as_reader();
    let written = io::copy(&mut reader, &mut file).map_err(|e| e.to_string())?;
    drop(file);

    if written == 0 {
        let _ = fs::remove_file(dest);
        return Err(format!("Downloaded file from {url} was empty"));
    }
    if let Some(expected) = expected_len {
        if written != expected {
            let _ = fs::remove_file(dest);
            return Err(format!(
                "Truncated download from {url}: got {written} of {expected} bytes"
            ));
        }
    }
    Ok(())
}

fn ensure_backup(target_path: &Path) -> Result<(), String> {
    if !target_path.exists() {
        return Ok(());
    }
    let bak_path = PathBuf::from(format!("{}.bak", target_path.to_string_lossy()));
    if !bak_path.exists() {
        fs::copy(target_path, &bak_path).map_err(|e| format!("Backup failed: {e}"))?;
    }
    Ok(())
}

fn extract_dll_from_zip(
    zip_path: &Path,
    path_in_zip: &str,
    extracted_path: &Path,
) -> Result<(), String> {
    let zip_file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(zip_file).map_err(|e| e.to_string())?;

    let want = path_in_zip.replace('\\', "/").to_ascii_lowercase();
    let mut found_idx = None;
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let Ok(raw_name) = entry.name() else {
                continue;
            };
            let name = raw_name.replace('\\', "/").to_ascii_lowercase();
            if name == want {
                found_idx = Some(i);
                break;
            }
        }
    }

    let idx = found_idx.ok_or_else(|| format!("File {path_in_zip} not found in archive"))?;
    let mut entry = archive.by_index(idx).map_err(|e| e.to_string())?;
    let mut out_file = fs::File::create(extracted_path).map_err(|e| e.to_string())?;
    io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
    drop(out_file);

    if !is_valid_x64_pe(extracted_path) {
        let _ = fs::remove_file(extracted_path);
        return Err(format!(
            "Extracted {path_in_zip} is not a valid x64 Windows DLL"
        ));
    }
    Ok(())
}

fn get_or_download_archive(
    archive_url: &str,
    batch_temp_dir: &Path,
    downloaded_archives: &mut HashMap<String, PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(existing) = downloaded_archives.get(archive_url) {
        if existing.exists() {
            return Ok(existing.clone());
        }
    }
    let idx = downloaded_archives.len();
    let dest = batch_temp_dir.join(format!("archive_{idx}.zip"));
    download_to_file(archive_url, &dest)?;
    downloaded_archives.insert(archive_url.to_string(), dest.clone());
    Ok(dest)
}

fn update_nuget_file<F>(
    package_id: &str,
    display_name: &str,
    target_path: &Path,
    path_in_zip: &str,
    batch_temp_dir: &Path,
    downloaded_archives: &mut HashMap<String, PathBuf>,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    let version = get_latest_nuget_version(package_id);
    if version == "Unknown" {
        return Err(format!(
            "Could not determine latest NuGet version for {package_id}"
        ));
    }
    let pkg_lower = package_id.to_ascii_lowercase();
    let nupkg_url = format!(
        "https://api.nuget.org/v3-flatcontainer/{pkg_lower}/{version}/{pkg_lower}.{version}.nupkg"
    );

    let zip_path = get_or_download_archive(&nupkg_url, batch_temp_dir, downloaded_archives)?;
    let extracted_path = batch_temp_dir.join(format!("nuget_{display_name}"));
    extract_dll_from_zip(&zip_path, path_in_zip, &extracted_path)?;

    let installed_ver = normalize_nuget_version(&read_product_version(
        &extracted_path.to_string_lossy(),
    ));
    ensure_backup(target_path)?;
    fs::copy(&extracted_path, target_path).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&extracted_path);
    on_progress(format!(
        "{display_name} updated. Confirmed version: {installed_ver}"
    ));
    Ok(())
}

fn update_github_release_zip_file<F>(
    repo: &str,
    asset_prefix: &str,
    asset_suffix: &str,
    display_name: &str,
    target_path: &Path,
    path_in_zip: &str,
    batch_temp_dir: &Path,
    downloaded_archives: &mut HashMap<String, PathBuf>,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    let release = resolve_github_release_zip(repo, asset_prefix, asset_suffix).ok_or_else(|| {
        format!("Could not resolve latest release archive for {repo}")
    })?;

    let zip_path =
        get_or_download_archive(&release.asset_url, batch_temp_dir, downloaded_archives)?;
    let extracted_path = batch_temp_dir.join(format!("ghrel_{display_name}"));
    extract_dll_from_zip(&zip_path, path_in_zip, &extracted_path)?;

    let installed_ver = normalize_release_version(&read_product_version(
        &extracted_path.to_string_lossy(),
    ));
    ensure_backup(target_path)?;
    fs::copy(&extracted_path, target_path).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&extracted_path);
    on_progress(format!(
        "{display_name} updated. Confirmed version: {installed_ver}"
    ));
    Ok(())
}

fn update_github_repo_file<F>(
    repo: &str,
    git_ref: GitRefSpec,
    directory_path: &str,
    key: &str,
    display_name: &str,
    target_path: &Path,
    batch_temp_dir: &Path,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    let resolved_dir = resolve_github_repo_directory(repo, git_ref, directory_path);
    let (resolved_ref, remote_name, expected_sha) = match resolved_dir {
        Some((ref_name, map)) => {
            let file_info = map.get(key);
            let exact_name = file_info
                .map(|f| f.name.clone())
                .unwrap_or_else(|| display_name.to_string());
            let sha = file_info.map(|f| f.sha.clone());
            (ref_name, exact_name, sha)
        }
        None => (
            git_ref_fallback_name(git_ref).to_string(),
            display_name.to_string(),
            None,
        ),
    };

    let url = format!(
        "https://raw.githubusercontent.com/{repo}/{resolved_ref}/{directory_path}/{remote_name}"
    );
    let temp_file = batch_temp_dir.join(format!("ghraw_{display_name}"));

    download_to_file(&url, &temp_file)?;
    if !is_valid_x64_pe(&temp_file) {
        let _ = fs::remove_file(&temp_file);
        return Err(format!(
            "Downloaded {display_name} from {url} is not a valid x64 Windows DLL"
        ));
    }

    // If upstream pushed a newer commit while our TTL cache was warm, expire
    // the cached directory entry so the post-update rescan reflects the new SHA.
    if let (Some(actual_sha), Some(cached_sha)) = (get_git_hash(&temp_file), expected_sha) {
        if actual_sha != cached_sha {
            let cache_key = format!("{repo}::{}::{directory_path}", git_ref_cache_id(git_ref));
            let mut cache = metadata_cache().lock();
            if let Some(entry) = cache.github_directories.get_mut(&cache_key) {
                entry.checked_at = 0;
                entry.commit_sha = None;
                save_metadata_cache(&cache);
            }
        }
    }

    let installed_ver = read_product_version(&temp_file.to_string_lossy());
    ensure_backup(target_path)?;
    fs::copy(&temp_file, target_path).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&temp_file);
    on_progress(format!(
        "{display_name} updated. Confirmed version: {installed_ver}"
    ));
    Ok(())
}

pub fn update_packages<F>(
    selections: &BTreeMap<String, bool>,
    found_paths: &BTreeMap<String, String>,
    mut on_progress: F,
) -> PackageOpResults
where
    F: FnMut(String),
{
    let mut results: PackageOpResults = BTreeMap::new();
    let batch_temp_dir = std::env::temp_dir().join(format!(
        "game-optima-pkg-{}-{}",
        std::process::id(),
        now_ms()
    ));
    if let Err(err) = fs::create_dir_all(&batch_temp_dir) {
        for spec in PACKAGE_SPECS {
            if selections.get(spec.key).copied().unwrap_or(false)
                && found_paths.contains_key(spec.key)
            {
                results.insert(
                    spec.key.to_string(),
                    PackageOpOutcome {
                        success: false,
                        error: Some(format!("Failed to create temp directory: {err}")),
                    },
                );
            }
        }
        return results;
    }

    // Share downloaded archives within one update batch (e.g. DirectStorage nupkg or DXC zip)
    let mut downloaded_archives: HashMap<String, PathBuf> = HashMap::new();

    for spec in PACKAGE_SPECS {
        let selected = selections.get(spec.key).copied().unwrap_or(false);
        if !selected {
            continue;
        }
        let Some(target_str) = found_paths.get(spec.key) else {
            continue;
        };
        let target_path = Path::new(target_str);

        on_progress(format!("Updating {}...", spec.display_name));

        let outcome = match spec.source {
            PackageSourceSpec::NuGet {
                package_id,
                path_in_zip,
            } => update_nuget_file(
                package_id,
                spec.display_name,
                target_path,
                path_in_zip,
                &batch_temp_dir,
                &mut downloaded_archives,
                &mut on_progress,
            ),
            PackageSourceSpec::GitHubRepo {
                repo,
                git_ref,
                directory_path,
            } => update_github_repo_file(
                repo,
                git_ref,
                directory_path,
                spec.key,
                spec.display_name,
                target_path,
                &batch_temp_dir,
                &mut on_progress,
            ),
            PackageSourceSpec::GitHubReleaseZip {
                repo,
                asset_prefix,
                asset_suffix,
                path_in_zip,
            } => update_github_release_zip_file(
                repo,
                asset_prefix,
                asset_suffix,
                spec.display_name,
                target_path,
                path_in_zip,
                &batch_temp_dir,
                &mut downloaded_archives,
                &mut on_progress,
            ),
        };

        match outcome {
            Ok(()) => {
                results.insert(
                    spec.key.to_string(),
                    PackageOpOutcome {
                        success: true,
                        error: None,
                    },
                );
            }
            Err(err) => {
                results.insert(
                    spec.key.to_string(),
                    PackageOpOutcome {
                        success: false,
                        error: Some(err),
                    },
                );
            }
        }
    }

    let _ = fs::remove_dir_all(&batch_temp_dir);
    on_progress("Update complete.".to_string());
    results
}

pub fn rollback_packages<F>(
    selections: &BTreeMap<String, bool>,
    found_paths: &BTreeMap<String, String>,
    mut on_progress: F,
) -> PackageOpResults
where
    F: FnMut(String),
{
    let mut results: PackageOpResults = BTreeMap::new();

    for (file, &selected) in selections {
        if !selected {
            continue;
        }
        let Some(target_str) = found_paths.get(file) else {
            continue;
        };
        let target_path = Path::new(target_str);
        let bak_path = PathBuf::from(format!("{target_str}.bak"));

        on_progress(format!("Rolling back {file}..."));

        if !bak_path.exists() {
            results.insert(
                file.clone(),
                PackageOpOutcome {
                    success: false,
                    error: Some("No backup file found".to_string()),
                },
            );
            continue;
        }

        let res = (|| -> Result<(), String> {
            if target_path.exists() {
                fs::remove_file(target_path).map_err(|e| e.to_string())?;
            }
            fs::rename(&bak_path, target_path).map_err(|e| e.to_string())?;
            Ok(())
        })();

        match res {
            Ok(()) => {
                results.insert(
                    file.clone(),
                    PackageOpOutcome {
                        success: true,
                        error: None,
                    },
                );
            }
            Err(err) => {
                results.insert(
                    file.clone(),
                    PackageOpOutcome {
                        success: false,
                        error: Some(err),
                    },
                );
            }
        }
    }

    on_progress("Rollback complete.".to_string());
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::package::PackageVendor;

    fn write_synthetic_pe(path: &Path, machine: u16) {
        let mut bytes = vec![0u8; 256];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&128u32.to_le_bytes());
        bytes[128..132].copy_from_slice(b"PE\0\0");
        bytes[132..134].copy_from_slice(&machine.to_le_bytes());
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn git_blob_sha1_matches_git_hash_object() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hello.txt");
        fs::write(&file, b"hello\n").unwrap();
        // `printf "hello\n" | git hash-object --stdin` == ce013625030ba8dba906f756967f9e9ca394464a
        assert_eq!(
            get_git_hash(&file).as_deref(),
            Some("ce013625030ba8dba906f756967f9e9ca394464a")
        );
    }

    #[test]
    fn rollback_restores_backup() {
        let dir = tempfile::tempdir().unwrap();
        let dll = dir.path().join("nvngx_dlss.dll");
        let bak = dir.path().join("nvngx_dlss.dll.bak");
        fs::write(&dll, b"new-bytes").unwrap();
        fs::write(&bak, b"original-bytes").unwrap();

        let mut selections = BTreeMap::new();
        selections.insert("nvngx_dlss.dll".to_string(), true);
        let mut paths = BTreeMap::new();
        paths.insert(
            "nvngx_dlss.dll".to_string(),
            dll.to_string_lossy().to_string(),
        );

        let res = rollback_packages(&selections, &paths, |_| {});
        assert!(res.get("nvngx_dlss.dll").unwrap().success);
        assert_eq!(fs::read(&dll).unwrap(), b"original-bytes");
        assert!(!bak.exists());
    }

    #[test]
    fn parses_dxc_expanded_assets_and_redirect_tag() {
        assert_eq!(
            extract_tag_from_redirect_location(
                "https://github.com/microsoft/DirectXShaderCompiler/releases/tag/v1.10.2611"
            )
            .as_deref(),
            Some("v1.10.2611")
        );

        let html = r#"
            <a href="/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/linux_dxc_2026_11_25.x86_x64.tar.gz">linux</a>
            <a href="/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/pdb_2026_11_26.zip">pdb</a>
            <a href="/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/dxc_2026_11_26.zip">win</a>
        "#;
        assert_eq!(
            extract_release_asset_url_from_html(html, "dxc_", ".zip").as_deref(),
            Some("https://github.com/microsoft/DirectXShaderCompiler/releases/download/v1.10.2611/dxc_2026_11_26.zip")
        );
    }

    #[test]
    fn pe_arch_guard_distinguishes_x64_from_x86_and_arm64() {
        let dir = tempfile::tempdir().unwrap();
        let x64 = dir.path().join("ok_x64.dll");
        let x86 = dir.path().join("skip_x86.dll");
        let arm64 = dir.path().join("skip_arm64.dll");
        write_synthetic_pe(&x64, 0x8664);
        write_synthetic_pe(&x86, 0x014C);
        write_synthetic_pe(&arm64, 0xAA64);

        assert!(is_valid_x64_pe(&x64));
        assert!(!is_pe_non_x64(&x64));

        assert!(!is_valid_x64_pe(&x86));
        assert!(is_pe_non_x64(&x86));

        assert!(!is_valid_x64_pe(&arm64));
        assert!(is_pe_non_x64(&arm64));
    }

    #[test]
    fn package_catalog_contains_all_requested_official_dlls_with_unique_keys() {
        let mut seen = std::collections::HashSet::new();
        for spec in PACKAGE_SPECS {
            assert!(seen.insert(spec.key), "Duplicate spec key: {}", spec.key);
            assert_eq!(spec.key, spec.key.to_ascii_lowercase());
        }

        let required = [
            // Microsoft
            ("d3d12core.dll", PackageVendor::Microsoft),
            ("dstorage.dll", PackageVendor::Microsoft),
            ("dstoragecore.dll", PackageVendor::Microsoft),
            ("dxcompiler.dll", PackageVendor::Microsoft),
            ("dxil.dll", PackageVendor::Microsoft),
            // NVIDIA
            ("nvngx_dlss.dll", PackageVendor::Nvidia),
            ("nvngx_dlssd.dll", PackageVendor::Nvidia),
            ("nvngx_dlssg.dll", PackageVendor::Nvidia),
            // AMD modern (v2.x / FSR 4 + 3.1.6 DX12 & Vulkan)
            ("amd_fidelityfx_loader_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_upscaler_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_framegeneration_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_radiancecache_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_denoiser_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_loader_vk.dll", PackageVendor::Amd),
            ("amd_fidelityfx_upscaler_vk.dll", PackageVendor::Amd),
            ("amd_fidelityfx_framegeneration_vk.dll", PackageVendor::Amd),
            // AMD legacy (v1.x / FSR 3.1.4 monolithic DX12 & Vulkan)
            ("amd_fidelityfx_dx12.dll", PackageVendor::Amd),
            ("amd_fidelityfx_vk.dll", PackageVendor::Amd),
            // Intel
            ("libxess.dll", PackageVendor::Intel),
            ("libxess_fg.dll", PackageVendor::Intel),
            ("libxess_dx11.dll", PackageVendor::Intel),
            ("libxell.dll", PackageVendor::Intel),
        ];

        assert_eq!(PACKAGE_SPECS.len(), required.len());
        for (key, vendor) in required {
            let spec = find_spec(key).unwrap_or_else(|| panic!("Missing spec: {key}"));
            assert_eq!(spec.vendor, vendor);
        }
    }

    #[test]
    fn version_comparison_handles_dxc_and_sha_up_to_date_correctly() {
        assert_eq!(
            normalize_release_version("1.10.2611.19 (b6a4228f9)"),
            "1.10.2611.19"
        );
        assert_eq!(normalize_release_version("v1.10.2611"), "1.10.2611");

        let dxc_current = DiscoveredPackageFile {
            path: "C:\\Game\\dxcompiler.dll".into(),
            local_version: "1.10.2611.19".into(),
            latest_version: "1.10.2611".into(),
            has_bak: false,
        };
        assert!(dxc_current.is_up_to_date());
        assert!(!dxc_current.has_known_update());

        let dxc_old_dxil = DiscoveredPackageFile {
            path: "C:\\Game\\dxil.dll".into(),
            local_version: "101.7.2207.25".into(),
            latest_version: "1.10.2611".into(),
            has_bak: false,
        };
        assert!(!dxc_old_dxil.is_up_to_date());
        assert!(dxc_old_dxil.has_known_update());

        // SHA-verified GitHub DLL must be Up to date even if PE ProductVersion is Unknown
        let sha_matched_no_ver = DiscoveredPackageFile {
            path: "C:\\Game\\amd_fidelityfx_dx12.dll".into(),
            local_version: "Unknown".into(),
            latest_version: "Up to date".into(),
            has_bak: false,
        };
        assert!(sha_matched_no_ver.is_up_to_date());
        assert!(!sha_matched_no_ver.has_known_update());

        let sha_outdated_no_ver = DiscoveredPackageFile {
            path: "C:\\Game\\amd_fidelityfx_dx12.dll".into(),
            local_version: "Unknown".into(),
            latest_version: "Update Available".into(),
            has_bak: false,
        };
        assert!(!sha_outdated_no_ver.is_up_to_date());
        assert!(sha_outdated_no_ver.has_known_update());
    }

    #[test]
    fn live_zero_api_resolvers_fetch_all_official_sources() {
        // Verifies live Git Smart HTTP v2 + GitHub Release redirect + NuGet without hitting api.github.com!
        let agent = http_agent();

        // 1. NVIDIA/DLSS (main)
        let nv_ref = resolve_git_ref(&agent, "NVIDIA/DLSS", GitRefSpec::Branch("main")).unwrap();
        let nv_files = fetch_directory_tree_files(
            &agent,
            "NVIDIA/DLSS",
            &nv_ref.commit_sha,
            "lib/Windows_x86_64/rel",
        )
        .unwrap();
        assert!(nv_files.contains_key("nvngx_dlss.dll"));
        assert!(nv_files.contains_key("nvngx_dlssd.dll"));
        assert!(nv_files.contains_key("nvngx_dlssg.dll"));

        // 2. AMD Modern FidelityFX-SDK v2.x (main -> signedbin: DX12 + Vulkan)
        let amd2_ref = resolve_git_ref(
            &agent,
            "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            GitRefSpec::Branch("main"),
        )
        .unwrap();
        let amd2_files = fetch_directory_tree_files(
            &agent,
            "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            &amd2_ref.commit_sha,
            "Kits/FidelityFX/signedbin",
        )
        .unwrap();
        for dll in [
            "amd_fidelityfx_loader_dx12.dll",
            "amd_fidelityfx_upscaler_dx12.dll",
            "amd_fidelityfx_framegeneration_dx12.dll",
            "amd_fidelityfx_radiancecache_dx12.dll",
            "amd_fidelityfx_denoiser_dx12.dll",
            "amd_fidelityfx_loader_vk.dll",
            "amd_fidelityfx_upscaler_vk.dll",
            "amd_fidelityfx_framegeneration_vk.dll",
        ] {
            assert!(amd2_files.contains_key(dll), "Missing modern AMD DLL: {dll}");
        }

        // 3. AMD Legacy FidelityFX-SDK v1.x (latest v1.* tag -> PrebuiltSignedDLL)
        let amd1_ref = resolve_git_ref(
            &agent,
            "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            GitRefSpec::LatestTagPrefix {
                prefix: "v1.",
                fallback: "v1.1.4",
            },
        )
        .unwrap();
        assert!(amd1_ref.ref_name.starts_with("v1."));
        let amd1_files = fetch_directory_tree_files(
            &agent,
            "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            &amd1_ref.commit_sha,
            "PrebuiltSignedDLL",
        )
        .unwrap();
        assert!(amd1_files.contains_key("amd_fidelityfx_dx12.dll"));
        assert!(amd1_files.contains_key("amd_fidelityfx_vk.dll"));

        // 4. Intel XeSS (main -> bin)
        let intel_ref = resolve_git_ref(&agent, "intel/xess", GitRefSpec::Branch("main")).unwrap();
        let intel_files =
            fetch_directory_tree_files(&agent, "intel/xess", &intel_ref.commit_sha, "bin").unwrap();
        for dll in [
            "libxess.dll",
            "libxess_fg.dll",
            "libxess_dx11.dll",
            "libxell.dll",
        ] {
            assert!(intel_files.contains_key(dll), "Missing Intel DLL: {dll}");
        }

        // 5. Microsoft DXC (zero-API /releases/latest redirect + expanded_assets)
        let dxc = resolve_github_release_zip("microsoft/DirectXShaderCompiler", "dxc_", ".zip")
            .expect("DXC release resolution failed");
        assert!(dxc.tag.starts_with('v'));
        assert!(dxc.asset_url.ends_with(".zip"));
        assert!(dxc.asset_url.contains("/dxc_"));
    }

    #[test]
    fn live_end_to_end_update_verify_and_rollback_amd_and_dxc() {
        let dir = tempfile::tempdir().unwrap();
        let vk_loader = dir.path().join("amd_fidelityfx_loader_vk.dll");
        let amd_legacy = dir.path().join("amd_fidelityfx_dx12.dll");
        let dxc = dir.path().join("dxcompiler.dll");
        let dxil = dir.path().join("dxil.dll");

        // Seed dummy x64 PE placeholders so scanner detects all 4 as outdated
        write_synthetic_pe(&vk_loader, 0x8664);
        write_synthetic_pe(&amd_legacy, 0x8664);
        write_synthetic_pe(&dxc, 0x8664);
        write_synthetic_pe(&dxil, 0x8664);
        let orig_vk = fs::read(&vk_loader).unwrap();
        let orig_dxc = fs::read(&dxc).unwrap();

        let before = find_package_files(&dir.path().to_string_lossy(), 4);
        for key in [
            "amd_fidelityfx_loader_vk.dll",
            "amd_fidelityfx_dx12.dll",
            "dxcompiler.dll",
            "dxil.dll",
        ] {
            let entry = before.get(key).unwrap().as_ref().unwrap();
            assert!(!entry.is_up_to_date(), "{key} should need update before patching");
        }

        let mut selections = BTreeMap::new();
        let mut found_paths = BTreeMap::new();
        for (key, p) in [
            ("amd_fidelityfx_loader_vk.dll", &vk_loader),
            ("amd_fidelityfx_dx12.dll", &amd_legacy),
            ("dxcompiler.dll", &dxc),
            ("dxil.dll", &dxil),
        ] {
            selections.insert(key.to_string(), true);
            found_paths.insert(key.to_string(), p.to_string_lossy().to_string());
        }

        let mut logs = Vec::new();
        let op = update_packages(&selections, &found_paths, |m| logs.push(m));
        for key in [
            "amd_fidelityfx_loader_vk.dll",
            "amd_fidelityfx_dx12.dll",
            "dxcompiler.dll",
            "dxil.dll",
        ] {
            let outcome = op.get(key).unwrap();
            assert!(outcome.success, "Update failed for {key}: {:?}", outcome.error);
            let p = Path::new(found_paths.get(key).unwrap());
            assert!(is_valid_x64_pe(p), "Updated {key} must be valid x64 PE");
            assert!(
                Path::new(&format!("{}.bak", p.to_string_lossy())).exists(),
                "Backup .bak must exist for {key}"
            );
        }

        // Re-scan must now report ALL 4 files as Up to date!
        let after = find_package_files(&dir.path().to_string_lossy(), 4);
        for key in [
            "amd_fidelityfx_loader_vk.dll",
            "amd_fidelityfx_dx12.dll",
            "dxcompiler.dll",
            "dxil.dll",
        ] {
            let entry = after.get(key).unwrap().as_ref().unwrap();
            assert!(
                entry.is_up_to_date(),
                "Post-update {key} should be up to date (local='{}', latest='{}')",
                entry.local_version,
                entry.latest_version
            );
            assert!(entry.has_bak);
        }

        // Rollback must cleanly restore originals
        let rb = rollback_packages(&selections, &found_paths, |_| {});
        assert!(rb.get("amd_fidelityfx_loader_vk.dll").unwrap().success);
        assert!(rb.get("dxcompiler.dll").unwrap().success);
        assert_eq!(fs::read(&vk_loader).unwrap(), orig_vk);
        assert_eq!(fs::read(&dxc).unwrap(), orig_dxc);
    }
}
