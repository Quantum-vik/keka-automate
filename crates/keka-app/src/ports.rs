//! What the services need from the outside world; `keka-infra` implements these, tests fake them.

use std::future::Future;

use chrono::NaiveDateTime;
use keka_domain::attendance::{CaptureScheme, DaySummary};

use crate::AppError;

/// Keka's attendance API, read-only.
pub trait KekaApi {
    /// `GET summary`: one row per day of the current period.
    fn summary(&self) -> impl Future<Output = Result<Vec<DaySummary>, AppError>> + Send;
    /// `GET getcurrentdate`: Keka's local date and time, no zone.
    fn current_date(&self) -> impl Future<Output = Result<NaiveDateTime, AppError>> + Send;
    /// `GET attendancecapturescheme`: whether web clock-in is allowed.
    fn capture_scheme(&self) -> impl Future<Output = Result<CaptureScheme, AppError>> + Send;
    /// True once Keka accepts a connection; false after 2 minutes without one.
    fn wait_for_network(&self) -> impl Future<Output = bool> + Send;
    /// When the stored access token expires, unix ms; `None` if unknown.
    fn read_access_token_expiry_ms(&self) -> Option<i64>;
}
