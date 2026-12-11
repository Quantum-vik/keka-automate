//! Time off: dates auto-punch skips (`timeoff.json`, a list of `{date, kind, note}`).

use std::collections::HashSet;

use chrono::NaiveDate;
use serde::Serialize;

/// One day off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeOff {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// Why the day is off.
    pub kind: TimeOffKind,
    /// Free text, at most 80 characters once saved.
    pub note: String,
}

/// A day off's kind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeOffKind {
    /// Planned leave.
    #[default]
    Leave,
    /// A public holiday.
    Holiday,
    /// Working from home.
    Wfh,
}

impl TimeOffKind {
    /// Reads a stored kind in any case, with surrounding spaces; anything unknown is leave.
    #[must_use]
    pub fn from_label(label: &str) -> Self {
        match label.trim().to_lowercase().as_str() {
            "holiday" => Self::Holiday,
            "wfh" => Self::Wfh,
            _ => Self::Leave,
        }
    }
}

/// A real calendar date as `YYYY-MM-DD`, surrounding whitespace allowed.
#[must_use]
pub fn is_valid_date(date: &str) -> bool {
    NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").is_ok()
}

/// 1.0.24's save rules: trim dates, drop invalid and repeated ones (the first wins), cap notes at
/// 80 characters, sort by date.
#[must_use]
pub fn clean_time_off_entries(entries: impl IntoIterator<Item = TimeOff>) -> Vec<TimeOff> {
    let mut seen_dates = HashSet::new();
    let mut cleaned: Vec<TimeOff> = entries
        .into_iter()
        .filter_map(|entry| {
            let date = entry.date.trim().to_owned();
            (is_valid_date(&date) && seen_dates.insert(date.clone())).then(|| TimeOff {
                date,
                kind: entry.kind,
                note: entry.note.chars().take(80).collect(),
            })
        })
        .collect();
    cleaned.sort_by(|earlier, later| earlier.date.cmp(&later.date));
    cleaned
}
