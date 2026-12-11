use std::io;

// Messages never carry a token or a response body: they end up in logs.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    #[error("no access token for the tenant in session.json")]
    NoAccessToken,
    #[error("no usable session for the tenant in session.json")]
    NoSession,
    #[error("Keka refused the refresh token: sign in to Keka again")]
    NeedsSignIn,
    // Refreshing without the lock could rotate the token twice and revoke the sign-in.
    #[error("session.lock stayed busy; the token was not refreshed")]
    SessionLockBusy,
    // The refresh already spent the old token, so a retry would only resend it.
    #[error("could not save the refreshed session.json ({0}): sign in to Keka again")]
    SaveSession(io::ErrorKind),
    #[error("Keka rejected the access token (401)")]
    Unauthorized,
    // The gateway in front of Keka, or a tenant policy.
    #[error("Keka refused the request (403)")]
    Forbidden,
    #[error("Keka is rate limiting (429)")]
    RateLimited,
    #[error("no network connection after 2 minutes")]
    NoNetwork,
    #[error("Keka is unreachable: {0}")]
    Unavailable(String),
    #[error("unexpected response: {0}")]
    UnexpectedShape(String),
    #[error("Keka's summary never showed the punch; check Keka")]
    PunchUnconfirmed,
    #[error("clock-in request not confirmed yet")]
    ClockInRequestUnconfirmed,
    #[error("Use 24-hour HH:MM, e.g. 09:00 and 18:00.")]
    InvalidWorkTime,
    #[error("could not save .env ({0})")]
    SaveSettings(io::ErrorKind),
    #[error("could not install the schedule: {0}")]
    InstallSchedule(String),
}

impl AppError {
    #[must_use]
    pub fn needs_user(&self) -> bool {
        matches!(
            self,
            Self::NoAccessToken | Self::NoSession | Self::NeedsSignIn | Self::SaveSession(_)
        )
    }

    // 1.0.24's contract: 2 when the user must sign in again, 1 when another run may succeed.
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        if self.needs_user() { 2 } else { 1 }
    }
}
