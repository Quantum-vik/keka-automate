use std::path::Path;
use std::{fs, io};

use keka_domain::time_off::{TimeOff, TimeOffKind, clean_time_off_entries, is_valid_date};
use serde_json::Value;

use super::atomic::write_file_atomically;

const TIME_OFF_FILE: &str = "timeoff.json";

// Never fails, so a corrupt file can't block a punch.
#[must_use]
pub fn read_time_off(data_dir: &Path) -> Vec<TimeOff> {
    read_time_off_strict(data_dir).unwrap_or_default()
}

// For an edit: a file that exists but can't be read must not be overwritten with less. Each
// field is read on its own, so a hand-edited entry keeps the rest.
pub fn read_time_off_strict(data_dir: &Path) -> io::Result<Vec<TimeOff>> {
    let contents = match fs::read(data_dir.join(TIME_OFF_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let raw_entries: Vec<Value> = serde_json::from_slice(&contents)?;
    let text_field = |raw_entry: &Value, field: &str| {
        raw_entry
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mut entries: Vec<TimeOff> = raw_entries
        .iter()
        .map(|raw_entry| TimeOff {
            date: text_field(raw_entry, "date"),
            kind: TimeOffKind::from_label(&text_field(raw_entry, "kind")),
            note: text_field(raw_entry, "note"),
        })
        .filter(|entry| is_valid_date(&entry.date))
        .collect();
    entries.sort_by(|earlier, later| earlier.date.cmp(&later.date));
    Ok(entries)
}

pub fn write_time_off(data_dir: &Path, entries: Vec<TimeOff>) -> io::Result<Vec<TimeOff>> {
    let entries = clean_time_off_entries(entries);
    write_file_atomically(
        &data_dir.join(TIME_OFF_FILE),
        &serde_json::to_vec(&entries)?,
    )?;
    Ok(entries)
}
