use std::path::PathBuf;

pub fn select_manual_exe() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Select Game Executable")
        .add_filter("Executable", &["exe"])
        .pick_file()
        .map(path_to_string)
}

pub fn browse_pkg_dir() -> Option<String> {
    rfd::FileDialog::new()
        .set_title("Select Game Directory")
        .pick_folder()
        .map(path_to_string)
}

fn path_to_string(path: PathBuf) -> String {
    path.to_string_lossy().to_string()
}
