pub mod chrome_for_testing;
pub mod signin;

use std::fs;
use std::io;
use std::path::Path;

// Messages never carry a cookie, a token or a raw CDP or serde message: serde quotes values.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignInError {
    #[error("the sign-in window was closed")]
    Cancelled,
    #[error("no sign-in within {} minutes", signin::SIGN_IN_TIME_LIMIT.as_secs() / 60)]
    TimedOut,
    #[error("KEKA_BASE_URL is not a URL")]
    InvalidTenantUrl,
    #[error("could not download or start Chrome for Testing: {0}")]
    BrowserUnavailable(String),
    #[error("session.lock stayed busy; the sign-in was not saved")]
    SessionLockBusy,
    #[error("could not save session.json ({0})")]
    SaveSession(io::ErrorKind),
}

fn remove_dir_if_present(path: &Path) -> io::Result<()> {
    if let Err(error) = fs::remove_dir_all(path)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    Ok(())
}
