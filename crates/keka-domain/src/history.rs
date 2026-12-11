//! The activity log: one `history.jsonl` line per punch or event.

use serde::{Deserialize, Serialize};

/// One `history.jsonl` line, as 1.0.24's `log_history` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// `ts`: unix time in milliseconds.
    #[serde(rename = "ts")]
    pub timestamp_ms: i64,
    /// Local `HH:MM`.
    pub time: String,
    /// Local `YYYY-MM-DD`.
    pub date: String,
    /// What happened.
    pub kind: HistoryKind,
    /// `msg`: the line the activity feed shows.
    #[serde(rename = "msg")]
    pub message: String,
}

/// A history entry's `kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryKind {
    /// A clock-in.
    In,
    /// A clock-out.
    Out,
    /// Anything else: failures, refreshes, notes.
    Info,
}
