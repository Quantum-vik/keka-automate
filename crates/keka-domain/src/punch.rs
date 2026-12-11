use std::fmt;

use chrono::{Datelike as _, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Weekday};
use serde::Serialize;

use crate::attendance::TodayState;
use crate::time_off::{TimeOff, TimeOffKind};

// 1.0.24's `run_punch` calls a run this late a catch-up.
const CATCH_UP_AFTER: TimeDelta = TimeDelta::minutes(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PunchAction {
    In,
    Out,
}

impl PunchAction {
    // Keka's `punchStatus`: 0 = In, 1 = Out.
    #[must_use]
    pub const fn keka_punch_status(self) -> i64 {
        match self {
            Self::In => 0,
            Self::Out => 1,
        }
    }
}

impl fmt::Display for PunchAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::In => "in",
            Self::Out => "out",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchMode {
    Scheduled,
    Manual,
}

// A `None` time parsed but isn't a clock time (`25:00`); 1.0.24 then lets every punch through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkSchedule {
    pub in_time: Option<NaiveTime>,
    pub out_time: Option<NaiveTime>,
}

impl WorkSchedule {
    // Like 1.0.24's `_parse_hhmm`: anything but integer `H:M` means 09:00 in, 18:00 out.
    #[must_use]
    pub fn from_settings(in_setting: Option<&str>, out_setting: Option<&str>) -> Self {
        Self {
            in_time: read_clock_setting(in_setting, (9, 0)),
            out_time: read_clock_setting(out_setting, (18, 0)),
        }
    }

    #[must_use]
    pub fn due_time(&self, action: PunchAction) -> Option<NaiveTime> {
        match action {
            PunchAction::In => self.in_time,
            PunchAction::Out => self.out_time,
        }
    }

    #[must_use]
    pub fn is_catch_up(&self, action: PunchAction, now: NaiveDateTime) -> bool {
        self.due_time(action)
            .is_some_and(|due_time| now.time() - due_time > CATCH_UP_AFTER)
    }
}

fn read_clock_setting(setting: Option<&str>, default: (i64, i64)) -> Option<NaiveTime> {
    let parse_hours_minutes = |text: &str| {
        let (hours, minutes) = text.trim().split_once(':')?;
        Some((hours.trim().parse().ok()?, minutes.trim().parse().ok()?))
    };
    let (hour, minute) = setting.and_then(parse_hours_minutes).unwrap_or(default);
    NaiveTime::from_hms_opt(u32::try_from(hour).ok()?, u32::try_from(minute).ok()?, 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PunchGates {
    pub schedule: WorkSchedule,
    pub is_paused: bool,
    pub time_off: Vec<TimeOff>,
}

impl PunchGates {
    #[must_use]
    pub fn find_time_off_on(&self, day: NaiveDate) -> Option<&TimeOff> {
        let day = day.format("%Y-%m-%d").to_string();
        self.time_off.iter().find(|entry| entry.date == day)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    Paused,
    TimeOff(TimeOffKind),
    Weekend,
    BeforeInTime(NaiveTime),
    WorkdayEnded(NaiveTime),
    BeforeOutTime(NaiveTime),
    AlreadyClockedIn,
    NotClockedIn,
}

impl fmt::Display for SkipReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hours_minutes = |time: &NaiveTime| time.format("%H:%M");
        match self {
            Self::Paused => formatter.write_str("automation paused"),
            Self::TimeOff(kind) => {
                let kind = match kind {
                    TimeOffKind::Leave => "leave",
                    TimeOffKind::Holiday => "holiday",
                    TimeOffKind::Wfh => "wfh",
                };
                write!(formatter, "{kind} day")
            }
            Self::Weekend => formatter.write_str("it's the weekend"),
            Self::BeforeInTime(time) => write!(
                formatter,
                "it's before {}, so it was an earlier day's clock-in",
                hours_minutes(time)
            ),
            Self::WorkdayEnded(time) => {
                write!(
                    formatter,
                    "the workday already ended at {}",
                    hours_minutes(time)
                )
            }
            Self::BeforeOutTime(time) => write!(
                formatter,
                "it's before {}, so it was an earlier day's clock-out — check that day in Keka",
                hours_minutes(time)
            ),
            Self::AlreadyClockedIn => formatter.write_str("already clocked in"),
            Self::NotClockedIn => formatter.write_str("not clocked in"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchOutcome {
    Punch,
    Skip(SkipReason),
    KekaStateUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PunchDecision {
    pub outcome: PunchOutcome,
    // 1.0.24 notes the catch-up before it checks Keka, so a skip on Keka's state keeps the flag.
    pub is_catch_up: bool,
}

// 1.0.24's gate order: paused, time off, the scheduled window, then Keka's state.
#[must_use]
pub fn decide_scheduled_punch(
    action: PunchAction,
    started_at: NaiveDateTime,
    gates: &PunchGates,
    keka_state: Option<TodayState>,
) -> PunchDecision {
    if let Some(reason) = find_local_skip(action, PunchMode::Scheduled, started_at, gates) {
        return PunchDecision {
            outcome: PunchOutcome::Skip(reason),
            is_catch_up: false,
        };
    }
    let outcome = match keka_state {
        None => PunchOutcome::KekaStateUnknown,
        Some(state) => {
            find_keka_skip(action, state).map_or(PunchOutcome::Punch, PunchOutcome::Skip)
        }
    };
    PunchDecision {
        outcome,
        is_catch_up: gates.schedule.is_catch_up(action, started_at),
    }
}

// 1.0.24 checks pause and time off on every run, the app's buttons too.
#[must_use]
pub fn find_local_skip(
    action: PunchAction,
    mode: PunchMode,
    now: NaiveDateTime,
    gates: &PunchGates,
) -> Option<SkipReason> {
    if gates.is_paused {
        return Some(SkipReason::Paused);
    }
    if let Some(time_off) = gates.find_time_off_on(now.date()) {
        return Some(SkipReason::TimeOff(time_off.kind));
    }
    match mode {
        PunchMode::Scheduled => check_scheduled_window(action, now, gates.schedule).err(),
        PunchMode::Manual => None,
    }
}

#[must_use]
pub fn find_keka_skip(action: PunchAction, keka_state: TodayState) -> Option<SkipReason> {
    match (action, keka_state) {
        (PunchAction::In, TodayState::ClockedIn) => Some(SkipReason::AlreadyClockedIn),
        (PunchAction::Out, TodayState::ClockedOut | TodayState::NotStarted) => {
            Some(SkipReason::NotClockedIn)
        }
        _ => None,
    }
}

// 1.0.24's `scheduled_punch_window`; an overnight or unparsable schedule lets every punch through.
pub fn check_scheduled_window(
    action: PunchAction,
    now: NaiveDateTime,
    schedule: WorkSchedule,
) -> Result<(), SkipReason> {
    let (Some(in_time), Some(out_time)) = (schedule.in_time, schedule.out_time) else {
        return Ok(());
    };
    if out_time <= in_time {
        return Ok(());
    }
    if matches!(now.weekday(), Weekday::Sat | Weekday::Sun) {
        return Err(SkipReason::Weekend);
    }
    let time = now.time();
    match action {
        PunchAction::In if time < in_time => Err(SkipReason::BeforeInTime(in_time)),
        PunchAction::In if time >= out_time => Err(SkipReason::WorkdayEnded(out_time)),
        PunchAction::Out if time < out_time => Err(SkipReason::BeforeOutTime(out_time)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friday_at(hours_minutes: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(&format!("2026-12-11 {hours_minutes}"), "%Y-%m-%d %H:%M")
            .unwrap()
    }

    fn gates(in_setting: &str, out_setting: &str) -> PunchGates {
        PunchGates {
            schedule: WorkSchedule::from_settings(Some(in_setting), Some(out_setting)),
            is_paused: false,
            time_off: Vec::new(),
        }
    }

    fn decide(action: PunchAction, started_at: NaiveDateTime, gates: &PunchGates) -> PunchDecision {
        decide_scheduled_punch(action, started_at, gates, Some(TodayState::NotStarted))
    }

    const ON_TIME: PunchDecision = PunchDecision {
        outcome: PunchOutcome::Punch,
        is_catch_up: false,
    };
    const CAUGHT_UP: PunchDecision = PunchDecision {
        outcome: PunchOutcome::Punch,
        is_catch_up: true,
    };

    fn skip(reason: SkipReason) -> PunchDecision {
        PunchDecision {
            outcome: PunchOutcome::Skip(reason),
            is_catch_up: false,
        }
    }

    #[test]
    fn paused_wins_over_time_off_and_time_off_over_the_window() {
        let mut work_day = gates("11:00", "20:00");
        work_day.time_off.push(TimeOff {
            date: "2026-12-11".to_owned(),
            kind: TimeOffKind::Holiday,
            note: String::new(),
        });
        let after_the_workday = friday_at("21:00");
        assert_eq!(
            decide(PunchAction::In, after_the_workday, &work_day),
            skip(SkipReason::TimeOff(TimeOffKind::Holiday))
        );
        work_day.is_paused = true;
        assert_eq!(
            decide(PunchAction::In, after_the_workday, &work_day),
            skip(SkipReason::Paused)
        );
    }

    #[test]
    fn clock_in_runs_from_in_time_until_out_time_on_weekdays() {
        let work_day = gates("11:00", "20:00");
        let in_time = work_day.schedule.in_time.unwrap();
        let out_time = work_day.schedule.out_time.unwrap();
        let cases = [
            ("10:59", skip(SkipReason::BeforeInTime(in_time))),
            ("11:00", ON_TIME),
            ("11:02", ON_TIME),
            ("11:03", CAUGHT_UP),
            ("19:59", CAUGHT_UP),
            ("20:00", skip(SkipReason::WorkdayEnded(out_time))),
        ];
        for (time, expected) in cases {
            assert_eq!(
                decide(PunchAction::In, friday_at(time), &work_day),
                expected,
                "{time}"
            );
        }
        let saturday = friday_at("11:00") + TimeDelta::days(1);
        assert_eq!(
            decide(PunchAction::In, saturday, &work_day),
            skip(SkipReason::Weekend)
        );
    }

    #[test]
    fn clock_out_runs_from_out_time_until_midnight() {
        let work_day = gates("11:00", "20:00");
        let clocked_in = Some(TodayState::ClockedIn);
        let decide_out =
            |time| decide_scheduled_punch(PunchAction::Out, friday_at(time), &work_day, clocked_in);
        let out_time = work_day.schedule.out_time.unwrap();
        assert_eq!(
            decide_out("19:59"),
            skip(SkipReason::BeforeOutTime(out_time))
        );
        assert_eq!(decide_out("20:00"), ON_TIME);
        assert_eq!(decide_out("23:59"), CAUGHT_UP);
    }

    #[test]
    fn keka_state_guards_against_a_double_punch_and_keeps_the_catch_up_flag() {
        let work_day = gates("11:00", "20:00");
        let decide_with =
            |action, time, state| decide_scheduled_punch(action, friday_at(time), &work_day, state);
        let late_skip = |reason| PunchDecision {
            outcome: PunchOutcome::Skip(reason),
            is_catch_up: true,
        };
        assert_eq!(
            decide_with(PunchAction::In, "11:00", Some(TodayState::ClockedIn)),
            skip(SkipReason::AlreadyClockedIn)
        );
        assert_eq!(
            decide_with(PunchAction::In, "11:30", Some(TodayState::ClockedIn)),
            late_skip(SkipReason::AlreadyClockedIn)
        );
        assert_eq!(
            decide_with(PunchAction::In, "11:00", Some(TodayState::ClockedOut)),
            ON_TIME
        );
        for state in [TodayState::ClockedOut, TodayState::NotStarted] {
            assert_eq!(
                decide_with(PunchAction::Out, "21:00", Some(state)),
                late_skip(SkipReason::NotClockedIn)
            );
        }
        assert_eq!(
            decide_with(PunchAction::In, "11:05", None),
            PunchDecision {
                outcome: PunchOutcome::KekaStateUnknown,
                is_catch_up: true
            }
        );
        assert_eq!(
            decide_with(PunchAction::In, "21:00", None),
            skip(SkipReason::WorkdayEnded(
                work_day.schedule.out_time.unwrap()
            )),
            "a local skip needs no Keka state"
        );
    }

    #[test]
    fn unparsable_schedule_falls_back_to_nine_to_six() {
        for (in_setting, out_setting) in [("abc", "09:00:00"), ("", " ")] {
            assert_eq!(
                gates(in_setting, out_setting).schedule,
                gates("09:00", "18:00").schedule
            );
        }
        assert_eq!(
            WorkSchedule::from_settings(None, None),
            gates(" 9 : 0 ", "18:00").schedule
        );
    }

    #[test]
    fn overnight_or_impossible_schedule_lets_every_punch_through_even_on_weekends() {
        let saturday_morning = friday_at("03:00") + TimeDelta::days(1);
        for (in_setting, out_setting) in
            [("22:00", "06:00"), ("25:00", "18:00"), ("09:75", "18:00")]
        {
            let decision = decide(
                PunchAction::In,
                saturday_morning,
                &gates(in_setting, out_setting),
            );
            assert_eq!(
                decision.outcome,
                PunchOutcome::Punch,
                "{in_setting}-{out_setting}"
            );
        }
        assert_eq!(
            decide(
                PunchAction::In,
                friday_at("23:00"),
                &gates("25:00", "18:00")
            ),
            ON_TIME,
            "no due time, no catch-up"
        );
    }
}
