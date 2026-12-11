use std::path::Path;
use std::time::{Duration, SystemTime};

use chrono::{
    DateTime, Datelike as _, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone as _,
    Utc,
};
use keka_domain::attendance::TodayState;
use keka_domain::history::{HistoryEntry, HistoryKind};
use keka_domain::license::{PUBLIC_KEY, verify_license_key};
use keka_domain::punch::{PunchAction, WorkSchedule};
use keka_domain::stats::{
    AttendanceStats, WeekDay, build_week_strip, compute_attendance_stats, find_last_punch_failure,
    find_unclosed_workday,
};
use keka_domain::time_off::{TimeOff, TimeOffKind};
use keka_infra::browser::chrome_for_testing::{Platform, chrome_executable_path};
use keka_infra::os::machine_id::read_machine_id;
use keka_infra::store::session_file::{StorageState, read_session};
use keka_infra::store::{
    self, env_file::read_env_file, history_file::read_history, time_off_file::read_time_off,
};
use rune::{TextEdit, Tx};
use url::Url;

use super::commands::{Command, CommandSender, Outcome};
use super::gates::{Screen, choose_screen};

const ACTIVITY_ROWS: usize = 12;
const TOAST_SECONDS: f64 = 3.4;
const HISTORY_LINES: usize = 200;
const REMEMBER_DEVICE_COOKIE: &str = "Identity.TwoFactorRememberMe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum License {
    Active { holder: String },
    Missing { machine_id: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionExpiry {
    // Keka's two-factor remember-me cookie: sign-ins without a one-time code until then.
    DevicePass(NaiveDateTime),
    AccessToken(NaiveDateTime),
}

// What the files in the data folder say; `read_status` builds it off the UI thread.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts from separate files"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub license: License,
    pub is_browser_ready: bool,
    pub tenant_url: String,
    pub has_session: bool,
    pub is_onboarded: bool,
    pub schedule_in: NaiveTime,
    pub schedule_out: NaiveTime,
    pub clocked_in_at: Option<NaiveDateTime>,
    pub clocked_out_at: Option<NaiveDateTime>,
    pub is_clocked_in_per_history: bool,
    pub session_expiry: Option<SessionExpiry>,
    pub week: [WeekDay; 5],
    pub stats: AttendanceStats,
    pub activity: Vec<HistoryEntry>,
    pub is_paused: bool,
    pub time_off: Vec<TimeOff>,
    pub last_failure: Option<HistoryEntry>,
    pub unclosed_day: Option<NaiveDate>,
}

impl Status {
    #[must_use]
    pub fn is_licensed(&self) -> bool {
        matches!(self.license, License::Active { .. })
    }

    #[must_use]
    pub fn time_off_on(&self, date: NaiveDate) -> Option<&TimeOff> {
        let date = date.format("%Y-%m-%d").to_string();
        self.time_off.iter().find(|entry| entry.date == date)
    }

    // Chrome for Testing is only needed to sign in, so an onboarded install never waits for it.
    #[must_use]
    pub fn needs_browser_setup(&self) -> bool {
        self.is_licensed() && !self.is_browser_ready && !self.is_onboarded
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingStep {
    Account,
    SignIn,
    Schedule,
    AllSet,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub text: String,
    pub is_error: bool,
    // A toast on the dashboard hides; a first-run page keeps its error inline until the next try.
    pub hides_at: Option<f64>,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent window facts, not modes"
)]
#[derive(Debug, Clone)]
pub struct UiState {
    pub status: Option<Status>,
    pub keka_today: Option<TodayState>,
    pub needs_sign_in: bool,
    pub update_available: Option<String>,
    pub now: NaiveDateTime,
    pub commands: Option<CommandSender>,
    pub running: Vec<Command>,
    pub notice: Option<Notice>,
    pub settings_open: bool,
    pub has_tray_icon: bool,
    pub is_quitting: bool,
    pub onboarding_step: OnboardingStep,
    pub license_key: TextEdit,
    pub tenant_url: TextEdit,
    pub in_time: TextEdit,
    pub out_time: TextEdit,
    pub time_off_date: TextEdit,
    pub time_off_kind: TimeOffKind,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            status: None,
            keka_today: None,
            needs_sign_in: false,
            update_available: None,
            now: NaiveDateTime::default(),
            commands: None,
            running: Vec::new(),
            notice: None,
            settings_open: false,
            has_tray_icon: false,
            is_quitting: false,
            onboarding_step: OnboardingStep::Account,
            license_key: TextEdit::default(),
            tenant_url: TextEdit::default(),
            in_time: TextEdit::default(),
            out_time: TextEdit::default(),
            time_off_date: TextEdit::default(),
            time_off_kind: TimeOffKind::Leave,
        }
    }
}

impl UiState {
    pub fn send(&mut self, command: Command) {
        let Some(commands) = &self.commands else {
            return;
        };
        if !self.running.contains(&command) && commands.send(command.clone()).is_ok() {
            self.running.push(command);
        }
    }

    #[must_use]
    pub fn is_running(&self, command: &Command) -> bool {
        self.running.contains(command)
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        !self.running.is_empty()
    }

    #[must_use]
    pub fn is_clocked_in(&self) -> bool {
        match self.keka_today {
            Some(today) => today == TodayState::ClockedIn,
            None => self
                .status
                .as_ref()
                .is_some_and(|status| status.is_clocked_in_per_history),
        }
    }

    // A punch, a Keka read or a sign-in still running would die with the runtime.
    #[must_use]
    pub fn has_unfinished_work(&self) -> bool {
        self.running.iter().any(|command| {
            matches!(
                command,
                Command::Punch(_) | Command::Refresh | Command::SignIn
            )
        })
    }

    pub fn request_quit(&mut self, tx: &mut Tx) {
        self.is_quitting = true;
        if !self.has_unfinished_work() {
            tx.quit();
        }
    }

    pub fn apply_outcome(&mut self, command: &Command, outcome: Outcome, tx: &mut Tx) {
        if let Some(index) = self.running.iter().position(|running| running == command) {
            self.running.remove(index);
        }
        match outcome {
            Outcome::Done => {
                if matches!(command, Command::SaveTenantUrl(_))
                    && self.onboarding_step == OnboardingStep::Account
                {
                    self.onboarding_step = OnboardingStep::SignIn;
                }
            }
            Outcome::Notice(text) => self.show_notice(text, false, tx),
            Outcome::ScheduleSaved { warning } => {
                if self.onboarding_step == OnboardingStep::Schedule {
                    self.onboarding_step = OnboardingStep::AllSet;
                    if let Some(warning) = warning {
                        self.show_notice(warning, false, tx);
                    }
                } else {
                    let notice = warning.map_or_else(
                        || "Schedule saved".to_owned(),
                        |warning| format!("Schedule saved. {warning}"),
                    );
                    self.show_notice(notice, false, tx);
                }
            }
            Outcome::Punched(action) => {
                let (today, told) = match action {
                    PunchAction::In => (TodayState::ClockedIn, "Clocked in"),
                    PunchAction::Out => (TodayState::ClockedOut, "Clocked out"),
                };
                self.keka_today = Some(today);
                self.show_notice(told.to_owned(), false, tx);
            }
            Outcome::Failed(text) => self.show_notice(text, true, tx),
            Outcome::ReadToday(today) => {
                self.keka_today = Some(today);
                self.needs_sign_in = false;
            }
            Outcome::NeedsSignIn => self.needs_sign_in = true,
            Outcome::SignedIn => {
                self.show_notice("Signed in to Keka".to_owned(), false, tx);
                self.needs_sign_in = false;
                if self.onboarding_step == OnboardingStep::SignIn {
                    self.onboarding_step = OnboardingStep::Schedule;
                }
                if choose_screen(self) == Screen::Main {
                    self.send(Command::Refresh);
                }
            }
        }
        if self.is_quitting && !self.has_unfinished_work() {
            tx.quit();
        }
    }

    fn show_notice(&mut self, text: String, is_error: bool, tx: &mut Tx) {
        let is_toast = choose_screen(self) == Screen::Main;
        if is_toast {
            tx.wake_after(Duration::from_secs_f64(TOAST_SECONDS));
        }
        self.notice = Some(Notice {
            text,
            is_error,
            hides_at: is_toast.then(|| tx.clock() + TOAST_SECONDS),
        });
    }

    // Arriving at a gate starts its work: Setup downloads the browser, the dashboard asks Keka.
    pub fn show_status(&mut self, status: Status) {
        if self.tenant_url.text.is_empty() {
            self.tenant_url = TextEdit::new(status.tenant_url.clone());
        }
        if self.status.is_none() {
            self.in_time = TextEdit::new(status.schedule_in.format("%H:%M").to_string());
            self.out_time = TextEdit::new(status.schedule_out.format("%H:%M").to_string());
        }
        let previous_screen = choose_screen(self);
        self.status = Some(status);
        match choose_screen(self) {
            screen if screen == previous_screen => {}
            Screen::Setup => self.send(Command::InstallBrowser),
            Screen::Main => self.send(Command::Refresh),
            _ => {}
        }
    }
}

pub fn read_status(data_dir: &Path, browsers_dir: &Path, now: NaiveDateTime) -> Status {
    let env_file = read_env_file(data_dir).unwrap_or_default();
    let tenant_url = env_file
        .setting_with_env_override("KEKA_BASE_URL")
        .unwrap_or_default();
    let schedule =
        WorkSchedule::from_settings(env_file.get("KEKA_IN_TIME"), env_file.get("KEKA_OUT_TIME"));
    let history = read_history(data_dir, HISTORY_LINES);
    let today = now.date();
    let today_text = today.format("%Y-%m-%d").to_string();
    let punched_today = || {
        history
            .iter()
            .filter(|entry| entry.date == today_text && entry.kind != HistoryKind::Info)
    };
    let punch_time =
        |entry: &HistoryEntry| to_local_time(DateTime::from_timestamp_millis(entry.timestamp_ms));
    let clocked_in_at = punched_today()
        .find(|entry| entry.kind == HistoryKind::In)
        .and_then(punch_time);
    let clocked_out_at = punched_today()
        .rfind(|entry| entry.kind == HistoryKind::Out)
        .and_then(punch_time);
    let is_clocked_in_per_history =
        punched_today().next_back().map(|entry| entry.kind) == Some(HistoryKind::In);
    let session = read_session(data_dir).ok();
    let tenant_origin = Url::parse(&tenant_url)
        .ok()
        .map(|tenant_url| tenant_url.origin().ascii_serialization());
    let read_tenant_value = |name: &str| {
        session
            .as_ref()?
            .find_local_storage_value(tenant_origin.as_deref()?, name)
    };
    let has_session = read_tenant_value("refresh_token").is_some();
    let session_expiry = session
        .as_ref()
        .and_then(read_device_pass_expiry)
        .map(SessionExpiry::DevicePass)
        .or_else(|| {
            let expires_at_ms = read_tenant_value("expires_at")?.parse().ok()?;
            to_local_time(DateTime::from_timestamp_millis(expires_at_ms))
                .map(SessionExpiry::AccessToken)
        });
    let schedule_in = schedule.in_time.unwrap_or_default();
    Status {
        license: read_license(data_dir, now),
        is_browser_ready: Platform::current()
            .is_some_and(|platform| chrome_executable_path(browsers_dir, platform).is_file()),
        is_onboarded: env_file.get("KEKA_ONBOARDED") == Some("1")
            || (!tenant_url.is_empty() && has_session),
        tenant_url,
        has_session,
        schedule_in,
        schedule_out: schedule.out_time.unwrap_or_default(),
        clocked_in_at,
        clocked_out_at,
        is_clocked_in_per_history,
        session_expiry,
        week: build_week_strip(&history, today),
        stats: compute_attendance_stats(&history, schedule_in, today),
        activity: history.iter().rev().take(ACTIVITY_ROWS).cloned().collect(),
        is_paused: store::is_paused(data_dir),
        time_off: read_time_off(data_dir),
        last_failure: find_last_punch_failure(&history, store::read_dismissed_failure_ms(data_dir))
            .cloned(),
        unclosed_day: find_unclosed_workday(&history, today),
    }
}

fn read_license(data_dir: &Path, now: NaiveDateTime) -> License {
    let machine_id = read_machine_id();
    let checked_at = Local
        .from_local_datetime(&now)
        .earliest()
        .map_or_else(SystemTime::now, SystemTime::from);
    store::read_license_key(data_dir)
        .and_then(|license_key| {
            verify_license_key(&license_key, &PUBLIC_KEY, machine_id.as_ref(), checked_at)
        })
        .map_or_else(
            || License::Missing {
                machine_id: machine_id.map(|id| id.to_string()),
            },
            |claims| License::Active {
                holder: claims.name,
            },
        )
}

fn to_local_time(stamped_at: Option<DateTime<Utc>>) -> Option<NaiveDateTime> {
    stamped_at.map(|stamped_at| stamped_at.with_timezone(&Local).naive_local())
}

// Playwright stores a cookie's `expires` as float seconds.
#[allow(
    clippy::cast_possible_truncation,
    reason = "cookie expiries are whole seconds well inside i64"
)]
fn read_device_pass_expiry(session: &StorageState) -> Option<NaiveDateTime> {
    let expires_secs = session
        .cookies
        .iter()
        .find(|cookie| cookie.name == REMEMBER_DEVICE_COOKIE)?
        .other_fields
        .get("expires")?
        .as_f64()
        .filter(|expires_secs| *expires_secs > 0.0)?;
    to_local_time(DateTime::from_timestamp(expires_secs as i64, 0))
}

#[must_use]
pub fn days_until(moment: NaiveDateTime, now: NaiveDateTime) -> i64 {
    (moment - now).num_days().clamp(0, 14)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Live,
    Out,
    Overdue,
    Carried,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextPunch {
    pub action: PunchAction,
    pub due_at: NaiveDateTime,
    pub is_overdue: bool,
}

// The hero's reading of today, ported from 1.0.24's `render()`; `mark` is its one mode.
#[allow(
    clippy::struct_excessive_bools,
    reason = "facts the widgets read, not modes"
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Today {
    pub mark: Mark,
    pub is_clocked_in: bool,
    pub is_live: bool,
    pub is_carried: bool,
    pub has_clocked_out_after_in: bool,
    pub worked: Option<TimeDelta>,
    pub is_start_unknown: bool,
    pub next_punch: NextPunch,
}

impl UiState {
    #[must_use]
    pub fn summarize_today(&self, status: &Status) -> Today {
        let now = self.now;
        let is_clocked_in = self.is_clocked_in();
        let is_expired = self.needs_sign_in || !status.has_session;
        let is_live = is_clocked_in && !is_expired;
        let clocked_in_at = status.clocked_in_at;
        let is_carried = is_live && clocked_in_at.is_none() && status.unclosed_day.is_some();
        let has_clocked_out_after_in = status
            .clocked_out_at
            .is_some_and(|clocked_out_at| Some(clocked_out_at) > clocked_in_at);
        let scheduled_out = now.date().and_time(status.schedule_out);
        let work_end = clocked_in_at.and_then(|_| {
            if is_live {
                Some(now)
            } else if has_clocked_out_after_in {
                status.clocked_out_at
            } else {
                is_clocked_in.then(|| now.min(scheduled_out))
            }
        });
        let next_punch =
            self.find_next_punch(status, is_live, is_carried, has_clocked_out_after_in);
        let mark = if is_expired {
            Mark::Expired
        } else if next_punch.is_overdue && !status.is_paused {
            Mark::Overdue
        } else if is_carried {
            Mark::Carried
        } else if is_live {
            Mark::Live
        } else {
            Mark::Out
        };
        Today {
            mark,
            is_clocked_in,
            is_live,
            is_carried,
            has_clocked_out_after_in,
            worked: clocked_in_at.zip(work_end).map(|(start, end)| end - start),
            is_start_unknown: is_live && clocked_in_at.is_none() && !is_carried,
            next_punch,
        }
    }

    fn find_next_punch(
        &self,
        status: &Status,
        is_live: bool,
        is_carried: bool,
        has_clocked_out_after_in: bool,
    ) -> NextPunch {
        let now = self.now;
        let today = now.date();
        let scheduled_in = today.and_time(status.schedule_in);
        let scheduled_out = today.and_time(status.schedule_out);
        let punches_today =
            today.weekday().number_from_monday() <= 5 && status.time_off_on(today).is_none();
        let clock_out = |is_overdue| NextPunch {
            action: PunchAction::Out,
            due_at: scheduled_out,
            is_overdue,
        };
        if is_live && now < scheduled_out && punches_today {
            clock_out(false)
        } else if is_live && !is_carried && punches_today && !has_clocked_out_after_in {
            clock_out(true)
        } else if now < scheduled_in && punches_today {
            NextPunch {
                action: PunchAction::In,
                due_at: scheduled_in,
                is_overdue: false,
            }
        } else {
            let next_workday = today
                .iter_days()
                .skip(1)
                .find(|day| day.weekday().number_from_monday() <= 5)
                .unwrap_or(today);
            NextPunch {
                action: PunchAction::In,
                due_at: next_workday.and_time(status.schedule_in),
                is_overdue: false,
            }
        }
    }
}
