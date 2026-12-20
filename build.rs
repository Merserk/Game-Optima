fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/GameOptima.manifest");

    #[cfg(target_os = "windows")]
    {
        // Note: gpui already embeds a base RT_MANIFEST (PerMonitorV2, SegmentHeap, Common-Controls v6).
        // We embed the application icon and version metadata here; build.bat applies
        // assets/GameOptima.manifest (with requireAdministrator) to the packaged "Game Optima.exe" via mt.exe.
        let mut res = winresource::WindowsResource::new();
        if std::path::Path::new("assets/icon.ico").exists() {
            res.set_icon("assets/icon.ico");
        }
        res.set("ProductName", "Game Optima");
        res.set("FileDescription", "Game Optima - Universal Game Optimizer");
        res.set("FileVersion", "1.0.0.0");
        res.set("ProductVersion", "1.0.0.0");
        res.set("CompanyName", "Merserk");
        res.set("LegalCopyright", "Copyright (c) 2026 Merserk.");

        if let Err(err) = res.compile() {
            println!("cargo:warning=Failed to compile Windows resources: {err}");
        }
    }
}
