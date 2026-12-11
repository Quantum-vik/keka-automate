use std::collections::BTreeMap;
use std::fmt::Write as _;

use chrono::{Datelike as _, NaiveDate, NaiveTime, TimeDelta, Weekday};

use crate::history::{HistoryEntry, HistoryKind};

// 1.0.24's grace before a clock-in counts as late.
const LATE_GRACE: TimeDelta = TimeDelta::minutes(5);
// 1.0.24's reminder window: a fix made in Keka itself never reaches the history.
const UNCLOSED_DAY_LOOKBACK_DAYS: i64 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DayPunches {
    pub first_in: Option<NaiveTime>,
    pub last_out: Option<NaiveTime>,
    pub ends_clocked_in: bool,
}

impl DayPunches {
    #[must_use]
    pub fn worked_minutes(&self) -> i64 {
        match (self.first_in, self.last_out) {
            (Some(clock_in), Some(clock_out)) if clock_out > clock_in => {
                (clock_out - clock_in).num_minutes()
            }
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekDay {
    pub date: NaiveDate,
    pub punches: DayPunches,
    pub is_today: bool,
    pub is_future: bool,
    // A clock-out after midnight lands on the next date, so that day still reads as left open.
    pub is_left_open: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub days_present: u32,
    pub worked_minutes: i64,
    pub late_days: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttendanceStats {
    pub week: Totals,
    pub month: Totals,
}

fn parse_hours_minutes(time: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(time.trim(), "%H:%M").ok()
}

#[must_use]
pub fn collect_day_punches(history: &[HistoryEntry]) -> BTreeMap<NaiveDate, DayPunches> {
    let mut days: BTreeMap<NaiveDate, DayPunches> = BTreeMap::new();
    for entry in history {
        let Ok(date) = NaiveDate::parse_from_str(&entry.date, "%Y-%m-%d") else {
            continue;
        };
        let day = days.entry(date);
        match entry.kind {
            HistoryKind::In => {
                let punches = day.or_default();
                punches.first_in = punches.first_in.or(parse_hours_minutes(&entry.time));
                punches.ends_clocked_in = true;
            }
            HistoryKind::Out => {
                let punches = day.or_default();
                punches.last_out = parse_hours_minutes(&entry.time).or(punches.last_out);
                punches.ends_clocked_in = false;
            }
            HistoryKind::Info => {}
        }
    }
    days
}

#[must_use]
pub fn build_week_strip(history: &[HistoryEntry], today: NaiveDate) -> [WeekDay; 5] {
    let days = collect_day_punches(history);
    let monday = today.week(Weekday::Mon).first_day();
    std::array::from_fn(|offset| {
        let date = monday + TimeDelta::days(i64::try_from(offset).unwrap_or_default());
        let punches = days.get(&date).copied().unwrap_or_default();
        let is_left_open = date < today
            && punches.first_in.is_some()
            && (punches.ends_clocked_in || punches.last_out <= punches.first_in);
        WeekDay {
            date,
            punches,
            is_today: date == today,
            is_future: date > today,
            is_left_open,
        }
    })
}

#[must_use]
pub fn compute_attendance_stats(
    history: &[HistoryEntry],
    schedule_in: NaiveTime,
    today: NaiveDate,
) -> AttendanceStats {
    let week_start = today.week(Weekday::Mon).first_day();
    let mut stats = AttendanceStats::default();
    for (date, punches) in collect_day_punches(history) {
        let Some(first_in) = punches.first_in else {
            continue;
        };
        let is_late = first_in > schedule_in + LATE_GRACE;
        let add_day = |totals: &mut Totals| {
            totals.days_present += 1;
            totals.worked_minutes += punches.worked_minutes();
            totals.late_days += u32::from(is_late);
        };
        if (week_start..=today).contains(&date) {
            add_day(&mut stats.week);
        }
        if (date.year(), date.month()) == (today.year(), today.month()) {
            add_day(&mut stats.month);
        }
    }
    stats
}

// 1.0.24's `history_to_csv`: one row per day.
#[must_use]
pub fn write_history_csv(history: &[HistoryEntry]) -> String {
    let mut csv = String::from("Date,Clock In,Clock Out,Worked\r\n");
    let format_time = |time: Option<NaiveTime>| {
        time.map(|time| time.format("%H:%M").to_string())
            .unwrap_or_default()
    };
    for (date, punches) in collect_day_punches(history) {
        let worked_minutes = punches.worked_minutes();
        let worked = if worked_minutes > 0 {
            format!("{}:{:02}", worked_minutes / 60, worked_minutes % 60)
        } else {
            String::new()
        };
        let _ = write!(
            csv,
            "{date},{},{},{worked}\r\n",
            format_time(punches.first_in),
            format_time(punches.last_out)
        );
    }
    csv
}

// A failed or skipped auto punch stays news until a later real punch of the same kind, or until
// the user dismisses it.
#[must_use]
pub fn find_last_punch_failure(
    history: &[HistoryEntry],
    dismissed_at_ms: i64,
) -> Option<&HistoryEntry> {
    let mut punched_kinds = Vec::new();
    for entry in history.iter().rev() {
        let message = entry.message.as_str();
        if entry.kind != HistoryKind::Info {
            punched_kinds.push(entry.kind);
            continue;
        }
        let is_failure = (message.starts_with("Auto clock-") && message.contains("FAILED —"))
            || message.starts_with("Missed auto clock-out not caught up");
        if !is_failure {
            continue;
        }
        let failed_kind = if message.starts_with("Auto clock-in") {
            HistoryKind::In
        } else {
            HistoryKind::Out
        };
        if !punched_kinds.contains(&failed_kind) {
            return (entry.timestamp_ms > dismissed_at_ms).then_some(entry);
        }
    }
    None
}

#[must_use]
pub fn find_unclosed_workday(history: &[HistoryEntry], today: NaiveDate) -> Option<NaiveDate> {
    collect_day_punches(history)
        .into_iter()
        .filter(|(date, punches)| {
            *date < today
                && punches.first_in.is_some()
                && punches.last_out.is_none()
                && date.weekday().number_from_monday() <= 5
        })
        .map(|(date, _)| date)
        .next_back()
        .filter(|date| (today - *date).num_days() <= UNCLOSED_DAY_LOOKBACK_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(date: &str, time: &str, kind: HistoryKind, message: &str) -> HistoryEntry {
        HistoryEntry {
            timestamp_ms: 0,
            time: time.to_owned(),
            date: date.to_owned(),
            kind,
            message: message.to_owned(),
        }
    }

    fn date(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn sample_week() -> Vec<HistoryEntry> {
        vec![
            entry("2026-12-07", "09:00", HistoryKind::In, "Clocked in"),
            entry("2026-12-07", "18:05", HistoryKind::Out, "Clocked out"),
            entry("2026-12-08", "09:12", HistoryKind::In, "Clocked in"),
            entry("2026-12-08", "18:00", HistoryKind::Out, "Clocked out"),
            entry("2026-12-09", "09:01", HistoryKind::In, "Clocked in"),
            entry("2026-12-10", "09:02", HistoryKind::In, "Clocked in"),
        ]
    }

    #[test]
    fn the_week_strip_marks_today_the_future_and_a_day_left_open() {
        let week = build_week_strip(&sample_week(), date("2026-12-10"));
        assert_eq!(week[0].date, date("2026-12-07"));
        assert_eq!(week[0].punches.worked_minutes(), 545);
        assert!(week[2].is_left_open, "Wed has an in and no out");
        assert!(!week[3].is_left_open, "today is still running");
        assert!(week[3].is_today && week[4].is_future);
    }

    #[test]
    fn stats_count_days_minutes_and_late_clock_ins_like_1_0() {
        let stats = compute_attendance_stats(
            &sample_week(),
            NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
            date("2026-12-10"),
        );
        let expected = Totals {
            days_present: 4,
            worked_minutes: 545 + 528,
            late_days: 1,
        };
        assert_eq!(stats.week, expected);
        assert_eq!(stats.month, expected);
    }

    #[test]
    fn csv_has_one_row_per_day_with_worked_hours() {
        let csv = write_history_csv(&sample_week());
        assert!(
            csv.starts_with("Date,Clock In,Clock Out,Worked\r\n2026-12-07,09:00,18:05,9:05\r\n")
        );
        assert!(csv.contains("2026-12-09,09:01,,\r\n"));
    }

    #[test]
    fn a_failure_shows_until_a_later_punch_of_its_kind_or_a_dismissal() {
        let mut history = vec![entry(
            "2026-12-09",
            "18:02",
            HistoryKind::Info,
            "Auto clock-out FAILED — session expired",
        )];
        history[0].timestamp_ms = 100;
        assert!(find_last_punch_failure(&history, 0).is_some());
        assert!(find_last_punch_failure(&history, 100).is_none());
        history.push(entry("2026-12-10", "09:00", HistoryKind::In, "Clocked in"));
        assert!(
            find_last_punch_failure(&history, 0).is_some(),
            "a clock-in doesn't fix a clock-out"
        );
        history.push(entry(
            "2026-12-10",
            "18:00",
            HistoryKind::Out,
            "Clocked out",
        ));
        assert!(find_last_punch_failure(&history, 0).is_none());
    }

    #[test]
    fn an_unclosed_workday_is_named_for_three_days_only() {
        let history = sample_week();
        assert_eq!(
            find_unclosed_workday(&history, date("2026-12-10")),
            Some(date("2026-12-09"))
        );
        assert_eq!(
            find_unclosed_workday(&history[..5], date("2026-12-13")),
            None
        );
    }
}
