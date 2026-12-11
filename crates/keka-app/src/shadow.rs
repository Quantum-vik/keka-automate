//! The shadow run: what 2.0 would decide for a scheduled punch, read from Keka without punching,
//! so it can be compared with 1.0.24's real outcome.

use chrono::{DateTime, Local, NaiveDateTime};
use keka_domain::attendance::{TodayState, find_day};
use keka_domain::punch::{PunchAction, PunchGates, PunchOutcome, decide_scheduled_punch};
use serde::Serialize;

use crate::AppError;
use crate::ports::KekaApi;

/// What 2.0 would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowDecision {
    /// Punch.
    Punch,
    /// Skip; the line's `reason` says why.
    Skip,
    /// Keka was unreachable or answered oddly: try again later.
    Retry,
    /// No stored session: the user must sign in (1.0.24 exits 2).
    NeedsUser,
    /// Keka rejected the token and no fresh one arrived in time.
    Unreadable,
}

/// One `shadow.jsonl` line. Holds no token and no response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShadowRecord {
    /// When the run started, unix ms; every gate is judged at this time.
    pub ts_ms: i64,
    /// The scheduled punch.
    pub action: PunchAction,
    /// What 2.0 would do.
    pub decision: ShadowDecision,
    /// Why it skips.
    pub reason: Option<String>,
    /// The window gate passed more than 2 minutes late.
    pub is_catch_up: bool,
    /// Keka's state as of the start, if it could be read.
    pub keka_state: Option<TodayState>,
    /// Today's `dayType`, if it could be read.
    pub day_type: Option<i64>,
    /// Keka's `getcurrentdate`, if it could be read.
    pub keka_now: Option<String>,
    /// When the stored access token expires, unix ms.
    pub expires_at_ms: Option<i64>,
    /// Why Keka couldn't be read.
    pub error: Option<String>,
}

/// Reads Keka (even when a local gate already skips, so every line records Keka's state) and
/// decides `action` as 1.0.24's scheduled run would at `started_at`. Never writes anything.
pub async fn record_scheduled_punch(
    keka: &impl KekaApi,
    action: PunchAction,
    gates: &PunchGates,
    started_at: DateTime<Local>,
) -> ShadowRecord {
    let keka_today = if keka.wait_for_network().await {
        read_keka_today(keka, started_at.naive_local()).await
    } else {
        Err(AppError::NoNetwork)
    };
    let keka_state = keka_today.as_ref().ok().map(|today| today.state);
    let decision = decide_scheduled_punch(action, started_at.naive_local(), gates, keka_state);
    let (shadow_decision, reason) = match decision.outcome {
        PunchOutcome::Punch => (ShadowDecision::Punch, None),
        PunchOutcome::Skip(reason) => (ShadowDecision::Skip, Some(reason.to_string())),
        PunchOutcome::KekaStateUnknown => match keka_today.as_ref().err() {
            Some(AppError::NoAccessToken) => (ShadowDecision::NeedsUser, None),
            Some(AppError::Unauthorized) => (ShadowDecision::Unreadable, None),
            _ => (ShadowDecision::Retry, None),
        },
    };
    ShadowRecord {
        ts_ms: started_at.timestamp_millis(),
        action,
        decision: shadow_decision,
        reason,
        is_catch_up: decision.is_catch_up,
        keka_state,
        day_type: keka_today.as_ref().ok().and_then(|today| today.day_type),
        keka_now: keka_today
            .as_ref()
            .ok()
            .map(|today| today.now.format("%Y-%m-%dT%H:%M:%S%.f").to_string()),
        expires_at_ms: keka.read_access_token_expiry_ms(),
        error: keka_today.err().map(|error| error.to_string()),
    }
}

struct KekaToday {
    now: NaiveDateTime,
    state: TodayState,
    day_type: Option<i64>,
}

/// Today's row picked by Keka's own date, its state judged as of `as_of`.
async fn read_keka_today(keka: &impl KekaApi, as_of: NaiveDateTime) -> Result<KekaToday, AppError> {
    let now = keka.current_date().await?;
    let rows = keka.summary().await?;
    let unexpected_shape = |what: &str| AppError::UnexpectedShape(format!("summary {what}"));
    let today = find_day(&rows, now.date())
        .ok_or_else(|| unexpected_shape("has no row for Keka's date"))?;
    let state = today
        .today_state(as_of)
        .ok_or_else(|| unexpected_shape("has an entry without a readable time or status"))?;
    Ok(KekaToday {
        now,
        state,
        day_type: today.day_type,
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;
    use keka_domain::attendance::{CaptureScheme, DaySummary, TimeEntry};
    use keka_domain::punch::WorkSchedule;

    use super::*;

    struct FakeKeka {
        summary: Result<Vec<DaySummary>, AppError>,
        is_network_up: bool,
    }

    #[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
    impl KekaApi for FakeKeka {
        async fn summary(&self) -> Result<Vec<DaySummary>, AppError> {
            self.summary.clone()
        }
        async fn current_date(&self) -> Result<NaiveDateTime, AppError> {
            Ok("2026-12-11T11:30:00.1234567".parse().unwrap())
        }
        async fn capture_scheme(&self) -> Result<CaptureScheme, AppError> {
            unreachable!("the shadow run doesn't read it")
        }
        async fn wait_for_network(&self) -> bool {
            self.is_network_up
        }
        fn read_access_token_expiry_ms(&self) -> Option<i64> {
            Some(1_796_905_800_000)
        }
    }

    /// Fri 11 Dec 2026, 11:30 local: a late clock-in run on an 11:00–20:00 day.
    fn started_at() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 11, 11, 30, 0).unwrap()
    }

    fn gates(is_paused: bool) -> PunchGates {
        PunchGates {
            schedule: WorkSchedule::from_settings(Some("11:00"), Some("20:00")),
            is_paused,
            time_off: Vec::new(),
        }
    }

    fn clocked_in_at(timestamp: &str) -> Vec<DaySummary> {
        vec![DaySummary {
            attendance_date: Some("2026-12-11T00:00:00Z".to_owned()),
            day_type: Some(0),
            time_entries: Some(vec![TimeEntry {
                timestamp: Some(timestamp.to_owned()),
                punch_status: Some(0),
                is_deleted: Some(false),
            }]),
        }]
    }

    async fn record_clock_in(
        summary: Result<Vec<DaySummary>, AppError>,
        is_network_up: bool,
        is_paused: bool,
    ) -> ShadowRecord {
        let keka = FakeKeka {
            summary,
            is_network_up,
        };
        record_scheduled_punch(&keka, PunchAction::In, &gates(is_paused), started_at()).await
    }

    #[tokio::test]
    async fn shadow_records_keka_state_judged_at_the_start() {
        let record = record_clock_in(Ok(clocked_in_at("2026-12-11T11:00:05")), true, false).await;
        assert_eq!(
            (
                record.decision,
                record.reason.as_deref(),
                record.is_catch_up
            ),
            (ShadowDecision::Skip, Some("already clocked in"), true)
        );
        assert_eq!(record.keka_state, Some(TodayState::ClockedIn));
        assert_eq!(
            record.keka_now.as_deref(),
            Some("2026-12-11T11:30:00.123456700")
        );
        assert_eq!(record.expires_at_ms, Some(1_796_905_800_000));

        let punched_after_the_start = clocked_in_at("2026-12-11T11:30:40");
        let record = record_clock_in(Ok(punched_after_the_start), true, false).await;
        assert_eq!(
            record.decision,
            ShadowDecision::Punch,
            "1.0.24's own punch doesn't count"
        );
    }

    #[tokio::test]
    async fn each_keka_failure_has_its_outcome_and_keeps_the_gate_result() {
        let cases = [
            (
                Err(AppError::NoAccessToken),
                true,
                ShadowDecision::NeedsUser,
            ),
            (
                Err(AppError::Unauthorized),
                true,
                ShadowDecision::Unreadable,
            ),
            (
                Err(AppError::Unavailable("HTTP 503".to_owned())),
                true,
                ShadowDecision::Retry,
            ),
            (Ok(Vec::new()), false, ShadowDecision::Retry),
        ];
        for (summary, is_network_up, expected) in cases {
            let expected_error = match &summary {
                Ok(_) => AppError::NoNetwork,
                Err(error) => error.clone(),
            };
            let record = record_clock_in(summary, is_network_up, false).await;
            assert_eq!(record.decision, expected, "{expected_error}");
            assert!(
                record.is_catch_up,
                "{expected_error}: the window gate passed late"
            );
            assert_eq!(record.error, Some(expected_error.to_string()));
        }
        assert_eq!(
            AppError::NoNetwork.to_string(),
            "no network connection after 2 minutes"
        );

        let record = record_clock_in(Err(AppError::Unauthorized), true, true).await;
        assert_eq!(
            (record.decision, record.reason.as_deref()),
            (ShadowDecision::Skip, Some("automation paused")),
            "a local skip needs no Keka"
        );
    }
}
