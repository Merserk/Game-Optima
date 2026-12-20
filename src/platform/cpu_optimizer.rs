use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(windows)]
use std::mem::zeroed;
#[cfg(windows)]
use std::sync::Once;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_ALL_ASSIGNED, HANDLE, LUID,
};
#[cfg(windows)]
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetSystemCpuSetInformation, RelationCache,
    RelationProcessorCore,
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetProcessAffinityMask, GetProcessGroupAffinity, OpenProcess,
    OpenProcessToken, SetProcessAffinityMask, SetProcessDefaultCpuSets,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_LIMITED_INFORMATION,
};

const RELATION_PROCESSOR_CORE_VAL: u32 = 0;
const RELATION_CACHE_VAL: u32 = 2;
const CACHE_TYPE_UNIFIED: i32 = 0;
const CACHE_TYPE_DATA: i32 = 2;

/// Minimum physical cores required inside a 3D V-Cache / asymmetric L3 domain before
/// pinning a game exclusively to that cache domain.
const MIN_CORES_FOR_ASYMMETRIC_L3_CCD: usize = 4;

/// Minimum physical cores required inside a single CCD / L3 domain before isolating a
/// symmetric multi-CCD processor (e.g. Ryzen 9 5900X/5950X/7900X/7950X/9900X/9950X) to
/// its fastest single CCD. Keeps older Zen 1/Zen+/Zen 2 3-core & 4-core CCXs on the
/// full-CPU physical-cores (SMT off) path so games are never starved to 3-4 cores.
const MIN_CORES_FOR_SYMMETRIC_MULTI_CCD: usize = 6;

/// Upper bound on plausible SMT threads per physical core. Any topology claiming more
/// logical processors share a single `(group, core_index)` indicates synthetic/broken
/// hypervisor metadata.
const MAX_PLAUSIBLE_SMT_WIDTH: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuOptimizationStrategy {
    /// Modern heterogeneous CPU (Intel P-cores + E-cores / LP-E, AMD Zen + Zen c, ARM big.LITTLE):
    /// selects only the fastest performance core tier(s) and keeps all their hardware threads.
    HybridPerformanceCores,
    /// Modern asymmetric L3 / 3D V-Cache multi-CCD CPU (e.g. Ryzen 9 7900X3D/7950X3D/9900X3D/9950X3D):
    /// selects the largest-L3 cache gaming CCD and keeps all its hardware threads.
    PreferredCacheCcd,
    /// Modern symmetric multi-CCD high-core CPU (e.g. Ryzen 9 5900X/5950X/7900X/7950X/9900X/9950X,
    /// Threadripper): selects the single fastest CCD (ranked by CPPC SchedulingClass) to eliminate
    /// cross-CCD latency while keeping all threads on that CCD.
    PreferredPerformanceCcd,
    /// Standard / older homogeneous single-tier CPU: selects physical cores only (SMT / Hyper-Threading off)
    /// to eliminate shared-core sibling thread contention.
    PhysicalCoresOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuSetInfo {
    pub id: u32,
    pub group: u16,
    pub logical_processor_index: u8,
    pub core_index: u8,
    pub last_level_cache_index: u8,
    pub numa_node_index: u8,
    pub efficiency_class: u8,
    pub scheduling_class: u8,
    pub parked: bool,
    pub allocated: bool,
    pub allocated_to_target_process: bool,
    pub real_time: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupAffinityMask {
    pub group: u16,
    pub mask: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheDomainInfo {
    pub level: u8,
    pub cache_size_bytes: u32,
    pub groups: Vec<GroupAffinityMask>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuSetSelection {
    pub success: bool,
    pub reason: Option<String>,
    pub strategy: CpuOptimizationStrategy,
    pub cpu_set_ids: Vec<u32>,
    pub selected_cpu_sets: Vec<CpuSetInfo>,
    pub filter_mode: &'static str,
    pub has_hybrid_efficiency: bool,
    pub selected_efficiency_class: u8,
    pub selected_l3_cache_bytes: Option<u32>,
    pub physical_core_count: usize,
    pub logical_processor_count: usize,
    pub smt_disabled: bool,
    pub has_smt: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessorCoreInfo {
    pub group: u16,
    pub mask: u64,
    pub efficiency_class: u8,
    pub smt: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackCoreSelection {
    pub success: bool,
    pub reason: Option<String>,
    pub strategy: CpuOptimizationStrategy,
    pub groups: Vec<GroupAffinityMask>,
    pub has_hybrid_efficiency: bool,
    pub selected_efficiency_class: u8,
    pub selected_l3_cache_bytes: Option<u32>,
    pub physical_core_count: usize,
    pub logical_processor_count: usize,
    pub smt_disabled: bool,
    pub has_smt: bool,
}

#[derive(Clone, Debug)]
pub struct CpuOptimizationResult {
    pub success: bool,
    pub method: String,
    pub reason: Option<String>,
    pub strategy: CpuOptimizationStrategy,
    pub physical_core_count: usize,
    pub logical_processor_count: usize,
    pub has_hybrid_efficiency: bool,
    pub selected_efficiency_class: u8,
    pub selected_l3_cache_bytes: Option<u32>,
    pub smt_disabled: bool,
    pub has_smt: bool,
    pub strict_affinity_applied: bool,
    pub strict_affinity_mask: Option<u64>,
}

pub fn parse_cpu_set_buffer(buffer: &[u8]) -> Vec<CpuSetInfo> {
    let mut cpu_sets = Vec::new();
    let mut offset = 0usize;

    while offset + 20 <= buffer.len() {
        let size = u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap_or([0; 4]))
            as usize;
        if size < 20 || offset + size > buffer.len() {
            break;
        }
        let entry_type =
            u32::from_le_bytes(buffer[offset + 4..offset + 8].try_into().unwrap_or([0; 4]));
        if entry_type == 0 {
            let flags = buffer[offset + 19];
            let scheduling_class = if size >= 21 && offset + 21 <= buffer.len() {
                buffer[offset + 20]
            } else {
                0
            };
            cpu_sets.push(CpuSetInfo {
                id: u32::from_le_bytes(
                    buffer[offset + 8..offset + 12].try_into().unwrap_or([0; 4]),
                ),
                group: u16::from_le_bytes(
                    buffer[offset + 12..offset + 14]
                        .try_into()
                        .unwrap_or([0; 2]),
                ),
                logical_processor_index: buffer[offset + 14],
                core_index: buffer[offset + 15],
                last_level_cache_index: buffer[offset + 16],
                numa_node_index: buffer[offset + 17],
                efficiency_class: buffer[offset + 18],
                scheduling_class,
                parked: (flags & 0x01) != 0,
                allocated: (flags & 0x02) != 0,
                allocated_to_target_process: (flags & 0x04) != 0,
                real_time: (flags & 0x08) != 0,
            });
        }
        offset += size;
    }

    cpu_sets
}

fn parse_group_affinity_array(
    record: &[u8],
    array_offset: usize,
    group_count: usize,
    ptr_size: usize,
) -> Vec<GroupAffinityMask> {
    let entry_size = ptr_size + 8; // Mask (usize) + Group (u16) + Reserved ([u16; 3])
    let mut masks = Vec::new();
    for i in 0..group_count {
        let g_off = array_offset + i * entry_size;
        if g_off + ptr_size + 2 > record.len() {
            break;
        }
        let mask = if ptr_size == 8 {
            u64::from_le_bytes(record[g_off..g_off + 8].try_into().unwrap_or([0; 8]))
        } else {
            u32::from_le_bytes(record[g_off..g_off + 4].try_into().unwrap_or([0; 4])) as u64
        };
        let group = u16::from_le_bytes(
            record[g_off + ptr_size..g_off + ptr_size + 2]
                .try_into()
                .unwrap_or([0; 2]),
        );
        if mask != 0 {
            masks.push(GroupAffinityMask { group, mask });
        }
    }
    masks
}

pub fn parse_processor_core_buffer_with_ptr_size(
    buffer: &[u8],
    ptr_size: usize,
) -> Vec<ProcessorCoreInfo> {
    let mut cores = Vec::new();
    let mut offset = 0usize;

    while offset + 32 <= buffer.len() {
        let relationship =
            u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap_or([0; 4]));
        let size = u32::from_le_bytes(
            buffer[offset + 4..offset + 8].try_into().unwrap_or([0; 4]),
        ) as usize;
        if size < 32 || offset + size > buffer.len() {
            break;
        }

        if relationship == RELATION_PROCESSOR_CORE_VAL {
            let record = &buffer[offset..offset + size];
            let flags = record[8];
            let efficiency_class = record[9];
            let raw_group_count =
                u16::from_le_bytes(record[30..32].try_into().unwrap_or([0; 2])) as usize;
            let group_count = raw_group_count.max(1);

            for gm in parse_group_affinity_array(record, 32, group_count, ptr_size) {
                cores.push(ProcessorCoreInfo {
                    group: gm.group,
                    mask: gm.mask,
                    efficiency_class,
                    smt: (flags & 0x01) != 0,
                });
            }
        }

        offset += size;
    }

    cores
}

pub fn parse_processor_core_buffer(buffer: &[u8]) -> Vec<ProcessorCoreInfo> {
    parse_processor_core_buffer_with_ptr_size(buffer, std::mem::size_of::<usize>())
}

pub fn parse_cache_buffer_with_ptr_size(buffer: &[u8], ptr_size: usize) -> Vec<CacheDomainInfo> {
    let mut domains = Vec::new();
    let mut offset = 0usize;

    while offset + 40 <= buffer.len() {
        let relationship =
            u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap_or([0; 4]));
        let size = u32::from_le_bytes(
            buffer[offset + 4..offset + 8].try_into().unwrap_or([0; 4]),
        ) as usize;
        if size < 40 || offset + size > buffer.len() {
            break;
        }

        if relationship == RELATION_CACHE_VAL {
            let record = &buffer[offset..offset + size];
            let level = record[8];
            let cache_size_bytes =
                u32::from_le_bytes(record[12..16].try_into().unwrap_or([0; 4]));
            let cache_type = i32::from_le_bytes(record[16..20].try_into().unwrap_or([0; 4]));
            // On Windows prior to 20H2, GroupCount can be 0 to indicate a single GroupMask entry.
            let raw_group_count =
                u16::from_le_bytes(record[38..40].try_into().unwrap_or([0; 2])) as usize;
            let group_count = raw_group_count.max(1);

            if level == 3
                && cache_size_bytes > 0
                && (cache_type == CACHE_TYPE_UNIFIED || cache_type == CACHE_TYPE_DATA)
            {
                let groups = parse_group_affinity_array(record, 40, group_count, ptr_size);
                if !groups.is_empty() {
                    domains.push(CacheDomainInfo {
                        level,
                        cache_size_bytes,
                        groups,
                    });
                }
            }
        }

        offset += size;
    }

    domains
}

pub fn parse_cache_buffer(buffer: &[u8]) -> Vec<CacheDomainInfo> {
    parse_cache_buffer_with_ptr_size(buffer, std::mem::size_of::<usize>())
}

/// Filter out only CPUs that are genuinely reserved/unavailable to the target process.
///
/// Crucially, `parked` CPUs are NEVER excluded here: Windows Power Manager dynamically
/// parks idle cores on Balanced/laptop power plans, and unparks them immediately once
/// scheduled. Filtering out `parked` cores at launch would permanently lock a game to
/// whichever few cores happened to be awake at that millisecond.
fn usable_cpu_sets(cpu_sets: &[CpuSetInfo]) -> (Vec<CpuSetInfo>, &'static str) {
    type CpuSetFilter = (&'static str, fn(&CpuSetInfo) -> bool);
    let filters: &[CpuSetFilter] = &[
        ("available", |c| {
            !c.real_time && (!c.allocated || c.allocated_to_target_process)
        }),
        ("available-including-realtime", |c| {
            !c.allocated || c.allocated_to_target_process
        }),
        ("all", |_| true),
    ];

    for &(mode, pred) in filters {
        let filtered: Vec<CpuSetInfo> = cpu_sets.iter().filter(|c| pred(c)).cloned().collect();
        if !filtered.is_empty() {
            return (filtered, mode);
        }
    }

    (Vec::new(), "none")
}

/// Determines whether `(group, core_index)` looks valid or has collapsed synthetic metadata
/// (e.g. a hypervisor setting `core_index = 0` for every vCPU).
fn core_index_is_reliable(cpu_sets: &[CpuSetInfo]) -> bool {
    let mut counts: BTreeMap<(u16, u8), usize> = BTreeMap::new();
    for c in cpu_sets {
        let count = counts.entry((c.group, c.core_index)).or_insert(0);
        *count += 1;
        if *count > MAX_PLAUSIBLE_SMT_WIDTH {
            return false;
        }
    }
    true
}

fn physical_core_key(c: &CpuSetInfo, reliable_core_index: bool) -> (u16, u8) {
    if reliable_core_index {
        (c.group, c.core_index)
    } else {
        (c.group, c.logical_processor_index)
    }
}

fn count_physical_cores<'a>(
    sets: impl IntoIterator<Item = &'a CpuSetInfo>,
    reliable_core_index: bool,
) -> usize {
    sets.into_iter()
        .map(|c| physical_core_key(c, reliable_core_index))
        .collect::<BTreeSet<_>>()
        .len()
}

fn pool_has_smt(sets: &[CpuSetInfo], reliable_core_index: bool) -> bool {
    let mut counts: BTreeMap<(u16, u8), usize> = BTreeMap::new();
    for c in sets {
        let entry = counts
            .entry(physical_core_key(c, reliable_core_index))
            .or_insert(0);
        *entry += 1;
        if *entry > 1 {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LlcDomainKey {
    CacheTable(usize),
    CpuSetIndex(u16, u8),
}

fn resolve_llc_domain(c: &CpuSetInfo, l3_caches: &[CacheDomainInfo]) -> (LlcDomainKey, u32) {
    if c.logical_processor_index < 64 {
        let bit = 1u64 << (c.logical_processor_index as u64);
        for (idx, cache) in l3_caches.iter().enumerate() {
            if cache.level == 3
                && cache
                    .groups
                    .iter()
                    .any(|g| g.group == c.group && (g.mask & bit) != 0)
            {
                return (LlcDomainKey::CacheTable(idx), cache.cache_size_bytes);
            }
        }
    }
    (
        LlcDomainKey::CpuSetIndex(c.group, c.last_level_cache_index),
        0,
    )
}

struct LlcCluster<'a> {
    l3_size_bytes: u32,
    entries: Vec<&'a CpuSetInfo>,
    physical_core_count: usize,
    peak_sched: u8,
    avg_sched_x1000: u64,
    tie_breaker: (u8, u16, u8),
}

fn build_llc_clusters<'a>(
    pool: &'a [CpuSetInfo],
    l3_caches: &[CacheDomainInfo],
    reliable_core_index: bool,
) -> Vec<LlcCluster<'a>> {
    let mut grouped: BTreeMap<LlcDomainKey, (u32, Vec<&'a CpuSetInfo>)> = BTreeMap::new();
    for c in pool {
        let (key, l3_bytes) = resolve_llc_domain(c, l3_caches);
        let entry = grouped.entry(key).or_insert_with(|| (l3_bytes, Vec::new()));
        if l3_bytes > entry.0 {
            entry.0 = l3_bytes;
        }
        entry.1.push(c);
    }

    let mut clusters = Vec::with_capacity(grouped.len());
    for (_, (l3_size_bytes, entries)) in grouped {
        // Compute scheduling class per physical core so SMT width does not distort averages.
        let mut core_sched: BTreeMap<(u16, u8), u8> = BTreeMap::new();
        let mut tie_breaker = (u8::MAX, u16::MAX, u8::MAX);

        for c in &entries {
            let ck = physical_core_key(c, reliable_core_index);
            let slot = core_sched.entry(ck).or_insert(0);
            if c.scheduling_class > *slot {
                *slot = c.scheduling_class;
            }
            let cand_tb = (c.numa_node_index, c.group, c.logical_processor_index);
            if cand_tb < tie_breaker {
                tie_breaker = cand_tb;
            }
        }

        let physical_core_count = core_sched.len();
        let peak_sched = core_sched.values().copied().max().unwrap_or(0);
        let sum_sched: u64 = core_sched.values().map(|&v| v as u64).sum();
        let avg_sched_x1000 = if physical_core_count > 0 {
            (sum_sched * 1000) / (physical_core_count as u64)
        } else {
            0
        };

        clusters.push(LlcCluster {
            l3_size_bytes,
            entries,
            physical_core_count,
            peak_sched,
            avg_sched_x1000,
            tie_breaker,
        });
    }

    clusters
}

fn cluster_rank(c: &LlcCluster<'_>) -> (u8, u64, usize, Reverse<(u8, u16, u8)>) {
    (
        c.peak_sched,
        c.avg_sched_x1000,
        c.physical_core_count,
        Reverse(c.tie_breaker),
    )
}

fn narrow_by_ccd_topology(
    pool: &[CpuSetInfo],
    l3_caches: &[CacheDomainInfo],
    reliable_core_index: bool,
) -> Option<(CpuOptimizationStrategy, Vec<CpuSetInfo>, Option<u32>)> {
    let clusters = build_llc_clusters(pool, l3_caches, reliable_core_index);
    if clusters.len() < 2 {
        return None;
    }

    // 1. Asymmetric L3 cache sizes -> 3D V-Cache CCD (e.g. Ryzen 9 7900X3D/7950X3D/9900X3D/9950X3D)
    let sized_clusters: Vec<&LlcCluster<'_>> =
        clusters.iter().filter(|c| c.l3_size_bytes > 0).collect();
    if sized_clusters.len() >= 2 {
        let min_l3 = sized_clusters
            .iter()
            .map(|c| c.l3_size_bytes)
            .min()
            .unwrap_or(0);
        let max_l3 = sized_clusters
            .iter()
            .map(|c| c.l3_size_bytes)
            .max()
            .unwrap_or(0);

        if max_l3 > min_l3 {
            let max_l3_clusters: Vec<&LlcCluster<'_>> = sized_clusters
                .into_iter()
                .filter(|c| c.l3_size_bytes == max_l3)
                .collect();

            if let Some(best) = max_l3_clusters
                .iter()
                .copied()
                .max_by_key(|c| cluster_rank(c))
                && best.physical_core_count >= MIN_CORES_FOR_ASYMMETRIC_L3_CCD
            {
                let selected: Vec<CpuSetInfo> = if max_l3_clusters.len() > 1
                    && best.physical_core_count >= MIN_CORES_FOR_SYMMETRIC_MULTI_CCD
                {
                    best.entries.iter().copied().cloned().collect()
                } else {
                    max_l3_clusters
                        .into_iter()
                        .flat_map(|cl| cl.entries.iter().copied().cloned())
                        .collect()
                };
                if !selected.is_empty() && selected.len() < pool.len() {
                    return Some((
                        CpuOptimizationStrategy::PreferredCacheCcd,
                        selected,
                        Some(max_l3),
                    ));
                }
            }
        }
    }

    // 2. Symmetric multi-CCD high-core CPU (e.g. Ryzen 9 5900X/5950X/7900X/7950X/9900X/9950X,
    //    Threadripper, dual-socket Xeon) where each CCD has >= 6 physical cores.
    let best_ccd = clusters
        .iter()
        .filter(|c| c.physical_core_count >= MIN_CORES_FOR_SYMMETRIC_MULTI_CCD)
        .max_by_key(|c| cluster_rank(c));

    if let Some(best) = best_ccd
        && best.entries.len() < pool.len()
    {
        let selected: Vec<CpuSetInfo> = best.entries.iter().copied().cloned().collect();
        let l3 = (best.l3_size_bytes > 0).then_some(best.l3_size_bytes);
        return Some((CpuOptimizationStrategy::PreferredPerformanceCcd, selected, l3));
    }

    None
}

pub fn select_cpu_sets_for_core_optimization(cpu_sets: &[CpuSetInfo]) -> CpuSetSelection {
    select_cpu_sets_for_core_optimization_with_cache(cpu_sets, &[])
}

pub fn select_cpu_sets_for_core_optimization_with_cache(
    cpu_sets: &[CpuSetInfo],
    l3_caches: &[CacheDomainInfo],
) -> CpuSetSelection {
    let (candidates, filter_mode) = usable_cpu_sets(cpu_sets);
    if candidates.is_empty() {
        return CpuSetSelection {
            success: false,
            reason: Some("No usable CPU sets were found.".to_string()),
            strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
            cpu_set_ids: Vec::new(),
            selected_cpu_sets: Vec::new(),
            filter_mode,
            has_hybrid_efficiency: false,
            selected_efficiency_class: 0,
            selected_l3_cache_bytes: None,
            physical_core_count: 0,
            logical_processor_count: 0,
            smt_disabled: false,
            has_smt: false,
        };
    }

    let reliable_core_index = core_index_is_reliable(cpu_sets);
    let system_has_smt = pool_has_smt(&candidates, reliable_core_index);

    // Inspect efficiency classes across the full system topology so an OS allocation
    // flag on a P-core can never misclassify a hybrid CPU as homogeneous E-cores.
    let all_eff_classes: Vec<u8> = cpu_sets
        .iter()
        .map(|c| c.efficiency_class)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .rev() // Microsoft spec: higher EfficiencyClass = higher performance
        .collect();

    let max_eff = *all_eff_classes.first().unwrap_or(&0);
    let min_eff = *all_eff_classes.last().unwrap_or(&0);
    let has_hybrid = all_eff_classes.len() > 1;

    // Strategy 1: Modern Hybrid CPU (P-cores vs E-cores / LP-E / Zen c / big.LITTLE)
    if has_hybrid {
        let mut selected_classes: BTreeSet<u8> = BTreeSet::new();
        selected_classes.insert(max_eff);
        let mut effective_filter_mode = filter_mode;

        let mut perf_pool: Vec<CpuSetInfo> = candidates
            .iter()
            .filter(|c| selected_classes.contains(&c.efficiency_class))
            .cloned()
            .collect();

        if perf_pool.is_empty() {
            effective_filter_mode = "all";
            perf_pool = cpu_sets
                .iter()
                .filter(|c| selected_classes.contains(&c.efficiency_class))
                .cloned()
                .collect();
        }

        // Single-Prime-Core safeguard (e.g. 1 Prime + 3 Big + 4 Little): never strand a game
        // on 1 physical core when another performance tier above the lowest E-core tier exists.
        let mut tier_idx = 1usize;
        while count_physical_cores(&perf_pool, reliable_core_index) < 2
            && tier_idx < all_eff_classes.len()
            && all_eff_classes[tier_idx] > min_eff
        {
            selected_classes.insert(all_eff_classes[tier_idx]);
            perf_pool = candidates
                .iter()
                .filter(|c| selected_classes.contains(&c.efficiency_class))
                .cloned()
                .collect();
            if perf_pool.is_empty() {
                effective_filter_mode = "all";
                perf_pool = cpu_sets
                    .iter()
                    .filter(|c| selected_classes.contains(&c.efficiency_class))
                    .cloned()
                    .collect();
            }
            tier_idx += 1;
        }

        // If the selected P-cores themselves span asymmetric/multi-CCD L3 domains (future
        // hybrid + X3D/multi-CCD parts), narrow to the fastest P-core CCD as well.
        let (mut selected, selected_l3_cache_bytes) =
            if let Some((_, narrowed, l3)) =
                narrow_by_ccd_topology(&perf_pool, l3_caches, reliable_core_index)
            {
                (narrowed, l3)
            } else {
                (perf_pool, None)
            };

        selected.sort_by_key(|c| (c.group, c.core_index, c.logical_processor_index, c.id));

        let physical_core_count = count_physical_cores(&selected, reliable_core_index);
        let logical_processor_count = selected.len();
        let cpu_set_ids: Vec<u32> = selected.iter().map(|c| c.id).collect();
        let has_smt = pool_has_smt(&selected, reliable_core_index);

        return CpuSetSelection {
            success: logical_processor_count > 0,
            reason: if logical_processor_count > 0 {
                None
            } else {
                Some("No performance cores were selected.".to_string())
            },
            strategy: CpuOptimizationStrategy::HybridPerformanceCores,
            cpu_set_ids,
            selected_cpu_sets: selected,
            filter_mode: effective_filter_mode,
            has_hybrid_efficiency: true,
            selected_efficiency_class: max_eff,
            selected_l3_cache_bytes,
            physical_core_count,
            logical_processor_count,
            smt_disabled: false,
            has_smt,
        };
    }

    // Strategy 1b: Hybrid P+E CPU on older Windows 10 / VM passthrough where EfficiencyClass
    // is reported as 0 on all cores, yet P-cores are clearly distinguished by 2-way HT/SMT
    // while E-cores are non-SMT (>= 2 SMT cores and >= 2 non-SMT cores in the full topology).
    if reliable_core_index {
        let mut full_by_core: BTreeMap<(u16, u8), Vec<&CpuSetInfo>> = BTreeMap::new();
        for c in cpu_sets {
            full_by_core.entry((c.group, c.core_index)).or_default().push(c);
        }
        let smt_core_keys: BTreeSet<(u16, u8)> = full_by_core
            .iter()
            .filter(|(_, list)| list.len() >= 2)
            .map(|(k, _)| *k)
            .collect();
        let non_smt_core_keys: BTreeSet<(u16, u8)> = full_by_core
            .iter()
            .filter(|(_, list)| list.len() == 1)
            .map(|(k, _)| *k)
            .collect();

        if smt_core_keys.len() >= 2 && non_smt_core_keys.len() >= 2 {
            let smt_sched_sum: u64 = smt_core_keys
                .iter()
                .map(|k| {
                    full_by_core[k]
                        .iter()
                        .map(|c| c.scheduling_class as u64)
                        .max()
                        .unwrap_or(0)
                })
                .sum();
            let non_smt_sched_sum: u64 = non_smt_core_keys
                .iter()
                .map(|k| {
                    full_by_core[k]
                        .iter()
                        .map(|c| c.scheduling_class as u64)
                        .max()
                        .unwrap_or(0)
                })
                .sum();
            let sched_consistent = (smt_sched_sum == 0 && non_smt_sched_sum == 0)
                || smt_sched_sum * (non_smt_core_keys.len() as u64)
                    >= non_smt_sched_sum * (smt_core_keys.len() as u64);

            if sched_consistent {
                let mut effective_filter_mode = filter_mode;
                let mut perf_pool: Vec<CpuSetInfo> = candidates
                    .iter()
                    .filter(|c| smt_core_keys.contains(&(c.group, c.core_index)))
                    .cloned()
                    .collect();
                if perf_pool.is_empty() {
                    effective_filter_mode = "all";
                    perf_pool = cpu_sets
                        .iter()
                        .filter(|c| smt_core_keys.contains(&(c.group, c.core_index)))
                        .cloned()
                        .collect();
                }

                let (mut selected, selected_l3_cache_bytes) = if let Some((_, narrowed, l3)) =
                    narrow_by_ccd_topology(&perf_pool, l3_caches, reliable_core_index)
                {
                    (narrowed, l3)
                } else {
                    (perf_pool, None)
                };

                selected.sort_by_key(|c| (c.group, c.core_index, c.logical_processor_index, c.id));
                let physical_core_count = count_physical_cores(&selected, reliable_core_index);
                let logical_processor_count = selected.len();
                let cpu_set_ids: Vec<u32> = selected.iter().map(|c| c.id).collect();
                let has_smt = pool_has_smt(&selected, reliable_core_index);

                return CpuSetSelection {
                    success: logical_processor_count > 0,
                    reason: if logical_processor_count > 0 {
                        None
                    } else {
                        Some("No performance cores were selected.".to_string())
                    },
                    strategy: CpuOptimizationStrategy::HybridPerformanceCores,
                    cpu_set_ids,
                    selected_cpu_sets: selected,
                    filter_mode: effective_filter_mode,
                    has_hybrid_efficiency: true,
                    selected_efficiency_class: max_eff,
                    selected_l3_cache_bytes,
                    physical_core_count,
                    logical_processor_count,
                    smt_disabled: false,
                    has_smt,
                };
            }
        }
    }

    // Strategy 2 & 3: Modern Asymmetric 3D V-Cache CCD or Symmetric Multi-CCD High-Core CPU
    if let Some((strategy, mut selected, selected_l3_cache_bytes)) =
        narrow_by_ccd_topology(&candidates, l3_caches, reliable_core_index)
    {
        selected.sort_by_key(|c| (c.group, c.core_index, c.logical_processor_index, c.id));
        let physical_core_count = count_physical_cores(&selected, reliable_core_index);
        let logical_processor_count = selected.len();
        let cpu_set_ids: Vec<u32> = selected.iter().map(|c| c.id).collect();
        let has_smt = pool_has_smt(&selected, reliable_core_index);

        return CpuSetSelection {
            success: logical_processor_count > 0,
            reason: if logical_processor_count > 0 {
                None
            } else {
                Some("No fastest CCD cores were selected.".to_string())
            },
            strategy,
            cpu_set_ids,
            selected_cpu_sets: selected,
            filter_mode,
            has_hybrid_efficiency: false,
            selected_efficiency_class: max_eff,
            selected_l3_cache_bytes,
            physical_core_count,
            logical_processor_count,
            smt_disabled: false,
            has_smt,
        };
    }

    // Strategy 4: Old / Homogeneous single-tier CPU -> Physical cores only (SMT / HT off)
    let mut by_core: BTreeMap<(u16, u8), Vec<&CpuSetInfo>> = BTreeMap::new();
    for c in &candidates {
        by_core
            .entry(physical_core_key(c, reliable_core_index))
            .or_default()
            .push(c);
    }

    let mut selected: Vec<CpuSetInfo> = by_core
        .into_values()
        .filter_map(|mut list| {
            list.sort_by_key(|c| {
                let penalty = (if c.real_time { 4u8 } else { 0 })
                    + (if c.allocated && !c.allocated_to_target_process {
                        2
                    } else {
                        0
                    });
                (penalty, c.logical_processor_index, c.id)
            });
            list.first().copied().cloned()
        })
        .collect();

    selected.sort_by_key(|c| (c.group, c.core_index, c.logical_processor_index, c.id));

    let cpu_set_ids: Vec<u32> = selected.iter().map(|c| c.id).collect();
    let count = selected.len();

    CpuSetSelection {
        success: count > 0,
        reason: if count > 0 {
            None
        } else {
            Some("No physical cores were selected.".to_string())
        },
        strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
        cpu_set_ids,
        selected_cpu_sets: selected,
        filter_mode,
        has_hybrid_efficiency: false,
        selected_efficiency_class: max_eff,
        selected_l3_cache_bytes: None,
        physical_core_count: count,
        logical_processor_count: count,
        smt_disabled: system_has_smt,
        has_smt: system_has_smt,
    }
}

fn core_matches_cache(core: &ProcessorCoreInfo, cache: &CacheDomainInfo) -> bool {
    cache.level == 3
        && cache
            .groups
            .iter()
            .any(|g| g.group == core.group && (g.mask & core.mask) != 0)
}

fn narrow_fallback_cores_by_cache<'a>(
    cores: &[&'a ProcessorCoreInfo],
    l3_caches: &[CacheDomainInfo],
) -> Option<(CpuOptimizationStrategy, Vec<&'a ProcessorCoreInfo>, Option<u32>)> {
    if l3_caches.len() < 2 {
        return None;
    }

    let mut by_cache: Vec<(usize, u32, Vec<&'a ProcessorCoreInfo>)> = Vec::new();
    for (idx, cache) in l3_caches.iter().enumerate() {
        if cache.level != 3 {
            continue;
        }
        let matched: Vec<&'a ProcessorCoreInfo> = cores
            .iter()
            .copied()
            .filter(|c| core_matches_cache(c, cache))
            .collect();
        if !matched.is_empty() {
            by_cache.push((idx, cache.cache_size_bytes, matched));
        }
    }

    if by_cache.len() < 2 {
        return None;
    }

    let min_l3 = by_cache.iter().map(|(_, s, _)| *s).min().unwrap_or(0);
    let max_l3 = by_cache.iter().map(|(_, s, _)| *s).max().unwrap_or(0);

    // Asymmetric L3 (3D V-Cache CCD)
    if max_l3 > min_l3 && max_l3 > 0 {
        let best_max = by_cache
            .iter()
            .filter(|(_, s, _)| *s == max_l3)
            .max_by_key(|(idx, _, list)| (list.len(), Reverse(*idx)));
        if let Some((_, _, best_list)) = best_max
            && best_list.len() >= MIN_CORES_FOR_ASYMMETRIC_L3_CCD
            && best_list.len() < cores.len()
        {
            return Some((
                CpuOptimizationStrategy::PreferredCacheCcd,
                best_list.clone(),
                Some(max_l3),
            ));
        }
    }

    // Symmetric Multi-CCD (>= 6 physical cores per CCD): pick primary CCD (highest core count, lowest index)
    let best_sym = by_cache
        .iter()
        .filter(|(_, _, list)| list.len() >= MIN_CORES_FOR_SYMMETRIC_MULTI_CCD)
        .max_by_key(|(idx, _, list)| (list.len(), Reverse(*idx)));
    if let Some((_, size, best_list)) = best_sym
        && best_list.len() < cores.len()
    {
        return Some((
            CpuOptimizationStrategy::PreferredPerformanceCcd,
            best_list.clone(),
            (*size > 0).then_some(*size),
        ));
    }

    None
}

pub fn select_processor_cores_for_fallback(cores: &[ProcessorCoreInfo]) -> FallbackCoreSelection {
    select_processor_cores_for_fallback_with_cache(cores, &[])
}

pub fn select_processor_cores_for_fallback_with_cache(
    cores: &[ProcessorCoreInfo],
    l3_caches: &[CacheDomainInfo],
) -> FallbackCoreSelection {
    let candidates: Vec<&ProcessorCoreInfo> = cores.iter().filter(|c| c.mask != 0).collect();
    if candidates.is_empty() {
        return FallbackCoreSelection {
            success: false,
            reason: Some("No processor core topology was found.".to_string()),
            strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
            groups: Vec::new(),
            has_hybrid_efficiency: false,
            selected_efficiency_class: 0,
            selected_l3_cache_bytes: None,
            physical_core_count: 0,
            logical_processor_count: 0,
            smt_disabled: false,
            has_smt: false,
        };
    }

    let eff_classes: Vec<u8> = candidates
        .iter()
        .map(|c| c.efficiency_class)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .rev()
        .collect();
    let max_eff = *eff_classes.first().unwrap_or(&0);
    let min_eff = *eff_classes.last().unwrap_or(&0);
    let has_hybrid = eff_classes.len() > 1;
    let system_has_smt = candidates
        .iter()
        .any(|c| c.smt || c.mask.count_ones() > 1);
    let smt_cores_in_candidates: Vec<&ProcessorCoreInfo> = candidates
        .iter()
        .copied()
        .filter(|c| c.mask.count_ones() >= 2)
        .collect();
    let non_smt_cores_in_candidates: Vec<&ProcessorCoreInfo> = candidates
        .iter()
        .copied()
        .filter(|c| c.mask.count_ones() == 1)
        .collect();
    let has_asymmetric_smt_hybrid = !has_hybrid
        && smt_cores_in_candidates.len() >= 2
        && non_smt_cores_in_candidates.len() >= 2;

    let (strategy, selected_cores, selected_l3_cache_bytes, keep_smt, detected_hybrid) = if has_hybrid
    {
        let mut selected_classes: BTreeSet<u8> = BTreeSet::new();
        selected_classes.insert(max_eff);
        let mut perf_cores: Vec<&ProcessorCoreInfo> = candidates
            .iter()
            .copied()
            .filter(|c| selected_classes.contains(&c.efficiency_class))
            .collect();

        let mut tier_idx = 1usize;
        while perf_cores.len() < 2
            && tier_idx < eff_classes.len()
            && eff_classes[tier_idx] > min_eff
        {
            selected_classes.insert(eff_classes[tier_idx]);
            perf_cores = candidates
                .iter()
                .copied()
                .filter(|c| selected_classes.contains(&c.efficiency_class))
                .collect();
            tier_idx += 1;
        }

        if let Some((_, narrowed, l3)) = narrow_fallback_cores_by_cache(&perf_cores, l3_caches) {
            (
                CpuOptimizationStrategy::HybridPerformanceCores,
                narrowed,
                l3,
                true,
                true,
            )
        } else {
            (
                CpuOptimizationStrategy::HybridPerformanceCores,
                perf_cores,
                None,
                true,
                true,
            )
        }
    } else if has_asymmetric_smt_hybrid {
        if let Some((_, narrowed, l3)) =
            narrow_fallback_cores_by_cache(&smt_cores_in_candidates, l3_caches)
        {
            (
                CpuOptimizationStrategy::HybridPerformanceCores,
                narrowed,
                l3,
                true,
                true,
            )
        } else {
            (
                CpuOptimizationStrategy::HybridPerformanceCores,
                smt_cores_in_candidates,
                None,
                true,
                true,
            )
        }
    } else if let Some((strat, narrowed, l3)) =
        narrow_fallback_cores_by_cache(&candidates, l3_caches)
    {
        (strat, narrowed, l3, true, false)
    } else {
        (
            CpuOptimizationStrategy::PhysicalCoresOnly,
            candidates,
            None,
            false,
            false,
        )
    };

    let mut groups: BTreeMap<u16, u64> = BTreeMap::new();
    for core in &selected_cores {
        if keep_smt {
            let entry = groups.entry(core.group).or_insert(0);
            *entry |= core.mask;
        } else {
            let lowest_bit = core.mask.trailing_zeros();
            if lowest_bit < 64 {
                let entry = groups.entry(core.group).or_insert(0);
                *entry |= 1u64 << lowest_bit;
            }
        }
    }

    let group_vec: Vec<GroupAffinityMask> = groups
        .into_iter()
        .map(|(group, mask)| GroupAffinityMask { group, mask })
        .collect();
    let logical_processor_count: usize = group_vec
        .iter()
        .map(|g| g.mask.count_ones() as usize)
        .sum();
    let selected_has_smt = if keep_smt {
        selected_cores
            .iter()
            .any(|c| c.smt || c.mask.count_ones() > 1)
    } else {
        system_has_smt
    };

    FallbackCoreSelection {
        success: !group_vec.is_empty(),
        reason: if !group_vec.is_empty() {
            None
        } else {
            Some("No physical cores were selected from fallback topology.".to_string())
        },
        strategy,
        groups: group_vec,
        has_hybrid_efficiency: detected_hybrid,
        selected_efficiency_class: max_eff,
        selected_l3_cache_bytes,
        physical_core_count: selected_cores.len(),
        logical_processor_count,
        smt_disabled: !keep_smt && system_has_smt,
        has_smt: selected_has_smt,
    }
}

fn single_group_affinity_from_cpu_sets(selection: &CpuSetSelection) -> Option<GroupAffinityMask> {
    let groups: BTreeSet<u16> = selection
        .selected_cpu_sets
        .iter()
        .map(|c| c.group)
        .collect();
    if groups.len() != 1 {
        return None;
    }
    let group = *groups.iter().next()?;
    let mut mask = 0u64;
    for c in &selection.selected_cpu_sets {
        if c.logical_processor_index >= 64 {
            return None;
        }
        mask |= 1u64 << (c.logical_processor_index as u64);
    }
    if mask == 0 {
        None
    } else {
        Some(GroupAffinityMask { group, mask })
    }
}

#[cfg(windows)]
fn enable_debug_privilege_once() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES,
            &mut token,
        ) == 0
            || token.is_null()
        {
            return;
        }
        let name: Vec<u16> = "SeDebugPrivilege\0".encode_utf16().collect();
        let mut luid: LUID = zeroed();
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let ok = AdjustTokenPrivileges(
                token,
                0,
                &tp,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let _ = ok != 0 && GetLastError() != ERROR_NOT_ALL_ASSIGNED;
        }
        CloseHandle(token);
    });
}

#[cfg(windows)]
fn get_system_cpu_sets(process_handle: HANDLE) -> Vec<CpuSetInfo> {
    unsafe {
        let mut returned_len: u32 = 0;
        let ok = GetSystemCpuSetInformation(
            std::ptr::null_mut(),
            0,
            &mut returned_len,
            process_handle,
            0,
        );
        if ok == 0 && GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            return Vec::new();
        }
        if returned_len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; returned_len as usize];
        let ok2 = GetSystemCpuSetInformation(
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut returned_len,
            process_handle,
            0,
        );
        if ok2 == 0 {
            return Vec::new();
        }
        parse_cpu_set_buffer(&buf[..(returned_len as usize).min(buf.len())])
    }
}

#[cfg(windows)]
fn get_logical_processor_info_raw(relationship: i32) -> Vec<u8> {
    unsafe {
        let mut returned_len: u32 = 0;
        let ok =
            GetLogicalProcessorInformationEx(relationship, std::ptr::null_mut(), &mut returned_len);
        if ok == 0 && GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            return Vec::new();
        }
        if returned_len == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u8; returned_len as usize];
        let ok2 =
            GetLogicalProcessorInformationEx(relationship, buf.as_mut_ptr().cast(), &mut returned_len);
        if ok2 == 0 {
            return Vec::new();
        }
        buf.truncate((returned_len as usize).min(buf.len()));
        buf
    }
}

#[cfg(windows)]
fn get_processor_core_relationships() -> Vec<ProcessorCoreInfo> {
    let buf = get_logical_processor_info_raw(RelationProcessorCore);
    if buf.is_empty() {
        return Vec::new();
    }
    parse_processor_core_buffer(&buf)
}

#[cfg(windows)]
fn get_l3_cache_domains() -> Vec<CacheDomainInfo> {
    let buf = get_logical_processor_info_raw(RelationCache);
    if buf.is_empty() {
        return Vec::new();
    }
    parse_cache_buffer(&buf)
}

/// Inspects the current host's CPU topology and returns the optimization plan that would be
/// applied to a launched game, without modifying any process.
#[cfg(windows)]
pub fn detect_system_cpu_optimization_plan() -> CpuSetSelection {
    let cpu_sets = get_system_cpu_sets(std::ptr::null_mut());
    let l3_caches = get_l3_cache_domains();
    select_cpu_sets_for_core_optimization_with_cache(&cpu_sets, &l3_caches)
}

#[cfg(windows)]
unsafe fn can_apply_process_affinity_for_group(
    handle: HANDLE,
    target_group: u16,
    system_has_multiple_groups: bool,
) -> bool {
    let mut count: u16 = 16;
    let mut groups = [0u16; 16];
    if unsafe { GetProcessGroupAffinity(handle, &mut count, groups.as_mut_ptr()) } != 0 {
        return count == 1 && groups[0] == target_group;
    }
    !system_has_multiple_groups && target_group == 0
}

#[cfg(windows)]
unsafe fn try_apply_strict_affinity(
    handle: HANDLE,
    target: &GroupAffinityMask,
    system_has_multiple_groups: bool,
) -> Option<u64> {
    if !unsafe {
        can_apply_process_affinity_for_group(handle, target.group, system_has_multiple_groups)
    } {
        return None;
    }

    let Ok(desired_mask) = usize::try_from(target.mask) else {
        return None;
    };
    if desired_mask == 0 {
        return None;
    }

    let mut proc_mask: usize = 0;
    let mut sys_mask: usize = 0;
    let effective_mask =
        if unsafe { GetProcessAffinityMask(handle, &mut proc_mask, &mut sys_mask) } != 0
            && sys_mask != 0
        {
            desired_mask & sys_mask
        } else {
            desired_mask
        };

    if effective_mask == 0 {
        return None;
    }

    if unsafe { SetProcessAffinityMask(handle, effective_mask) } != 0 {
        Some(effective_mask as u64)
    } else {
        None
    }
}

pub fn apply_cpu_core_optimization(pid: u32) -> CpuOptimizationResult {
    #[cfg(not(windows))]
    {
        let _ = pid;
        return CpuOptimizationResult {
            success: false,
            method: String::new(),
            reason: Some("CPU Core Optimization is only supported on Windows.".to_string()),
            strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
            physical_core_count: 0,
            logical_processor_count: 0,
            has_hybrid_efficiency: false,
            selected_efficiency_class: 0,
            selected_l3_cache_bytes: None,
            smt_disabled: false,
            has_smt: false,
            strict_affinity_applied: false,
            strict_affinity_mask: None,
        };
    }

    #[cfg(windows)]
    unsafe {
        enable_debug_privilege_once();

        let full_access = PROCESS_QUERY_LIMITED_INFORMATION
            | PROCESS_SET_LIMITED_INFORMATION
            | PROCESS_SET_INFORMATION;
        let mut handle = OpenProcess(full_access, 0, pid);
        let mut has_full_set_access = true;

        if handle.is_null() {
            // Fallback for processes that allow CPU Sets (limited) but deny full PROCESS_SET_INFORMATION
            let limited_access =
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_LIMITED_INFORMATION;
            handle = OpenProcess(limited_access, 0, pid);
            has_full_set_access = false;
        }

        if handle.is_null() {
            return CpuOptimizationResult {
                success: false,
                method: String::new(),
                reason: Some(format!("OpenProcess failed with error {}.", GetLastError())),
                strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
                physical_core_count: 0,
                logical_processor_count: 0,
                has_hybrid_efficiency: false,
                selected_efficiency_class: 0,
                selected_l3_cache_bytes: None,
                smt_disabled: false,
                has_smt: false,
                strict_affinity_applied: false,
                strict_affinity_mask: None,
            };
        }

        let l3_caches = get_l3_cache_domains();

        let mut cpu_sets = get_system_cpu_sets(handle);
        if cpu_sets.is_empty() {
            cpu_sets = get_system_cpu_sets(std::ptr::null_mut());
        }

        if !cpu_sets.is_empty() {
            let system_has_multiple_groups = cpu_sets
                .iter()
                .map(|c| c.group)
                .collect::<BTreeSet<_>>()
                .len()
                > 1;

            let selection = select_cpu_sets_for_core_optimization_with_cache(&cpu_sets, &l3_caches);
            if selection.success {
                let cpu_sets_ok = SetProcessDefaultCpuSets(
                    handle,
                    selection.cpu_set_ids.as_ptr(),
                    selection.cpu_set_ids.len() as u32,
                ) != 0;

                let strict_mask = if has_full_set_access {
                    single_group_affinity_from_cpu_sets(&selection).and_then(|target| {
                        try_apply_strict_affinity(handle, &target, system_has_multiple_groups)
                    })
                } else {
                    None
                };

                if cpu_sets_ok || strict_mask.is_some() {
                    CloseHandle(handle);
                    let method = match (cpu_sets_ok, strict_mask.is_some()) {
                        (true, true) => "cpu-sets+affinity",
                        (true, false) => "cpu-sets",
                        (false, true) => "affinity",
                        (false, false) => "",
                    };
                    return CpuOptimizationResult {
                        success: true,
                        method: method.to_string(),
                        reason: None,
                        strategy: selection.strategy,
                        physical_core_count: selection.physical_core_count,
                        logical_processor_count: selection.logical_processor_count,
                        has_hybrid_efficiency: selection.has_hybrid_efficiency,
                        selected_efficiency_class: selection.selected_efficiency_class,
                        selected_l3_cache_bytes: selection.selected_l3_cache_bytes,
                        smt_disabled: selection.smt_disabled,
                        has_smt: selection.has_smt,
                        strict_affinity_applied: strict_mask.is_some(),
                        strict_affinity_mask: strict_mask,
                    };
                }
            }
        }

        // Fallback path using GetLogicalProcessorInformationEx(RelationProcessorCore + RelationCache)
        let cores = get_processor_core_relationships();
        let system_has_multiple_groups = cores
            .iter()
            .map(|c| c.group)
            .collect::<BTreeSet<_>>()
            .len()
            > 1;
        let fallback = select_processor_cores_for_fallback_with_cache(&cores, &l3_caches);
        if !fallback.success || fallback.groups.len() != 1 || !has_full_set_access {
            CloseHandle(handle);
            return CpuOptimizationResult {
                success: false,
                method: "processor-core-affinity".to_string(),
                reason: fallback.reason.or_else(|| {
                    if !has_full_set_access {
                        Some(
                            "Process denied PROCESS_SET_INFORMATION and CPU Sets could not be applied."
                                .to_string(),
                        )
                    } else {
                        Some(
                            "Fallback affinity can only safely apply a single processor group."
                                .to_string(),
                        )
                    }
                }),
                strategy: fallback.strategy,
                physical_core_count: fallback.physical_core_count,
                logical_processor_count: fallback.logical_processor_count,
                has_hybrid_efficiency: fallback.has_hybrid_efficiency,
                selected_efficiency_class: fallback.selected_efficiency_class,
                selected_l3_cache_bytes: fallback.selected_l3_cache_bytes,
                smt_disabled: fallback.smt_disabled,
                has_smt: fallback.has_smt,
                strict_affinity_applied: false,
                strict_affinity_mask: None,
            };
        }

        let applied_mask =
            try_apply_strict_affinity(handle, &fallback.groups[0], system_has_multiple_groups);
        let err = GetLastError();
        CloseHandle(handle);

        let Some(mask) = applied_mask else {
            return CpuOptimizationResult {
                success: false,
                method: "processor-core-affinity".to_string(),
                reason: Some(format!("SetProcessAffinityMask failed with error {err}.")),
                strategy: fallback.strategy,
                physical_core_count: fallback.physical_core_count,
                logical_processor_count: fallback.logical_processor_count,
                has_hybrid_efficiency: fallback.has_hybrid_efficiency,
                selected_efficiency_class: fallback.selected_efficiency_class,
                selected_l3_cache_bytes: fallback.selected_l3_cache_bytes,
                smt_disabled: fallback.smt_disabled,
                has_smt: fallback.has_smt,
                strict_affinity_applied: false,
                strict_affinity_mask: None,
            };
        };

        CpuOptimizationResult {
            success: true,
            method: "processor-core-affinity".to_string(),
            reason: None,
            strategy: fallback.strategy,
            physical_core_count: fallback.physical_core_count,
            logical_processor_count: fallback.logical_processor_count,
            has_hybrid_efficiency: fallback.has_hybrid_efficiency,
            selected_efficiency_class: fallback.selected_efficiency_class,
            selected_l3_cache_bytes: fallback.selected_l3_cache_bytes,
            smt_disabled: fallback.smt_disabled,
            has_smt: fallback.has_smt,
            strict_affinity_applied: true,
            strict_affinity_mask: Some(mask),
        }
    }
}

fn format_logical_processors(mask: u64) -> String {
    let mut bits = Vec::new();
    for bit in 0..64u64 {
        if (mask & (1u64 << bit)) != 0 {
            bits.push(bit);
        }
    }
    if bits.is_empty() {
        return String::new();
    }

    let mut parts = Vec::new();
    let mut i = 0usize;
    while i < bits.len() {
        let start = bits[i];
        let mut end = start;
        while i + 1 < bits.len() && bits[i + 1] == end + 1 {
            i += 1;
            end = bits[i];
        }
        if end - start >= 2 {
            parts.push(format!("{start}-{end}"));
        } else if end > start {
            parts.push(start.to_string());
            parts.push(end.to_string());
        } else {
            parts.push(start.to_string());
        }
        i += 1;
    }
    parts.join(",")
}

fn format_l3_size(bytes: u32) -> String {
    if bytes >= 1024 * 1024 && bytes.is_multiple_of(1024 * 1024) {
        format!("{} MB L3", bytes / (1024 * 1024))
    } else if bytes >= 1024 {
        format!("{} KB L3", bytes / 1024)
    } else {
        format!("{bytes} B L3")
    }
}

pub fn summarize_cpu_core_optimization(result: &CpuOptimizationResult) -> String {
    if !result.success {
        return result
            .reason
            .clone()
            .unwrap_or_else(|| "CPU Core Optimization failed.".to_string());
    }

    let core_word = if result.physical_core_count == 1 {
        "core"
    } else {
        "cores"
    };
    let thread_word = if result.logical_processor_count == 1 {
        "thread"
    } else {
        "threads"
    };

    let method_text = if result.method.contains("cpu-sets") {
        if result.strict_affinity_applied {
            "CPU Sets + strict affinity"
        } else {
            "CPU Sets"
        }
    } else if result.method == "affinity" {
        "strict affinity"
    } else {
        "fallback affinity"
    };

    let affinity_text = match result.strict_affinity_mask {
        Some(mask) if mask != 0 => {
            format!(
                " Affinity mask 0x{mask:x} ({}).",
                format_logical_processors(mask)
            )
        }
        _ => String::new(),
    };

    let detail = match result.strategy {
        CpuOptimizationStrategy::HybridPerformanceCores => {
            let mut qualifiers = Vec::new();
            if result.logical_processor_count > result.physical_core_count {
                qualifiers.push(format!(
                    "{} {}",
                    result.logical_processor_count, thread_word
                ));
            }
            if result.selected_efficiency_class > 0 {
                qualifiers.push(format!("class {}", result.selected_efficiency_class));
            }
            if let Some(l3) = result.selected_l3_cache_bytes {
                qualifiers.push(format_l3_size(l3));
            }
            let qual_str = if qualifiers.is_empty() {
                String::new()
            } else {
                format!(" ({})", qualifiers.join(", "))
            };
            format!(
                "(Modern Hybrid): {} performance {}{} selected",
                result.physical_core_count, core_word, qual_str
            )
        }
        CpuOptimizationStrategy::PreferredCacheCcd => {
            let mut qualifiers = Vec::new();
            if result.logical_processor_count > result.physical_core_count {
                qualifiers.push(format!(
                    "{} {}",
                    result.logical_processor_count, thread_word
                ));
            }
            if let Some(l3) = result.selected_l3_cache_bytes {
                qualifiers.push(format_l3_size(l3));
            }
            let qual_str = if qualifiers.is_empty() {
                String::new()
            } else {
                format!(" ({})", qualifiers.join(", "))
            };
            format!(
                "(3D V-Cache CCD): {} {}{} selected",
                result.physical_core_count, core_word, qual_str
            )
        }
        CpuOptimizationStrategy::PreferredPerformanceCcd => {
            let mut qualifiers = Vec::new();
            if result.logical_processor_count > result.physical_core_count {
                qualifiers.push(format!(
                    "{} {}",
                    result.logical_processor_count, thread_word
                ));
            }
            if let Some(l3) = result.selected_l3_cache_bytes {
                qualifiers.push(format_l3_size(l3));
            }
            let qual_str = if qualifiers.is_empty() {
                String::new()
            } else {
                format!(" ({})", qualifiers.join(", "))
            };
            format!(
                "(Fastest CCD): {} {}{} selected",
                result.physical_core_count, core_word, qual_str
            )
        }
        CpuOptimizationStrategy::PhysicalCoresOnly => {
            if result.smt_disabled {
                format!(
                    "(Physical Cores / SMT Off): {} physical {} selected",
                    result.physical_core_count, core_word
                )
            } else {
                format!(
                    "(Physical Cores): all {} physical {} selected (no SMT or hybrid tiers detected)",
                    result.physical_core_count, core_word
                )
            }
        }
    };

    format!("CPU Core Optimization applied {detail} via {method_text}.{affinity_text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_set(
        id: u32,
        group: u16,
        core_index: u8,
        logical: u8,
        eff: u8,
        parked: bool,
        allocated: bool,
    ) -> CpuSetInfo {
        CpuSetInfo {
            id,
            group,
            logical_processor_index: logical,
            core_index,
            last_level_cache_index: 0,
            numa_node_index: 0,
            efficiency_class: eff,
            scheduling_class: 0,
            parked,
            allocated,
            allocated_to_target_process: false,
            real_time: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mk_set_full(
        id: u32,
        group: u16,
        core_index: u8,
        logical: u8,
        llc: u8,
        numa: u8,
        eff: u8,
        sched: u8,
        parked: bool,
    ) -> CpuSetInfo {
        CpuSetInfo {
            id,
            group,
            logical_processor_index: logical,
            core_index,
            last_level_cache_index: llc,
            numa_node_index: numa,
            efficiency_class: eff,
            scheduling_class: sched,
            parked,
            allocated: false,
            allocated_to_target_process: false,
            real_time: false,
        }
    }

    #[test]
    fn old_homogeneous_smt_cpu_selects_physical_cores_only() {
        // e.g. Intel i7-8700K / AMD Ryzen 7 7700 (homogeneous single-CCD with SMT + CPPC)
        let sel = select_cpu_sets_for_core_optimization(&[
            mk_set_full(256, 0, 0, 0, 0, 0, 0, 6, false),
            mk_set_full(257, 0, 0, 1, 0, 0, 0, 6, false),
            mk_set_full(258, 0, 2, 2, 0, 0, 0, 2, false),
            mk_set_full(259, 0, 2, 3, 0, 0, 0, 2, false),
            mk_set_full(260, 0, 4, 4, 0, 0, 0, 5, false),
            mk_set_full(261, 0, 4, 5, 0, 0, 0, 5, false),
            mk_set_full(262, 0, 6, 6, 0, 0, 0, 1, false),
            mk_set_full(263, 0, 6, 7, 0, 0, 0, 1, false),
        ]);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PhysicalCoresOnly);
        assert_eq!(sel.cpu_set_ids, vec![256, 258, 260, 262]);
        assert!(!sel.has_hybrid_efficiency);
        assert!(sel.smt_disabled);
        assert_eq!(sel.physical_core_count, 4);
        assert_eq!(sel.logical_processor_count, 4);
    }

    #[test]
    fn old_non_smt_cpu_keeps_all_physical_cores_and_reports_honestly() {
        // e.g. Intel i5-8400 / i5-9600K (6C/6T, no HT)
        let sets: Vec<CpuSetInfo> = (0..6u8)
            .map(|i| mk_set(100 + i as u32, 0, i, i, 0, false, false))
            .collect();
        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PhysicalCoresOnly);
        assert_eq!(sel.physical_core_count, 6);
        assert_eq!(sel.logical_processor_count, 6);
        assert!(!sel.has_smt);
        assert!(!sel.smt_disabled);
    }

    #[test]
    fn modern_intel_hybrid_selects_all_p_core_threads_only() {
        // e.g. Intel Core i5-13600K (6P/12T eff=1 + 8E/8T eff=0) — simplified 2P/4T + 2E/2T
        let sel = select_cpu_sets_for_core_optimization(&[
            mk_set(1, 0, 0, 0, 1, false, false),
            mk_set(2, 0, 0, 1, 1, false, false),
            mk_set(3, 0, 2, 2, 1, false, false),
            mk_set(4, 0, 2, 3, 1, false, false),
            mk_set(5, 0, 4, 4, 0, false, false),
            mk_set(6, 0, 5, 5, 0, false, false),
        ]);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.cpu_set_ids, vec![1, 2, 3, 4]);
        assert!(sel.has_hybrid_efficiency);
        assert_eq!(sel.selected_efficiency_class, 1);
        assert_eq!(sel.physical_core_count, 2);
        assert_eq!(sel.logical_processor_count, 4);
        assert!(!sel.smt_disabled);
        assert!(sel.has_smt);
    }

    #[test]
    fn modern_three_tier_meteor_lake_selects_top_p_cores_only() {
        // Intel Core Ultra (Meteor Lake): P-cores (eff=2, HT), E-cores (eff=1), LP-E (eff=0)
        let mut sets = Vec::new();
        for p in 0..6u8 {
            let lp = p * 2;
            sets.push(mk_set(100 + lp as u32, 0, lp, lp, 2, false, false));
            sets.push(mk_set(100 + lp as u32 + 1, 0, lp, lp + 1, 2, false, false));
        }
        for e in 0..8u8 {
            let lp = 12 + e;
            sets.push(mk_set(100 + lp as u32, 0, lp, lp, 1, false, false));
        }
        for lpe in 0..2u8 {
            let lp = 20 + lpe;
            sets.push(mk_set(100 + lp as u32, 0, lp, lp, 0, false, false));
        }

        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.selected_efficiency_class, 2);
        assert_eq!(sel.physical_core_count, 6);
        assert_eq!(sel.logical_processor_count, 12);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x0FFF
            })
        );
    }

    #[test]
    fn single_prime_core_tri_tier_expands_to_avoid_1_core_starvation() {
        // ARM big.LITTLE style: 1 Prime (eff=2) + 3 Big (eff=1) + 4 Little (eff=0)
        let sets = vec![
            mk_set(1, 0, 0, 0, 2, false, false),
            mk_set(2, 0, 1, 1, 1, false, false),
            mk_set(3, 0, 2, 2, 1, false, false),
            mk_set(4, 0, 3, 3, 1, false, false),
            mk_set(5, 0, 4, 4, 0, false, false),
            mk_set(6, 0, 5, 5, 0, false, false),
            mk_set(7, 0, 6, 6, 0, false, false),
            mk_set(8, 0, 7, 7, 0, false, false),
        ];
        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.cpu_set_ids, vec![1, 2, 3, 4]);
        assert_eq!(sel.physical_core_count, 4);
    }

    #[test]
    fn amd_dual_ccd_x3d_selects_96mb_vcache_ccd_even_when_ccd1_has_higher_sched_class() {
        // AMD Ryzen 9 7950X3D / 9950X3D:
        // CCD0 (LP 0..15): 8C/16T, 96 MB L3, lower boost SchedulingClass (0..7)
        // CCD1 (LP 16..31): 8C/16T, 32 MB L3, higher boost SchedulingClass (8..15)
        let mut sets = Vec::new();
        for core in 0..8u8 {
            let lp0 = core * 2;
            sets.push(mk_set_full(256 + lp0 as u32, 0, lp0, lp0, 0, 0, 0, core, false));
            sets.push(mk_set_full(
                257 + lp0 as u32,
                0,
                lp0,
                lp0 + 1,
                0,
                0,
                0,
                core,
                false,
            ));
        }
        for core in 0..8u8 {
            let lp0 = 16 + core * 2;
            sets.push(mk_set_full(
                256 + lp0 as u32,
                0,
                lp0,
                lp0,
                16,
                0,
                0,
                8 + core,
                true, // even if CCD1 is parked
            ));
            sets.push(mk_set_full(
                257 + lp0 as u32,
                0,
                lp0,
                lp0 + 1,
                16,
                0,
                0,
                8 + core,
                true,
            ));
        }

        let l3_caches = vec![
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 96 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x0000_FFFF,
                }],
            },
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 32 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0xFFFF_0000,
                }],
            },
        ];

        let sel = select_cpu_sets_for_core_optimization_with_cache(&sets, &l3_caches);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PreferredCacheCcd);
        assert_eq!(sel.physical_core_count, 8);
        assert_eq!(sel.logical_processor_count, 16);
        assert_eq!(sel.selected_l3_cache_bytes, Some(96 * 1024 * 1024));
        assert!(!sel.smt_disabled);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x0000_FFFF
            })
        );
    }

    #[test]
    fn amd_dual_ccd_non_x3d_selects_fastest_cppc_ccd() {
        // AMD Ryzen 9 7950X / 9950X:
        // CCD0 (LP 0..15): 8C/16T, 32 MB L3, lower Sched (1..8)
        // CCD1 (LP 16..31): 8C/16T, 32 MB L3, higher Sched (9..16) -> silicon lottery CCD1 faster
        let mut sets = Vec::new();
        for core in 0..8u8 {
            let lp0 = core * 2;
            sets.push(mk_set_full(256 + lp0 as u32, 0, lp0, lp0, 0, 0, 0, 1 + core, false));
            sets.push(mk_set_full(
                257 + lp0 as u32,
                0,
                lp0,
                lp0 + 1,
                0,
                0,
                0,
                1 + core,
                false,
            ));
        }
        for core in 0..8u8 {
            let lp0 = 16 + core * 2;
            sets.push(mk_set_full(
                256 + lp0 as u32,
                0,
                lp0,
                lp0,
                16,
                0,
                0,
                9 + core,
                false,
            ));
            sets.push(mk_set_full(
                257 + lp0 as u32,
                0,
                lp0,
                lp0 + 1,
                16,
                0,
                0,
                9 + core,
                false,
            ));
        }

        let l3_caches = vec![
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 32 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x0000_FFFF,
                }],
            },
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 32 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0xFFFF_0000,
                }],
            },
        ];

        let sel = select_cpu_sets_for_core_optimization_with_cache(&sets, &l3_caches);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PreferredPerformanceCcd);
        assert_eq!(sel.physical_core_count, 8);
        assert_eq!(sel.logical_processor_count, 16);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0xFFFF_0000
            })
        );
    }

    #[test]
    fn zen2_four_core_ccxs_do_not_starve_to_single_ccx() {
        // Older AMD Ryzen 7 3700X (2 CCX x 4C/8T = 8C/16T, 16 MB L3 each)
        let mut sets = Vec::new();
        for core in 0..8u8 {
            let lp0 = core * 2;
            let llc = if core < 4 { 0 } else { 8 };
            sets.push(mk_set_full(256 + lp0 as u32, 0, lp0, lp0, llc, 0, 0, core, false));
            sets.push(mk_set_full(
                257 + lp0 as u32,
                0,
                lp0,
                lp0 + 1,
                llc,
                0,
                0,
                core,
                false,
            ));
        }
        let l3_caches = vec![
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 16 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x00FF,
                }],
            },
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 16 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0xFF00,
                }],
            },
        ];

        let sel = select_cpu_sets_for_core_optimization_with_cache(&sets, &l3_caches);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PhysicalCoresOnly);
        assert_eq!(sel.physical_core_count, 8);
        assert_eq!(sel.logical_processor_count, 8);
        assert!(sel.smt_disabled);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x5555
            })
        );
    }

    #[test]
    fn parked_cores_are_never_dropped_on_balanced_power_plan() {
        // Simulates Windows Core Parking having parked 3 of 4 P-cores at game launch,
        // while 1 E-core happens to be unparked.
        let sel = select_cpu_sets_for_core_optimization(&[
            mk_set(1, 0, 0, 0, 1, false, false),
            mk_set(2, 0, 0, 1, 1, false, false),
            mk_set(3, 0, 2, 2, 1, true, false),
            mk_set(4, 0, 2, 3, 1, true, false),
            mk_set(5, 0, 4, 4, 1, true, false),
            mk_set(6, 0, 4, 5, 1, true, false),
            mk_set(7, 0, 6, 6, 1, true, false),
            mk_set(8, 0, 6, 7, 1, true, false),
            mk_set(9, 0, 8, 8, 0, false, false),
        ]);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.cpu_set_ids, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(sel.physical_core_count, 4);
        assert_eq!(sel.logical_processor_count, 8);
    }

    #[test]
    fn avoids_exclusively_allocated_logical_processor() {
        let sel = select_cpu_sets_for_core_optimization(&[
            mk_set(20, 0, 0, 0, 0, false, true),
            mk_set(21, 0, 0, 1, 0, false, false),
            mk_set(22, 0, 2, 2, 0, false, false),
            mk_set(23, 0, 2, 3, 0, false, false),
        ]);
        assert!(sel.success);
        assert_eq!(sel.cpu_set_ids, vec![21, 22]);
        assert_eq!(sel.filter_mode, "available");
    }

    #[test]
    fn keeps_processor_groups_distinct() {
        let sel = select_cpu_sets_for_core_optimization(&[
            mk_set(30, 0, 0, 0, 0, false, false),
            mk_set(31, 1, 0, 0, 0, false, false),
            mk_set(32, 1, 0, 1, 0, false, false),
            mk_set(33, 1, 2, 2, 0, false, false),
        ]);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::PhysicalCoresOnly);
        assert_eq!(sel.cpu_set_ids, vec![30, 31, 33]);
        assert_eq!(single_group_affinity_from_cpu_sets(&sel), None);
    }

    #[test]
    fn guards_against_synthetic_zero_core_index_in_vms() {
        // Hypothetical broken VM reporting core_index=0 for all 8 vCPUs
        let sets: Vec<CpuSetInfo> = (0..8u8)
            .map(|lp| mk_set(1 + lp as u32, 0, 0, lp, 0, false, false))
            .collect();
        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(sel.physical_core_count, 8);
        assert_eq!(sel.logical_processor_count, 8);
    }

    #[test]
    fn fallback_topology_smt_hybrid_and_x3d_cache() {
        // Old homogeneous SMT -> physical cores only (1 bit per core)
        let old = select_processor_cores_for_fallback(&[
            ProcessorCoreInfo { group: 0, mask: 0b0011, efficiency_class: 0, smt: true },
            ProcessorCoreInfo { group: 0, mask: 0b1100, efficiency_class: 0, smt: true },
        ]);
        assert!(old.success);
        assert_eq!(old.strategy, CpuOptimizationStrategy::PhysicalCoresOnly);
        assert!(old.smt_disabled);
        assert_eq!(old.groups, vec![GroupAffinityMask { group: 0, mask: 0b0101 }]);

        // Modern hybrid -> keeps ALL P-core threads (including SMT)
        let hybrid = select_processor_cores_for_fallback(&[
            ProcessorCoreInfo { group: 0, mask: 0b0011, efficiency_class: 1, smt: true },
            ProcessorCoreInfo { group: 0, mask: 0b1100, efficiency_class: 1, smt: true },
            ProcessorCoreInfo { group: 0, mask: 0b0001_0000, efficiency_class: 0, smt: false },
            ProcessorCoreInfo { group: 0, mask: 0b0010_0000, efficiency_class: 0, smt: false },
        ]);
        assert!(hybrid.success);
        assert_eq!(hybrid.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert!(hybrid.has_hybrid_efficiency);
        assert!(!hybrid.smt_disabled);
        assert_eq!(hybrid.physical_core_count, 2);
        assert_eq!(hybrid.logical_processor_count, 4);
        assert_eq!(
            hybrid.groups,
            vec![GroupAffinityMask { group: 0, mask: 0b1111 }]
        );

        // Modern AMD X3D fallback via RelationCache
        let x3d_cores: Vec<ProcessorCoreInfo> = (0..12u64)
            .map(|c| ProcessorCoreInfo {
                group: 0,
                mask: 0b11u64 << (c * 2),
                efficiency_class: 0,
                smt: true,
            })
            .collect();
        let x3d_caches = vec![
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 96 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x0000_0FFF,
                }],
            },
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 32 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x00FF_F000,
                }],
            },
        ];
        let x3d = select_processor_cores_for_fallback_with_cache(&x3d_cores, &x3d_caches);
        assert!(x3d.success);
        assert_eq!(x3d.strategy, CpuOptimizationStrategy::PreferredCacheCcd);
        assert_eq!(x3d.physical_core_count, 6);
        assert_eq!(x3d.logical_processor_count, 12);
        assert_eq!(
            x3d.groups,
            vec![GroupAffinityMask {
                group: 0,
                mask: 0x0000_0FFF
            }]
        );
    }

    #[test]
    fn parses_cpu_set_and_cache_binary_buffers_accurately() {
        // Build a synthetic 32-byte SYSTEM_CPU_SET_INFORMATION record
        let mut buf = vec![0u8; 32];
        buf[0..4].copy_from_slice(&32u32.to_le_bytes()); // Size
        buf[4..8].copy_from_slice(&0u32.to_le_bytes()); // Type = CpuSetInformation
        buf[8..12].copy_from_slice(&260u32.to_le_bytes()); // Id
        buf[12..14].copy_from_slice(&0u16.to_le_bytes()); // Group
        buf[14] = 4; // LogicalProcessorIndex
        buf[15] = 4; // CoreIndex
        buf[16] = 0; // LastLevelCacheIndex
        buf[17] = 0; // NumaNodeIndex
        buf[18] = 1; // EfficiencyClass
        buf[19] = 0x01; // Parked
        buf[20] = 7; // SchedulingClass

        let parsed = parse_cpu_set_buffer(&buf);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, 260);
        assert_eq!(parsed[0].logical_processor_index, 4);
        assert_eq!(parsed[0].core_index, 4);
        assert_eq!(parsed[0].efficiency_class, 1);
        assert_eq!(parsed[0].scheduling_class, 7);
        assert!(parsed[0].parked);

        // Build a synthetic x64 RelationCache L3 record (56 bytes: 40 header + 16 GROUP_AFFINITY)
        // with GroupCount = 0 (legacy Windows convention meaning 1 GroupMask)
        let mut cbuf = vec![0u8; 56];
        cbuf[0..4].copy_from_slice(&RELATION_CACHE_VAL.to_le_bytes());
        cbuf[4..8].copy_from_slice(&56u32.to_le_bytes());
        cbuf[8] = 3; // Level = L3
        cbuf[12..16].copy_from_slice(&(96u32 * 1024 * 1024).to_le_bytes()); // 96 MB
        cbuf[16..20].copy_from_slice(&CACHE_TYPE_UNIFIED.to_le_bytes());
        cbuf[38..40].copy_from_slice(&0u16.to_le_bytes()); // GroupCount = 0 -> 1 entry
        cbuf[40..48].copy_from_slice(&0xFFFFu64.to_le_bytes()); // Mask
        cbuf[48..50].copy_from_slice(&0u16.to_le_bytes()); // Group

        let caches = parse_cache_buffer_with_ptr_size(&cbuf, 8);
        assert_eq!(caches.len(), 1);
        assert_eq!(caches[0].level, 3);
        assert_eq!(caches[0].cache_size_bytes, 96 * 1024 * 1024);
        assert_eq!(
            caches[0].groups,
            vec![GroupAffinityMask {
                group: 0,
                mask: 0xFFFF
            }]
        );
    }

    #[test]
    fn formats_logical_processor_ranges_and_summaries_cleanly() {
        assert_eq!(format_logical_processors(0x5555), "0,2,4,6,8,10,12,14");
        assert_eq!(format_logical_processors(0xFFFF), "0-15");
        assert_eq!(format_logical_processors(0xFFFF_0000), "16-31");
        assert_eq!(format_logical_processors(0b11011), "0,1,3,4");

        let hybrid_res = CpuOptimizationResult {
            success: true,
            method: "cpu-sets+affinity".into(),
            reason: None,
            strategy: CpuOptimizationStrategy::HybridPerformanceCores,
            physical_core_count: 8,
            logical_processor_count: 16,
            has_hybrid_efficiency: true,
            selected_efficiency_class: 1,
            selected_l3_cache_bytes: None,
            smt_disabled: false,
            has_smt: true,
            strict_affinity_applied: true,
            strict_affinity_mask: Some(0xFFFF),
        };
        let s = summarize_cpu_core_optimization(&hybrid_res);
        assert!(s.contains("Modern Hybrid"));
        assert!(s.contains("8 performance cores (16 threads, class 1)"));
        assert!(s.contains("0xffff (0-15)"));

        let legacy_res = CpuOptimizationResult {
            success: true,
            method: "cpu-sets+affinity".into(),
            reason: None,
            strategy: CpuOptimizationStrategy::PhysicalCoresOnly,
            physical_core_count: 8,
            logical_processor_count: 8,
            has_hybrid_efficiency: false,
            selected_efficiency_class: 0,
            selected_l3_cache_bytes: None,
            smt_disabled: true,
            has_smt: true,
            strict_affinity_applied: true,
            strict_affinity_mask: Some(0x5555),
        };
        let s2 = summarize_cpu_core_optimization(&legacy_res);
        assert!(s2.contains("Physical Cores / SMT Off"));
        assert!(s2.contains("8 physical cores"));
        assert!(s2.contains("0x5555 (0,2,4,6,8,10,12,14)"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_abi_offsets_and_live_host_detection_are_valid() {
        use windows_sys::Win32::System::SystemInformation::{
            CACHE_RELATIONSHIP, GROUP_AFFINITY, PROCESSOR_RELATIONSHIP, SYSTEM_CPU_SET_INFORMATION,
            SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
        };

        // Verify exact Windows C ABI offsets used by our binary parsers
        assert_eq!(std::mem::offset_of!(SYSTEM_CPU_SET_INFORMATION, Size), 0);
        assert_eq!(std::mem::offset_of!(SYSTEM_CPU_SET_INFORMATION, Type), 4);
        assert_eq!(
            std::mem::offset_of!(SYSTEM_CPU_SET_INFORMATION, Anonymous),
            8
        );
        assert_eq!(
            std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Relationship),
            0
        );
        assert_eq!(
            std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Size),
            4
        );
        assert_eq!(
            std::mem::offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous),
            8
        );
        assert_eq!(std::mem::offset_of!(PROCESSOR_RELATIONSHIP, Flags), 0);
        assert_eq!(
            std::mem::offset_of!(PROCESSOR_RELATIONSHIP, EfficiencyClass),
            1
        );
        assert_eq!(std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupCount), 22);
        assert_eq!(std::mem::offset_of!(PROCESSOR_RELATIONSHIP, GroupMask), 24);
        assert_eq!(std::mem::offset_of!(CACHE_RELATIONSHIP, Level), 0);
        assert_eq!(std::mem::offset_of!(CACHE_RELATIONSHIP, CacheSize), 4);
        assert_eq!(std::mem::offset_of!(CACHE_RELATIONSHIP, Type), 8);
        assert_eq!(std::mem::offset_of!(CACHE_RELATIONSHIP, GroupCount), 30);
        assert_eq!(std::mem::offset_of!(CACHE_RELATIONSHIP, Anonymous), 32);
        assert_eq!(
            std::mem::size_of::<GROUP_AFFINITY>(),
            std::mem::size_of::<usize>() + 8
        );

        // Verify live host topology queries parse cleanly and produce a valid plan
        let plan = detect_system_cpu_optimization_plan();
        assert!(plan.success, "Live host CPU plan failed: {:?}", plan.reason);
        assert!(plan.physical_core_count >= 1);
        assert!(plan.logical_processor_count >= plan.physical_core_count);
        assert_eq!(plan.cpu_set_ids.len(), plan.logical_processor_count);
    }

    #[test]
    fn amd_strix_point_hybrid_selects_zen5_p_cores_only() {
        // AMD Ryzen AI 9 HX 370: 4 Zen 5 (8T, eff=1) + 8 Zen 5c (16T, eff=0)
        let mut sets = Vec::new();
        for c in 0..4u8 {
            let lp = c * 2;
            sets.push(mk_set(1 + lp as u32, 0, lp, lp, 1, false, false));
            sets.push(mk_set(2 + lp as u32, 0, lp, lp + 1, 1, false, false));
        }
        for c in 0..8u8 {
            let lp = 8 + c * 2;
            sets.push(mk_set(1 + lp as u32, 0, lp, lp, 0, false, false));
            sets.push(mk_set(2 + lp as u32, 0, lp, lp + 1, 0, false, false));
        }

        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.physical_core_count, 4);
        assert_eq!(sel.logical_processor_count, 8);
        assert!(!sel.smt_disabled);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x00FF
            })
        );
    }

    #[test]
    fn intel_arrow_lake_no_ht_p_cores_and_win10_zero_eff_asymmetric_smt_hybrid() {
        // 1. Intel Core Ultra 9 285K (Arrow Lake): 8 P-cores no-HT (eff=1) + 16 E-cores (eff=0)
        let mut arrow = Vec::new();
        for lp in 0..8u8 {
            arrow.push(mk_set(10 + lp as u32, 0, lp, lp, 1, false, false));
        }
        for lp in 8..24u8 {
            arrow.push(mk_set(10 + lp as u32, 0, lp, lp, 0, false, false));
        }
        let sel_arrow = select_cpu_sets_for_core_optimization(&arrow);
        assert!(sel_arrow.success);
        assert_eq!(
            sel_arrow.strategy,
            CpuOptimizationStrategy::HybridPerformanceCores
        );
        assert_eq!(sel_arrow.physical_core_count, 8);
        assert_eq!(sel_arrow.logical_processor_count, 8);
        assert!(!sel_arrow.has_smt);

        // 2. Older Windows 10 / VM reporting EfficiencyClass=0 on Intel 13600K (6P/12T + 8E/8T)
        let mut win10_hybrid = Vec::new();
        for p in 0..6u8 {
            let lp = p * 2;
            win10_hybrid.push(mk_set_full(1 + lp as u32, 0, lp, lp, 0, 0, 0, 10, false));
            win10_hybrid.push(mk_set_full(
                2 + lp as u32,
                0,
                lp,
                lp + 1,
                0,
                0,
                0,
                10,
                false,
            ));
        }
        for e in 0..8u8 {
            let lp = 12 + e;
            win10_hybrid.push(mk_set_full(1 + lp as u32, 0, lp, lp, 0, 0, 0, 2, false));
        }
        let sel_win10 = select_cpu_sets_for_core_optimization(&win10_hybrid);
        assert!(sel_win10.success);
        assert_eq!(
            sel_win10.strategy,
            CpuOptimizationStrategy::HybridPerformanceCores
        );
        assert_eq!(sel_win10.physical_core_count, 6);
        assert_eq!(sel_win10.logical_processor_count, 12);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel_win10),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x0FFF
            })
        );
    }

    #[test]
    fn multi_group_threadripper_selects_fastest_ccd_in_group_1_cleanly() {
        // 2 Groups x 2 CCDs x 8C/16T = 32C/64T across 2 processor groups, fastest CCD in Group 1
        let mut sets = Vec::new();
        let mut id = 1000u32;
        for group in 0..2u16 {
            for ccd in 0..2u8 {
                let llc = ccd * 16;
                let base_sched = if group == 1 && ccd == 1 { 20 } else { 5 };
                for core in 0..8u8 {
                    let lp0 = llc + core * 2;
                    sets.push(mk_set_full(
                        id,
                        group,
                        lp0,
                        lp0,
                        llc,
                        group as u8,
                        0,
                        base_sched,
                        false,
                    ));
                    id += 1;
                    sets.push(mk_set_full(
                        id,
                        group,
                        lp0,
                        lp0 + 1,
                        llc,
                        group as u8,
                        0,
                        base_sched,
                        false,
                    ));
                    id += 1;
                }
            }
        }

        let sel = select_cpu_sets_for_core_optimization(&sets);
        assert!(sel.success);
        assert_eq!(
            sel.strategy,
            CpuOptimizationStrategy::PreferredPerformanceCcd
        );
        assert_eq!(sel.physical_core_count, 8);
        assert_eq!(sel.logical_processor_count, 16);
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 1,
                mask: 0xFFFF_0000
            })
        );
    }

    #[test]
    fn hybrid_all_p_cores_flagged_realtime_falls_back_to_p_cores_not_e_cores() {
        let mut p0 = mk_set(1, 0, 0, 0, 1, false, false);
        p0.real_time = true;
        let mut p1 = mk_set(2, 0, 0, 1, 1, false, false);
        p1.real_time = true;
        let mut p2 = mk_set(3, 0, 2, 2, 1, false, false);
        p2.real_time = true;
        let mut p3 = mk_set(4, 0, 2, 3, 1, false, false);
        p3.real_time = true;
        let e0 = mk_set(5, 0, 4, 4, 0, false, false);
        let e1 = mk_set(6, 0, 5, 5, 0, false, false);

        let sel = select_cpu_sets_for_core_optimization(&[p0, p1, p2, p3, e0, e1]);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.cpu_set_ids, vec![1, 2, 3, 4]);
        assert_eq!(sel.filter_mode, "all");
    }

    #[test]
    fn future_hybrid_plus_asymmetric_vcache_narrows_to_vcache_p_cores() {
        // 4 P-cores (8T, eff=1, 96 MB L3) + 4 P-cores (8T, eff=1, 32 MB L3) + 8 E-cores (eff=0)
        let mut sets = Vec::new();
        for c in 0..8u8 {
            let lp = c * 2;
            let llc = if c < 4 { 0 } else { 8 };
            sets.push(mk_set_full(1 + lp as u32, 0, lp, lp, llc, 0, 1, 5, false));
            sets.push(mk_set_full(
                2 + lp as u32,
                0,
                lp,
                lp + 1,
                llc,
                0,
                1,
                5,
                false,
            ));
        }
        for e in 0..8u8 {
            let lp = 16 + e;
            sets.push(mk_set_full(1 + lp as u32, 0, lp, lp, 16, 0, 0, 1, false));
        }
        let l3_caches = vec![
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 96 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0x00FF,
                }],
            },
            CacheDomainInfo {
                level: 3,
                cache_size_bytes: 32 * 1024 * 1024,
                groups: vec![GroupAffinityMask {
                    group: 0,
                    mask: 0xFF00,
                }],
            },
        ];

        let sel = select_cpu_sets_for_core_optimization_with_cache(&sets, &l3_caches);
        assert!(sel.success);
        assert_eq!(sel.strategy, CpuOptimizationStrategy::HybridPerformanceCores);
        assert_eq!(sel.physical_core_count, 4);
        assert_eq!(sel.logical_processor_count, 8);
        assert_eq!(sel.selected_l3_cache_bytes, Some(96 * 1024 * 1024));
        assert_eq!(
            single_group_affinity_from_cpu_sets(&sel),
            Some(GroupAffinityMask {
                group: 0,
                mask: 0x00FF
            })
        );
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_child_process_receives_exact_affinity_and_cpu_sets() {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let mut child = Command::new("cmd.exe")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("failed to spawn dummy cmd.exe child");

        let pid = child.id();
        let res = apply_cpu_core_optimization(pid);
        let summary = summarize_cpu_core_optimization(&res);

        // Verify kernel actually enforced our affinity mask on the child process
        let mut observed_mask: usize = 0;
        let mut sys_mask: usize = 0;
        let queried = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                let q = GetProcessAffinityMask(h, &mut observed_mask, &mut sys_mask) != 0;
                CloseHandle(h);
                q
            } else {
                false
            }
        };

        let _ = child.kill();
        let _ = child.wait();

        assert!(res.success, "apply_cpu_core_optimization failed: {summary}");
        assert!(
            res.method.contains("cpu-sets"),
            "Expected Windows CPU Sets to be applied, got method='{}' ({summary})",
            res.method
        );
        assert!(
            res.strict_affinity_applied,
            "Expected strict affinity to be applied on single-group host ({summary})"
        );
        assert!(queried, "Failed to query child process affinity mask");
        assert_eq!(
            Some(observed_mask as u64),
            res.strict_affinity_mask,
            "Kernel affinity mask did not match reported mask ({summary})"
        );
        println!("LIVE VERIFICATION SUMMARY: {summary}");
    }
}
