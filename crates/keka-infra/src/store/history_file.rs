use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use keka_app::shadow::ShadowRecord;
use keka_domain::history::HistoryEntry;
use serde::Serialize;

fn history_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("history.jsonl")
}

// A torn last line (no final newline) gets a newline first, so the entry doesn't join it.
pub fn append_history_entry(data_dir: &Path, entry: &HistoryEntry) -> io::Result<()> {
    append_json_line(&history_path(data_dir), entry)
}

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

// A half-written last line is skipped, not an error.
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
