use chrono::{DateTime, Datelike as _, Local, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};

use crate::punch::PunchAction;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(rename = "ts")]
    pub timestamp_ms: i64,
    pub time: String,
    pub date: String,
    pub kind: HistoryKind,
    #[serde(rename = "msg")]
    pub message: String,
}

impl HistoryEntry {
    #[must_use]
    pub fn at(now: DateTime<Local>, kind: HistoryKind, message: String) -> Self {
        Self {
            timestamp_ms: now.timestamp_millis(),
            time: now.format("%H:%M").to_string(),
            date: now.format("%Y-%m-%d").to_string(),
            kind,
            message,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryKind {
    In,
    Out,
    Info,
}

impl From<PunchAction> for HistoryKind {
    fn from(action: PunchAction) -> Self {
        match action {
            PunchAction::In => Self::In,
            PunchAction::Out => Self::Out,
        }
    }
}

// 1.0.24's `unclosed_workday`: the latest weekday before today with a clock-in and no clock-out.
#[must_use]
pub fn find_unclosed_workday(history: &[HistoryEntry], today: NaiveDate) -> Option<NaiveDate> {
    let punch_dates = |kind: HistoryKind| {
        history
            .iter()
            .filter(move |entry| entry.kind == kind)
            .filter_map(|entry| NaiveDate::parse_from_str(entry.date.trim(), "%Y-%m-%d").ok())
    };
    let clocked_out_dates: Vec<NaiveDate> = punch_dates(HistoryKind::Out).collect();
    punch_dates(HistoryKind::In)
        .filter(|date| *date < today && !matches!(date.weekday(), Weekday::Sat | Weekday::Sun))
        .filter(|date| !clocked_out_dates.contains(date))
        .max()
}
