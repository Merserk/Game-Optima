use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageVendor {
    Microsoft,
    Nvidia,
    Amd,
    Intel,
}

impl PackageVendor {
    pub fn title(&self) -> &'static str {
        match self {
            PackageVendor::Microsoft => "Microsoft",
            PackageVendor::Nvidia => "NVIDIA",
            PackageVendor::Amd => "AMD",
            PackageVendor::Intel => "Intel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitRefSpec {
    /// Track a branch directly (e.g. `"main"` -> `refs/heads/main`).
    Branch(&'static str),
    /// Automatically resolve the highest numeric semver tag matching `prefix`
    /// (e.g. `"v1."` -> `v1.1.4`), falling back to `fallback` if offline.
    LatestTagPrefix {
        prefix: &'static str,
        fallback: &'static str,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageSourceSpec {
    /// Official NuGet flat-container package (zero GitHub API usage).
    NuGet {
        package_id: &'static str,
        path_in_zip: &'static str,
    },
    /// Official GitHub repository directory containing signed x64 DLLs.
    /// Resolved via Git Smart HTTP v2 (`ls-refs` + `filter=blob:none`) and
    /// downloaded from `raw.githubusercontent.com` (zero `api.github.com` quota).
    GitHubRepo {
        repo: &'static str,
        git_ref: GitRefSpec,
        directory_path: &'static str,
    },
    /// Official GitHub Release ZIP archive (resolved via `/releases/latest`
    /// redirect + `/releases/expanded_assets/{tag}` — zero `api.github.com` quota).
    GitHubReleaseZip {
        repo: &'static str,
        asset_prefix: &'static str,
        asset_suffix: &'static str,
        path_in_zip: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct PackageFileSpec {
    /// Lowercase key used in scan/update/rollback maps (e.g. "d3d12core.dll")
    pub key: &'static str,
    /// Display name shown in the Packages UI (e.g. "D3D12Core.dll")
    pub display_name: &'static str,
    pub vendor: PackageVendor,
    pub source: PackageSourceSpec,
}

pub const PACKAGE_SPECS: &[PackageFileSpec] = &[
    // ── Microsoft (Agility SDK, DirectStorage, DirectX Shader Compiler) ─────
    PackageFileSpec {
        key: "d3d12core.dll",
        display_name: "D3D12Core.dll",
        vendor: PackageVendor::Microsoft,
        source: PackageSourceSpec::NuGet {
            package_id: "Microsoft.Direct3D.D3D12",
            path_in_zip: "build/native/bin/x64/D3D12Core.dll",
        },
    },
    PackageFileSpec {
        key: "dstorage.dll",
        display_name: "dstorage.dll",
        vendor: PackageVendor::Microsoft,
        source: PackageSourceSpec::NuGet {
            package_id: "Microsoft.Direct3D.DirectStorage",
            path_in_zip: "native/bin/x64/dstorage.dll",
        },
    },
    PackageFileSpec {
        key: "dstoragecore.dll",
        display_name: "dstoragecore.dll",
        vendor: PackageVendor::Microsoft,
        source: PackageSourceSpec::NuGet {
            package_id: "Microsoft.Direct3D.DirectStorage",
            path_in_zip: "native/bin/x64/dstoragecore.dll",
        },
    },
    PackageFileSpec {
        key: "dxcompiler.dll",
        display_name: "dxcompiler.dll",
        vendor: PackageVendor::Microsoft,
        source: PackageSourceSpec::GitHubReleaseZip {
            repo: "microsoft/DirectXShaderCompiler",
            asset_prefix: "dxc_",
            asset_suffix: ".zip",
            path_in_zip: "bin/x64/dxcompiler.dll",
        },
    },
    PackageFileSpec {
        key: "dxil.dll",
        display_name: "dxil.dll",
        vendor: PackageVendor::Microsoft,
        source: PackageSourceSpec::GitHubReleaseZip {
            repo: "microsoft/DirectXShaderCompiler",
            asset_prefix: "dxc_",
            asset_suffix: ".zip",
            path_in_zip: "bin/x64/dxil.dll",
        },
    },
    // ── NVIDIA (Official DLSS SDK: Super Resolution, Ray Reconstruction, FG) ─
    PackageFileSpec {
        key: "nvngx_dlss.dll",
        display_name: "nvngx_dlss.dll",
        vendor: PackageVendor::Nvidia,
        source: PackageSourceSpec::GitHubRepo {
            repo: "NVIDIA/DLSS",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "lib/Windows_x86_64/rel",
        },
    },
    PackageFileSpec {
        key: "nvngx_dlssd.dll",
        display_name: "nvngx_dlssd.dll",
        vendor: PackageVendor::Nvidia,
        source: PackageSourceSpec::GitHubRepo {
            repo: "NVIDIA/DLSS",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "lib/Windows_x86_64/rel",
        },
    },
    PackageFileSpec {
        key: "nvngx_dlssg.dll",
        display_name: "nvngx_dlssg.dll",
        vendor: PackageVendor::Nvidia,
        source: PackageSourceSpec::GitHubRepo {
            repo: "NVIDIA/DLSS",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "lib/Windows_x86_64/rel",
        },
    },
    // ── AMD — Modern FidelityFX / FSR SDK v2.x (FSR 4 + FSR 3.1.6+, DX12 & VK)
    PackageFileSpec {
        key: "amd_fidelityfx_loader_dx12.dll",
        display_name: "amd_fidelityfx_loader_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_upscaler_dx12.dll",
        display_name: "amd_fidelityfx_upscaler_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_framegeneration_dx12.dll",
        display_name: "amd_fidelityfx_framegeneration_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_radiancecache_dx12.dll",
        display_name: "amd_fidelityfx_radiancecache_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_denoiser_dx12.dll",
        display_name: "amd_fidelityfx_denoiser_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_loader_vk.dll",
        display_name: "amd_fidelityfx_loader_vk.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_upscaler_vk.dll",
        display_name: "amd_fidelityfx_upscaler_vk.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_framegeneration_vk.dll",
        display_name: "amd_fidelityfx_framegeneration_vk.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "Kits/FidelityFX/signedbin",
        },
    },
    // ── AMD — Legacy FidelityFX SDK v1.x (FSR 3.1.4 Monolithic Signed DLLs) ─
    PackageFileSpec {
        key: "amd_fidelityfx_dx12.dll",
        display_name: "amd_fidelityfx_dx12.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::LatestTagPrefix {
                prefix: "v1.",
                fallback: "v1.1.4",
            },
            directory_path: "PrebuiltSignedDLL",
        },
    },
    PackageFileSpec {
        key: "amd_fidelityfx_vk.dll",
        display_name: "amd_fidelityfx_vk.dll",
        vendor: PackageVendor::Amd,
        source: PackageSourceSpec::GitHubRepo {
            repo: "GPUOpen-LibrariesAndSDKs/FidelityFX-SDK",
            git_ref: GitRefSpec::LatestTagPrefix {
                prefix: "v1.",
                fallback: "v1.1.4",
            },
            directory_path: "PrebuiltSignedDLL",
        },
    },
    // ── Intel (Official XeSS SDK: Super Resolution, FG, DX11, XeLL) ─────────
    PackageFileSpec {
        key: "libxess.dll",
        display_name: "libxess.dll",
        vendor: PackageVendor::Intel,
        source: PackageSourceSpec::GitHubRepo {
            repo: "intel/xess",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "bin",
        },
    },
    PackageFileSpec {
        key: "libxess_fg.dll",
        display_name: "libxess_fg.dll",
        vendor: PackageVendor::Intel,
        source: PackageSourceSpec::GitHubRepo {
            repo: "intel/xess",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "bin",
        },
    },
    PackageFileSpec {
        key: "libxess_dx11.dll",
        display_name: "libxess_dx11.dll",
        vendor: PackageVendor::Intel,
        source: PackageSourceSpec::GitHubRepo {
            repo: "intel/xess",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "bin",
        },
    },
    PackageFileSpec {
        key: "libxell.dll",
        display_name: "libxell.dll",
        vendor: PackageVendor::Intel,
        source: PackageSourceSpec::GitHubRepo {
            repo: "intel/xess",
            git_ref: GitRefSpec::Branch("main"),
            directory_path: "bin",
        },
    },
];

pub const VENDOR_ORDER: &[PackageVendor] = &[
    PackageVendor::Microsoft,
    PackageVendor::Nvidia,
    PackageVendor::Amd,
    PackageVendor::Intel,
];

pub fn find_spec(key: &str) -> Option<&'static PackageFileSpec> {
    let lower = key.to_ascii_lowercase();
    PACKAGE_SPECS.iter().find(|spec| spec.key == lower)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredPackageFile {
    pub path: String,
    pub local_version: String,
    pub latest_version: String,
    pub has_bak: bool,
}

impl DiscoveredPackageFile {
    pub fn is_up_to_date(&self) -> bool {
        if self.latest_version == "Up to date" {
            return true;
        }
        if self.local_version == "Unknown"
            || self.latest_version == "Unknown"
            || self.latest_version == "Update Available"
        {
            return false;
        }
        self.local_version == self.latest_version
            || self
                .local_version
                .starts_with(&format!("{}.", self.latest_version))
            || self
                .local_version
                .starts_with(&format!("{} ", self.latest_version))
    }

    pub fn has_known_update(&self) -> bool {
        if self.latest_version == "Update Available" {
            return true;
        }
        self.local_version != "Unknown"
            && self.latest_version != "Unknown"
            && !self.is_up_to_date()
    }
}

pub type PackageScanResult = BTreeMap<String, Option<DiscoveredPackageFile>>;

#[derive(Clone, Debug)]
pub struct PackageOpOutcome {
    pub success: bool,
    pub error: Option<String>,
}

pub type PackageOpResults = BTreeMap<String, PackageOpOutcome>;
