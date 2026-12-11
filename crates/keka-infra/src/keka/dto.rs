use chrono::NaiveDateTime;
use keka_domain::punch::PunchAction;
use serde::{Deserialize, Serialize};

// `message` and `errors` stay unread: they are body text, which 2.0 never logs.
#[derive(Debug, Deserialize)]
pub(super) struct ApiResponse<Data> {
    pub data: Option<Data>,
    pub succeeded: bool,
}

// Inferred from Keka's page code and `summary`'s time entries, not captured from a real request.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WebClockInRequest {
    punch_status: i64,
    // 1 = web clock-in.
    manual_clockin_type: i64,
    // Local time without a zone, as `timeEntries` stores it.
    timestamp: String,
}

impl WebClockInRequest {
    pub(super) fn new(action: PunchAction, punched_at: NaiveDateTime) -> Self {
        Self {
            punch_status: action.keka_punch_status(),
            manual_clockin_type: 1,
            timestamp: punched_at.format("%Y-%m-%dT%H:%M:%S").to_string(),
        }
    }
}
