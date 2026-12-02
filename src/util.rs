//! Paths, logging and small Windows helpers.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::Mutex;

static LOG: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("VoiceCapture")
}

pub fn local_app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| app_data_dir());
    base.join("VoiceCapture")
}

pub fn models_root() -> PathBuf {
    local_app_data_dir().join("Models")
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn history_path() -> PathBuf {
    app_data_dir().join("history.json")
}

pub fn log_path() -> PathBuf {
    LOCAL_APP_DATA.get().cloned().unwrap_or_else(local_app_data_dir).join("voicecapture.log")
}

static LOCAL_APP_DATA: OnceLock<PathBuf> = OnceLock::new();

fn open_log() -> Option<std::fs::File> {
    let path = log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    LOG_PATH.set(path.clone()).ok();
    // Keep the previous run for diagnosis, but do not grow forever.
    let old = path.with_extension("log.1");
    let _ = std::fs::rename(&path, &old);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()
}

pub fn init_logging() {
    LOCAL_APP_DATA.set(local_app_data_dir()).ok();
    LOG.set(Mutex::new(open_log())).ok();
    if let Some(path) = LOG_PATH.get() {
        eprintln!("log: {}", path.display());
    }
}

fn write(level: &str, msg: &str) {
    let line = format!("{} {:<5} {}\n", timestamp(), level, msg);
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(lock) = LOG.get() {
        if let Ok(mut guard) = lock.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.write_all(line.as_bytes());
                let _ = file.flush();
            }
        }
    }
}

fn timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // Local time is not trivial without a crate; localtime_s via windows is
    // used in the GUI, so a UTC stamp with explicit suffix is fine here.
    let secs = now % 86_400;
    format!(
        "{}Z {:02}:{:02}:{:02}",
        now / 86_400,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

pub fn log_info(msg: &str) {
    write("INFO", msg);
}

pub fn log_warn(msg: &str) {
    write("WARN", msg);
}

pub fn log_error(msg: &str) {
    write("ERROR", msg);
}
