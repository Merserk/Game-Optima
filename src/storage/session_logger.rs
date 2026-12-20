use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{Local, Utc};
use parking_lot::Mutex;

use crate::storage::user_data_dir;

static LOG_FILE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn log_slot() -> &'static Mutex<Option<PathBuf>> {
    LOG_FILE.get_or_init(|| Mutex::new(None))
}

pub fn init_logger() {
    let mut guard = log_slot().lock();
    if guard.is_some() {
        return;
    }

    let logs_dir = user_data_dir().join("Logs");
    let _ = fs::create_dir_all(&logs_dir);

    let now_local = Local::now();
    let filename = format!(
        "gameoptima_{}.log",
        now_local.format("%Y-%m-%d_%H-%M-%S")
    );
    let path = logs_dir.join(filename);

    let header = format!(
        "> [INFO] Game Optima Session Log Initialized at {}\n",
        Utc::now().to_rfc3339()
    );
    if fs::write(&path, header).is_ok() {
        *guard = Some(path);
    }
}

pub fn append_log(message: &str, level: &str) {
    let guard = log_slot().lock();
    let Some(path) = guard.as_ref() else {
        return;
    };

    let ts = Utc::now().format("%H:%M:%S");
    let line = format!("[{ts}] [{}] {message}\n", level.to_ascii_uppercase());

    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}
