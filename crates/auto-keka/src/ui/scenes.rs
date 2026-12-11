// In-memory states for `--snap --scene NAME` and the headless tests; nothing here reads a file.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use keka_domain::history::{HistoryEntry, HistoryKind};
use keka_domain::stats::{build_week_strip, compute_attendance_stats};
use keka_domain::time_off::{TimeOff, TimeOffKind};
use rune::TextEdit;

use super::state::{License, OnboardingStep, SessionExpiry, Status, UiState};

pub type Scene = (&'static str, fn(&mut UiState));

pub const SCENES: &[Scene] = &[
    ("license", show_license_gate),
    ("setup", show_setup),
    ("onboarding", show_onboarding),
    ("onboarding-sign-in", |state| {
        show_onboarding(state);
        state.onboarding_step = OnboardingStep::SignIn;
    }),
    ("onboarding-schedule", |state| {
        show_onboarding(state);
        state.onboarding_step = OnboardingStep::Schedule;
    }),
    ("onboarding-done", |state| {
        show_dashboard(state);
        state.onboarding_step = OnboardingStep::AllSet;
    }),
    ("main", show_dashboard),
    ("main-alerts", show_alerts),
    ("settings", |state| {
        show_dashboard(state);
        state.settings_open = true;
    }),
];

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, 0))
        .unwrap_or_default()
}

#[must_use]
pub fn fixture_now() -> NaiveDateTime {
    at(2026, 12, 10, 14, 30)
}

fn history_entry(moment: NaiveDateTime, kind: HistoryKind, message: &str) -> HistoryEntry {
    HistoryEntry {
        timestamp_ms: moment.and_utc().timestamp_millis(),
        time: moment.format("%H:%M").to_string(),
        date: moment.format("%Y-%m-%d").to_string(),
        kind,
        message: message.to_owned(),
    }
}

fn fixture_history() -> Vec<HistoryEntry> {
    vec![
        history_entry(
            at(2026, 12, 7, 9, 0),
            HistoryKind::In,
            "Clocked in (scheduled)",
        ),
        history_entry(
            at(2026, 12, 7, 18, 5),
            HistoryKind::Out,
            "Clocked out (scheduled)",
        ),
        history_entry(
            at(2026, 12, 8, 9, 12),
            HistoryKind::In,
            "Clocked in (scheduled)",
        ),
        history_entry(
            at(2026, 12, 8, 18, 0),
            HistoryKind::Out,
            "Clocked out (scheduled)",
        ),
        history_entry(
            at(2026, 12, 8, 21, 40),
            HistoryKind::Info,
            "Time off added · 2026-12-11 (holiday)",
        ),
        history_entry(
            at(2026, 12, 9, 9, 1),
            HistoryKind::In,
            "Clocked in (scheduled)",
        ),
        history_entry(
            at(2026, 12, 10, 9, 2),
            HistoryKind::In,
            "Clocked in (scheduled)",
        ),
    ]
}

#[must_use]
pub fn fixture_status() -> Status {
    let now = fixture_now();
    let history = fixture_history();
    let schedule_in = NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default();
    Status {
        license: License::Active {
            holder: "Test User".to_owned(),
        },
        is_browser_ready: true,
        tenant_url: "https://acme.keka.com".to_owned(),
        has_session: true,
        is_onboarded: true,
        schedule_in,
        schedule_out: NaiveTime::from_hms_opt(18, 0, 0).unwrap_or_default(),
        clocked_in_at: Some(at(2026, 12, 10, 9, 2)),
        clocked_out_at: None,
        is_clocked_in_per_history: true,
        session_expiry: Some(SessionExpiry::DevicePass(now + TimeDelta::days(8))),
        week: build_week_strip(&history, now.date()),
        stats: compute_attendance_stats(&history, schedule_in, now.date()),
        activity: history.iter().rev().cloned().collect(),
        is_paused: false,
        time_off: vec![TimeOff {
            date: "2026-12-11".to_owned(),
            kind: TimeOffKind::Holiday,
            note: String::new(),
        }],
        last_failure: None,
        unclosed_day: NaiveDate::from_ymd_opt(2026, 12, 9),
    }
}

fn show_status(state: &mut UiState, status: Status) {
    state.now = fixture_now();
    state.show_status(status);
}

fn show_license_gate(state: &mut UiState) {
    show_status(
        state,
        Status {
            license: License::Missing {
                machine_id: Some("942554309c90e81d".to_owned()),
            },
            ..fixture_status()
        },
    );
}

fn show_setup(state: &mut UiState) {
    show_status(
        state,
        Status {
            is_browser_ready: false,
            is_onboarded: false,
            has_session: false,
            ..fixture_status()
        },
    );
}

fn show_onboarding(state: &mut UiState) {
    show_status(
        state,
        Status {
            is_onboarded: false,
            has_session: false,
            tenant_url: String::new(),
            ..fixture_status()
        },
    );
    state.tenant_url = TextEdit::new("https://acme.keka.com");
}

fn show_dashboard(state: &mut UiState) {
    show_status(state, fixture_status());
}

fn show_alerts(state: &mut UiState) {
    let failure = history_entry(
        at(2026, 12, 9, 18, 2),
        HistoryKind::Info,
        "Auto clock-out FAILED — session expired, sign in again",
    );
    show_status(
        state,
        Status {
            is_paused: true,
            last_failure: Some(failure),
            ..fixture_status()
        },
    );
    state.needs_sign_in = true;
    state.update_available = Some("2.0.1".to_owned());
}
