//! Recognition history (`%APPDATA%\VoiceCapture\history.jsonl`, newest last).

use std::io::Write;

use serde::{Deserialize, Serialize};

use crate::util::{history_path, log_warn};

const MAX_ENTRIES: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds.
    pub ts: u64,
    pub text: String,
    #[serde(default)]
    pub seconds: f32,
    /// "dictation" or "http".
    #[serde(default)]
    pub source: String,
}

pub fn load() -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Ok(text) = std::fs::read_to_string(history_path()) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<Entry>(line) {
                entries.push(entry);
            }
        }
    }
    entries
}

pub fn append(entry: &Entry) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_string(entry) {
        Ok(line) => {
            let needs_newline = std::fs::metadata(&path)
                .map(|m| m.len() > 0)
                .unwrap_or(false);
            let result = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut file| {
                    if needs_newline {
                        file.write_all(b"\n")?;
                    }
                    file.write_all(line.as_bytes())
                });
            if let Err(err) = result {
                log_warn(&format!("cannot append history: {err}"));
            }
        }
        Err(err) => log_warn(&format!("cannot serialise history entry: {err}")),
    }
}

/// Drops the oldest records so the file does not grow without bound.
pub fn trim(entries: &[Entry]) {
    if entries.len() <= MAX_ENTRIES {
        return;
    }
    let keep = &entries[entries.len() - MAX_ENTRIES..];
    let mut text = String::new();
    for entry in keep {
        if let Ok(line) = serde_json::to_string(entry) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    if let Err(err) = std::fs::write(history_path(), text) {
        log_warn(&format!("cannot rewrite history: {err}"));
    }
}
