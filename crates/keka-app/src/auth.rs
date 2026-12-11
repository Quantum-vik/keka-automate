use std::time::Duration;

use chrono::Utc;
use keka_domain::session::{AccessToken, TokenSet, needs_refresh};

use crate::AppError;
use crate::ports::{SessionRepo, TokenEndpoint};

const SAVE_RETRIES: u32 = 3;
const SAVE_RETRY_INTERVAL: Duration = Duration::from_millis(333);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshPolicy {
    WhenDue,
    Always,
}

pub async fn obtain_access_token<Session, Endpoint>(
    session: &Session,
    token_endpoint: &Endpoint,
    policy: RefreshPolicy,
) -> Result<AccessToken, AppError>
where
    Session: SessionRepo + Clone + Send + Sync + 'static,
    Endpoint: TokenEndpoint + Clone + Send + Sync + 'static,
{
    let is_due = |tokens: &TokenSet| {
        policy == RefreshPolicy::Always
            || needs_refresh(tokens.expires_at_ms, Utc::now().timestamp_millis())
    };
    let stored = session.read_tokens()?;
    if !is_due(&stored) {
        return Ok(stored.access_token);
    }
    // Two processes rotating one refresh token can revoke the sign-in.
    let lock = session
        .acquire_session_lock()
        .await
        .ok_or(AppError::SessionLockBusy)?;
    // Another process may have refreshed while this one waited for the lock.
    let stored_under_lock = session.read_tokens()?;
    if !is_due(&stored_under_lock) {
        return Ok(stored_under_lock.access_token);
    }
    refresh_holding_lock(session, token_endpoint, lock, stored_under_lock)
        .await
        .map(|(_lock, access_token)| access_token)
}

// Its own task, so cancelling the caller can't drop the rotated tokens before they're saved; the
// lock comes back with the new token.
pub async fn refresh_holding_lock<Session, Endpoint>(
    session: &Session,
    token_endpoint: &Endpoint,
    lock: Session::Lock,
    stored: TokenSet,
) -> Result<(Session::Lock, AccessToken), AppError>
where
    Session: SessionRepo + Clone + Send + Sync + 'static,
    Endpoint: TokenEndpoint + Clone + Send + Sync + 'static,
{
    let refresh_token = stored.refresh_token.ok_or(AppError::NoSession)?;
    let session = session.clone();
    let token_endpoint = token_endpoint.clone();
    let refresh_and_save = tokio::spawn(async move {
        let now_ms = Utc::now().timestamp_millis();
        let refreshed = token_endpoint.refresh(&refresh_token, now_ms).await?;
        let mut saved = session.write_tokens(&lock, &refreshed, now_ms);
        for _ in 0..SAVE_RETRIES {
            if saved.is_ok() {
                break;
            }
            tokio::time::sleep(SAVE_RETRY_INTERVAL).await;
            saved = session.write_tokens(&lock, &refreshed, now_ms);
        }
        saved.map(|()| (lock, refreshed.access_token))
    });
    refresh_and_save
        .await
        .unwrap_or(Err(AppError::SaveSession(std::io::ErrorKind::Other)))
}
