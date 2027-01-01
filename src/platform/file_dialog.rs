use std::future::Future;
use std::path::PathBuf;

use gpui_kit::Window;

/// Opens the native Windows executable picker on a dedicated thread so its modal
/// Win32 message loop cannot re-enter GPUI while a `Context` borrow is active.
pub fn select_manual_exe(window: &Window) -> impl Future<Output = Option<String>> + 'static {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Select Game Executable")
        .add_filter("Executable", &["exe"])
        .set_parent(window);
    async move {
        dialog
            .pick_file()
            .await
            .map(|handle| path_to_string(handle.path().to_path_buf()))
    }
}

/// Opens the native Windows directory picker on a dedicated thread so its modal
/// Win32 message loop cannot re-enter GPUI while a `Context` borrow is active.
pub fn browse_pkg_dir(window: &Window) -> impl Future<Output = Option<String>> + 'static {
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("Select Game Directory")
        .set_parent(window);
    async move {
        dialog
            .pick_folder()
            .await
            .map(|handle| path_to_string(handle.path().to_path_buf()))
    }
}

fn path_to_string(path: PathBuf) -> String {
    path.to_string_lossy().to_string()
}
