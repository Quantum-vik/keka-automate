//! `logs/history.jsonl`, the activity log, and `logs/shadow.jsonl`, the shadow run's decisions:
//! one JSON object per line, append-only.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use keka_app::shadow::ShadowRecord;
use keka_domain::history::HistoryEntry;
use serde::Serialize;

fn history_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("history.jsonl")
}

/// Appends one entry in a single write, creating `logs/` and the file (0600) if missing. If the
/// last line was torn (no final newline), the entry starts on a fresh line instead of joining it.
///
/// # Errors
/// Creating the folder, reading the last byte or writing failed.
pub fn append_history_entry(data_dir: &Path, entry: &HistoryEntry) -> io::Result<()> {
    append_json_line(&history_path(data_dir), entry)
}

/// Appends one line to `logs/shadow.jsonl`, the same way as [`append_history_entry`].
///
/// # Errors
/// Creating the folder, reading the last byte or writing failed.
pub fn append_shadow_record(data_dir: &Path, record: &ShadowRecord) -> io::Result<()> {
    append_json_line(&data_dir.join("logs").join("shadow.jsonl"), record)
}

fn append_json_line(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(logs_dir) = path.parent() {
        fs::create_dir_all(logs_dir)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut log_file = options.open(path)?;
    let mut line = String::new();
    if log_file.metadata()?.len() > 0 {
        let mut last_byte = [0];
        log_file.seek(SeekFrom::End(-1))?;
        log_file.read_exact(&mut last_byte)?;
        if last_byte != *b"\n" {
            line.push('\n');
        }
    }
    line += &serde_json::to_string(value)?;
    line.push('\n');
    log_file.write_all(line.as_bytes())
}

/// The last `max_entries` entries, oldest first. Blank and unreadable lines (a half-written last
/// line) are skipped; a missing or unreadable file has none.
#[must_use]
pub fn read_history(data_dir: &Path, max_entries: usize) -> Vec<HistoryEntry> {
    let Ok(contents) = fs::read(history_path(data_dir)) else {
        return Vec::new();
    };
    let mut entries: Vec<HistoryEntry> = contents
        .split(|&byte| byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    entries.split_off(entries.len().saturating_sub(max_entries))
}
