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
