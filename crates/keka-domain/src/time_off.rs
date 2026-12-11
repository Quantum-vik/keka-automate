use std::collections::HashSet;

use chrono::NaiveDate;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TimeOff {
    pub date: String,
    pub kind: TimeOffKind,
    pub note: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TimeOffKind {
    #[default]
    Leave,
    Holiday,
    Wfh,
}

impl TimeOffKind {
    // Like 1.0.24: any case, surrounding spaces; an unknown kind is leave.
    #[must_use]
    pub fn from_label(label: &str) -> Self {
        match label.trim().to_lowercase().as_str() {
            "holiday" => Self::Holiday,
            "wfh" => Self::Wfh,
            _ => Self::Leave,
        }
    }

    #[must_use]
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Leave => "leave",
            Self::Holiday => "holiday",
            Self::Wfh => "wfh",
        }
    }
}

#[must_use]
pub fn is_valid_date(date: &str) -> bool {
    NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").is_ok()
}

// 1.0.24's save rules, so both versions keep the same list.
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
