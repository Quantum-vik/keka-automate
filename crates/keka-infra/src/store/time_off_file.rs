use std::path::Path;
use std::{fs, io};

use keka_domain::time_off::{TimeOff, TimeOffKind, clean_time_off_entries, is_valid_date};
use serde_json::Value;

use super::atomic::write_file_atomically;

const TIME_OFF_FILE: &str = "timeoff.json";

// Never fails, so a corrupt file can't block a punch; each field is read on its own, so a
// hand-edited entry keeps the rest.
#[must_use]
pub fn read_time_off(data_dir: &Path) -> Vec<TimeOff> {
    let Ok(contents) = fs::read(data_dir.join(TIME_OFF_FILE)) else {
        return Vec::new();
    };
    let Ok(raw_entries) = serde_json::from_slice::<Vec<Value>>(&contents) else {
        return Vec::new();
    };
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
    entries
}

pub fn write_time_off(data_dir: &Path, entries: Vec<TimeOff>) -> io::Result<Vec<TimeOff>> {
    let entries = clean_time_off_entries(entries);
    write_file_atomically(
        &data_dir.join(TIME_OFF_FILE),
        &serde_json::to_vec(&entries)?,
    )?;
    Ok(entries)
}
