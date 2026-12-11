use std::future::Future;

use chrono::NaiveDateTime;
use keka_domain::attendance::{CaptureScheme, DaySummary};
use keka_domain::session::{RefreshToken, TokenSet};

use crate::AppError;

pub trait KekaApi {
    fn summary(&self) -> impl Future<Output = Result<Vec<DaySummary>, AppError>> + Send;
    // Keka's local date and time, without a zone.
    fn current_date(&self) -> impl Future<Output = Result<NaiveDateTime, AppError>> + Send;
    fn capture_scheme(&self) -> impl Future<Output = Result<CaptureScheme, AppError>> + Send;
    fn wait_for_network(&self) -> impl Future<Output = bool> + Send;
    fn read_access_token_expiry_ms(&self) -> Option<i64>;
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
