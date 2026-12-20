# <img src="assets/icon.png" alt="Game Optima" width="36" height="36" align="absmiddle" /> Game Optima

[![Downloads](https://img.shields.io/github/downloads/Merserk/Game-Optima/total.svg?style=flat-square&label=Downloads)](https://github.com/Merserk/Game-Optima/releases) ![Platform](https://img.shields.io/badge/Platform-Windows-0078D4?style=flat-square&logo=windows11&logoColor=white) [![Patreon](https://img.shields.io/badge/Patreon-Merserk-FF424D?style=flat-square&logo=patreon&logoColor=white)](https://www.patreon.com/Merserk)

**Game Optima** is a free, open-source Windows desktop application that brings all of your PC games into a single hub for smoother, more responsive gameplay. It automatically finds installed games across major launchers and local drives, applies per-game one-click boosts - including **RAM Optimization**, **CPU Core Optimization**, **High CPU / GPU / I/O Priority**, and the built-in **Game Optima Performance Plan** - and updates key graphics components such as **DirectX 12**, **DLSS**, **FSR**, and **XeSS** directly from official sources. Once your game starts, Game Optima stays out of the way in the background and automatically restores your power settings when you finish playing.

<img width="1920" height="1440" alt="Game Optima" src="docs/screenshot.png" />

## Installation

1. Download the [latest Game Optima release](https://github.com/Merserk/Game-Optima/releases/latest).
2. Run `Game Optima.exe`.

## Main features

Each game in your library stores its own **Launch Options** profile. Enable only the optimizations you want per title and click **Optimize & Launch Game** (or double-click any game in the sidebar) to apply them automatically before and during launch.

| Feature | Details |
| --- | --- |
| **RAM Optimization** | Gaming-focused pre-launch memory pipeline: selectively trims heavy background apps and launcher webhelpers (`>= 8 MiB` working set) while protecting critical OS, display (`dwm.exe`), audio (`audiodg.exe`), GPU driver, anti-cheat, and core launcher processes; flushes the system file cache; runs adaptive system-wide trimming only under severe memory pressure; drains modified pages with dynamic writeback settling; and purges stale standby lists into immediately usable Free/Zeroed RAM. |
| **CPU Core Optimization** | Automatically adapts to your processor topology via Windows CPU Sets and L3 cache descriptors. Targets **P-cores** on hybrid CPUs (Intel P/E/LP-E, AMD Zen + Zen c), pins to the **3D V-Cache CCD** on asymmetric multi-CCD Ryzen X3D processors, isolates the **fastest CPPC-ranked CCD** on symmetric multi-CCD high-core CPUs (6+ cores per CCD) to eliminate cross-CCD latency, and restricts homogeneous single-tier CPUs to **physical cores only** (SMT / Hyper-Threading off) to reduce sibling-thread contention. |
| **High CPU Priority** | Elevates the game process to `HIGH_PRIORITY_CLASS` and disables Windows 11 EcoQoS execution-speed and timer-resolution power throttling so the OS scheduler keeps game threads ahead of background tasks. |
| **High GPU Priority** | Raises the game process's GPU scheduling priority class through the Windows WDDM DirectX Graphics Kernel (`D3DKMTSetProcessSchedulingPriorityClass`), automatically deferring and retrying cleanly until the game initializes its graphics device. |
| **High I/O Priority** | Elevates storage I/O scheduling priority (`ProcessIoPriority` → High) and enforces full normal memory page priority (`MEMORY_PRIORITY_NORMAL`) so SSD and NVMe asset streaming stays ahead of background disk activity. |
| **Game Optima Performance Plan** | Temporarily activates the embedded low-latency **Game Optima Performance Plan** (15 ms policy checks, 5 ms autonomous CPU window, zero latency-hint EPP, 100% unparked cores, 0% minimum CPU state so idle cores rest, boost enabled, PCIe ASPM and USB selective suspend off, 0 ms NVMe latency tolerance) alongside Windows **Best Performance** power mode, then automatically restores your previous power scheme and mode on game exit - with multi-game reference counting, crash/reboot recovery, and a 0%-CPU headless kernel-wait helper when Game Optima closes early. |
| **Update Game Packages (Advanced)** | Scans any installed game or custom directory for 22 official x64 rendering and upscaling DLLs, compares local versions and hashes against official upstream vendor releases, automatically saves `.bak` backups before replacement, and provides one-click **Rollback to Backup**. |

### Workflow and library

- **Two-phase library loading:** loads your cached library immediately on startup and performs an incremental per-drive background scan using native NTFS Master File Table (MFT) indexing with 3-pass deduplication and source-precedence merging.
- **High-resolution icons:** extracts full-resolution (up to 256×256) square icons directly from Windows PE `.exe`/`.dll` resources, multi-resolution `.ico` files, and AppX package tiles.
- **Library controls:** live search by title, launcher, or App ID; source filter dropdown; right-click context menu (**Optimize & Launch Game** / **Exit Game**, **Hide Game** / **Unhide Game**, **Remove Manual Game**); **+ Add Game** dialog for standalone executables with automatic name inference and missing-executable alerts.
- **Live game state:** tracks active game processes and switches the primary action button to **Exit Game** while the selected title is running.
- **Statistics:** records **Total Launches**, **Total RAM Freed**, and a ranked **Top Games** breakdown, with a confirmation-guarded **Reset All Statistics** action.
- **Session logs:** writes timestamped logs for every optimization pass, launch step, power-plan transition, and package update.
- **Minimal footprint:** compiled to a single standalone native binary with zero Electron/Chromium runtime overhead, automatic working-set trimming when unfocused, and waker-driven event channels with zero CPU wakeups while idle.

## Supported launchers

Game Optima automatically discovers installed PC games across the following sources and merges duplicates cleanly:

| Source | Discovery method |
| --- | --- |
| **Steam** | Library folders, `.acf` manifests, and `steam://rungameid/` launch URIs |
| **Epic Games Launcher** | Official Launcher installed manifests |
| **Riot Games** | `RiotClientInstalls` and product YAML metadata with direct live/PBE launch arguments |
| **EA App** | Windows uninstall registry and publisher heuristics |
| **GOG GALAXY** | Windows uninstall registry and GOG install metadata |
| **Battle.net** | Blizzard installation registry and executable detection |
| **Ubisoft Connect** | Ubisoft Launcher registry entries and install paths |
| **Xbox** | Fast NTFS MFT `AppxManifest.xml` indexing and deterministic Package Family Name (PFN) launch resolution |
| **Others** | Windows Uninstall Registry fallback with game-scoring heuristics that filter out redistributables and tools |
| **Manual** | Any local game `.exe` added directly through **+ Add Game** |

## Supported game packages

The **Advanced** tab scans for 22 official 64-bit (`x64`) DLLs across four hardware and platform vendors, verifying PE architecture (skipping 32-bit `x86` binaries) and downloading exclusively from official upstream repositories with zero GitHub REST API rate-limit usage:

| Vendor | Supported DLLs | Official source |
| --- | --- | --- |
| **Microsoft** | `D3D12Core.dll`, `dstorage.dll`, `dstoragecore.dll`, `dxcompiler.dll`, `dxil.dll` | Official NuGet packages (`Microsoft.Direct3D.D3D12`, `Microsoft.Direct3D.DirectStorage`) and `microsoft/DirectXShaderCompiler` GitHub Releases |
| **NVIDIA** | `nvngx_dlss.dll`, `nvngx_dlssd.dll`, `nvngx_dlssg.dll` | Official `NVIDIA/DLSS` repository (`lib/Windows_x86_64/rel`) |
| **AMD** | `amd_fidelityfx_loader_dx12.dll`, `amd_fidelityfx_upscaler_dx12.dll`, `amd_fidelityfx_framegeneration_dx12.dll`, `amd_fidelityfx_radiancecache_dx12.dll`, `amd_fidelityfx_denoiser_dx12.dll`, `amd_fidelityfx_loader_vk.dll`, `amd_fidelityfx_upscaler_vk.dll`, `amd_fidelityfx_framegeneration_vk.dll`, `amd_fidelityfx_dx12.dll`, `amd_fidelityfx_vk.dll` | Official `GPUOpen-LibrariesAndSDKs/FidelityFX-SDK` repository (`Kits/FidelityFX/signedbin` for SDK v2.x / FSR 4 & 3.1.6+, and latest `v1.*` `PrebuiltSignedDLL` for legacy SDK v1.x) |
| **Intel** | `libxess.dll`, `libxess_fg.dll`, `libxess_dx11.dll`, `libxell.dll` | Official `intel/xess` repository (`bin`) |

Original files are automatically copied to `*.dll.bak` prior to any update so you can safely revert with **Rollback to Backup**.

## Requirements

- **Windows:** 64-bit Windows 10 or Windows 11.
- **Administrator privileges:** Required at launch (requested via the embedded UAC manifest) for kernel memory list flushing, process/GPU/I/O priority controls, power-plan management, and NTFS MFT scanning.
- **Graphics:** Direct3D 11-compatible GPU for the GPUI desktop interface.
- **Internet connection:** Required only when checking for or downloading DLL updates in **Advanced**; all library scanning and launch optimizations run completely offline.

## Settings

**Settings** provides immediate interface **Language** switching, **Close program after launching a game**, **Do not scan for new games on startup** (which displays a manual `↻` scan button next to **Installed Games**), and **Show hidden games**. On first launch, Game Optima automatically selects a matching language from your Windows locale preferences.

Configuration (`gameoptima_config.json`), library cache (`gameoptima_cache.json`), package metadata cache (`package_metadata_cache.json`), power-plan recovery state (`power_plan_state.json`), and per-session logs (`Logs/`) are stored under `%APPDATA%\gameoptima\`. Updating or replacing `Game Optima.exe` preserves all per-game profiles and statistics.

## Supported languages

The interface supports the following languages, with language changes applied immediately:

- English (US)
- &lrm;العربية
- Deutsch
- Español
- Français
- हिन्दी
- 日本語
- 한국어
- Polski
- Українська
- 中文 (简体)
- 中文 (繁體)

## Building from source

Game Optima is fully open source and builds from a single Cargo workspace on Windows.

### Prerequisites

- 64-bit Windows 10 or Windows 11
- [Rust toolchain](https://rustup.rs/) (MSVC target, Edition 2024 support)
- Visual Studio C++ Build Tools (and Windows 10/11 SDK for `mt.exe` manifest embedding)

### Build commands

```powershell
git clone https://github.com/Merserk/Game-Optima.git
cd Game-Optima

# Run unit and integration tests
cargo test

# Build optimized release binary (target\release\game-optima.exe)
cargo build --release
```

To package the standalone `Game Optima.exe` with the embedded `requireAdministrator` manifest (`assets/GameOptima.manifest`) via Windows SDK `mt.exe`, run:

```powershell
.\build.bat
```

## License and third-party notices

Game Optima is free and open-source software distributed under the **GNU General Public License v3.0 (GPL-3.0)**. You are free to inspect, use, modify, and redistribute the source code and binaries under the terms of the GPL-3.0. See [LICENSE](LICENSE) for the complete license text.

Third-party libraries and embedded fonts included in this project remain subject to their respective open-source licenses (Apache-2.0, MIT, ISC, and SIL Open Font License 1.1). See [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) for details.

Game Optima is independent open-source software and is not affiliated with, sponsored by, or endorsed by Microsoft, NVIDIA, AMD, Intel, Valve, Epic Games, Riot Games, Electronic Arts, GOG, Blizzard Entertainment, or Ubisoft. All product names, logos, and trademarks are the property of their respective owners.
