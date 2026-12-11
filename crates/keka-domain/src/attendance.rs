use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::punch::PunchAction;

const PUNCH_STATUS_IN: i64 = PunchAction::In.keka_punch_status();

// Every field may be null, so one odd row never makes the whole summary unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaySummary {
    // `YYYY-MM-DDT00:00:00Z`, but the date is Keka's local one.
    pub attendance_date: Option<String>,
    // 0 on a working day, 2 on a weekly off.
    pub day_type: Option<i64>,
    pub time_entries: Option<Vec<TimeEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeEntry {
    // Keka's local time, without a zone.
    pub timestamp: Option<String>,
    // 0 = In, 1 = Out.
    pub punch_status: Option<i64>,
    pub is_deleted: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TodayState {
    ClockedIn,
    ClockedOut,
    NotStarted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureScheme {
    pub manual_web_clockin_enabled: bool,
    pub require_location_for_web_clock_in: bool,
    pub ip_restricted_for_manual_clockin: bool,
}

impl DaySummary {
    #[must_use]
    pub fn date(&self) -> Option<NaiveDate> {
        let attendance_date = self.attendance_date.as_deref()?;
        NaiveDate::parse_and_remainder(attendance_date, "%Y-%m-%d")
            .ok()
            .map(|(date, _)| date)
    }

    // Entries after `as_of` are ignored: a punch landing while this run waited doesn't count.
    #[must_use]
    pub fn today_state(&self, as_of: NaiveDateTime) -> Option<TodayState> {
        let punches = self
            .time_entries
            .iter()
            .flatten()
            .filter(|entry| entry.is_deleted != Some(true))
            .map(|entry| {
                let stamped_at: NaiveDateTime = entry.timestamp.as_deref()?.parse().ok()?;
                Some((stamped_at, entry.punch_status?))
            })
            .collect::<Option<Vec<_>>>()?;
        let latest = punches
            .into_iter()
            .filter(|(stamped_at, _)| *stamped_at <= as_of)
            .max_by_key(|(stamped_at, _)| *stamped_at);
        Some(match latest {
            None => TodayState::NotStarted,
            Some((_, PUNCH_STATUS_IN)) => TodayState::ClockedIn,
            Some(_) => TodayState::ClockedOut,
        })
    }
}

// Keka's own date (`getcurrentdate`), not this machine's.
#[must_use]
pub fn find_day(rows: &[DaySummary], date: NaiveDate) -> Option<&DaySummary> {
    rows.iter().find(|row| row.date() == Some(date))
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const SUMMARY: &str = include_str!("../../../fixtures/keka/summary.json");

    fn read_rows() -> Vec<DaySummary> {
        let response: Value = serde_json::from_str(SUMMARY).unwrap();
        serde_json::from_value(response["data"].clone()).unwrap()
    }

    fn at(date_time: &str) -> NaiveDateTime {
        date_time.parse().unwrap()
    }

    fn state_on(date: &str, as_of_time: &str) -> Option<TodayState> {
        let rows = read_rows();
        let row = find_day(&rows, date.parse().unwrap()).unwrap();
        row.today_state(at(&format!("{date}T{as_of_time}")))
    }

    #[test]
    fn today_state_follows_the_latest_entry_that_is_not_deleted() {
        let cases = [
            ("2026-12-07", TodayState::ClockedIn, "clocked in"),
            ("2026-12-08", TodayState::ClockedOut, "clocked out"),
            (
                "2026-12-09",
                TodayState::ClockedIn,
                "two pairs, then in again",
            ),
            (
                "2026-12-10",
                TodayState::ClockedIn,
                "deleted clock-out after a clock-in",
            ),
            (
                "2026-12-11",
                TodayState::NotStarted,
                "working day, empty row",
            ),
            ("2026-12-12", TodayState::NotStarted, "day off"),
            ("2026-12-14", TodayState::ClockedOut, "two complete pairs"),
            ("2026-12-15", TodayState::NotStarted, "every entry deleted"),
            ("2026-12-16", TodayState::ClockedOut, "entries out of order"),
        ];
        for (date, expected, case) in cases {
            assert_eq!(state_on(date, "23:59:59"), Some(expected), "{case}");
        }
        let day_off = find_day(&read_rows(), "2026-12-12".parse().unwrap()).map(|row| row.day_type);
        assert_eq!(day_off, Some(Some(2)), "day off is dayType 2");
    }

    #[test]
    fn entry_stamped_after_as_of_is_ignored() {
        assert_eq!(
            state_on("2026-12-08", "15:00:00"),
            Some(TodayState::ClockedIn)
        );
        assert_eq!(
            state_on("2026-12-08", "10:59:59"),
            Some(TodayState::NotStarted)
        );
    }

    #[test]
    fn counted_entry_without_a_time_is_unreadable_but_a_deleted_one_is_not() {
        let entry = |timestamp: Option<&str>, is_deleted| TimeEntry {
            timestamp: timestamp.map(str::to_owned),
            punch_status: Some(PUNCH_STATUS_IN),
            is_deleted: Some(is_deleted),
        };
        let row = |time_entries| DaySummary {
            attendance_date: Some("2026-12-11T00:00:00Z".to_owned()),
            day_type: None,
            time_entries: Some(time_entries),
        };
        let as_of = at("2026-12-11T23:00:00");
        assert_eq!(row(vec![entry(None, false)]).today_state(as_of), None);
        let deleted_without_time = row(vec![
            entry(None, true),
            entry(Some("2026-12-11T11:00:00"), false),
        ]);
        assert_eq!(
            deleted_without_time.today_state(as_of),
            Some(TodayState::ClockedIn)
        );
        let null_entries = DaySummary {
            time_entries: None,
            ..row(Vec::new())
        };
        assert_eq!(
            null_entries.today_state(as_of),
            Some(TodayState::NotStarted)
        );
    }
}
