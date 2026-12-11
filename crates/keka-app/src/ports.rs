use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime, NaiveTime};
use keka_domain::attendance::{CaptureScheme, DaySummary};
use keka_domain::history::HistoryEntry;
use keka_domain::punch::{PunchAction, PunchGates};
use keka_domain::session::{RefreshToken, TokenSet};

use crate::AppError;

pub trait KekaApi {
    fn summary(&self) -> impl Future<Output = Result<Vec<DaySummary>, AppError>> + Send;
    // Keka's local date and time, without a zone.
    fn current_date(&self) -> impl Future<Output = Result<NaiveDateTime, AppError>> + Send;
    fn capture_scheme(&self) -> impl Future<Output = Result<CaptureScheme, AppError>> + Send;
    fn wait_for_network(&self) -> impl Future<Output = bool> + Send;
    fn read_access_token_expiry_ms(&self) -> Option<i64>;
    fn ensure_web_clock_in_allowed(&self) -> Result<(), AppError>;
    // Only the HTTP status counts: `summary` is what shows whether the punch landed.
    fn send_web_clock_in(
        &self,
        action: PunchAction,
        punched_at: NaiveDateTime,
    ) -> impl Future<Output = Result<(), AppError>> + Send;
}

pub trait TokenEndpoint {
    // `expires_at_ms` counts from `now_ms`, so it and the stored-at keys share one clock reading.
    fn refresh(
        &self,
        refresh_token: &RefreshToken,
        now_ms: i64,
    ) -> impl Future<Output = Result<TokenSet, AppError>> + Send;
}

pub trait SessionRepo {
    // Holding it is the only way to call `write_tokens`; dropping it releases `session.lock`.
    type Lock: Send + 'static;
    fn acquire_session_lock(&self) -> impl Future<Output = Option<Self::Lock>> + Send;
    fn read_tokens(&self) -> Result<TokenSet, AppError>;
    fn write_tokens(
        &self,
        lock: &Self::Lock,
        tokens: &TokenSet,
        stored_at_ms: i64,
    ) -> Result<(), AppError>;
}

pub trait Clock {
    fn now(&self) -> DateTime<Local>;
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + Send;
}

pub trait Notifier {
    fn notify(&self, message: &str);
}

// Re-read between retries, so pausing or adding time off stops them.
pub trait PunchFiles {
    fn read_punch_gates(&self) -> PunchGates;
    fn append_history(&self, entry: &HistoryEntry);
    fn read_history(&self, max_entries: usize) -> Vec<HistoryEntry>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledSchedule {
    // Without lingering, the timers stop at logout and catch up at the next login.
    SystemdTimers { is_lingering: bool },
    Cron,
    LaunchAgents,
    ScheduledTasks,
}

// Blocking: these run the OS's own scheduler commands.
pub trait Scheduler {
    fn install_schedule(
        &self,
        in_time: NaiveTime,
        out_time: NaiveTime,
    ) -> Result<InstalledSchedule, AppError>;
    fn install_autostart(&self) -> Result<(), AppError>;
}

pub trait SettingsRepo {
    fn save_work_times(&self, in_time: &str, out_time: &str) -> Result<(), AppError>;
    // `None` until a schedule was saved.
    fn read_saved_work_times(&self) -> Option<(NaiveTime, NaiveTime)>;
}
