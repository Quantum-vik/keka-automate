//! What can go wrong in a service. Messages never carry a token or a response body.

/// A service failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppError {
    /// `session.json` is missing or holds no access token for the tenant: sign in again.
    #[error("no access token for the tenant in session.json")]
    NoAccessToken,
    /// 401: Keka rejected the token.
    #[error("Keka rejected the access token (401)")]
    Unauthorized,
    /// 403: the gateway in front of Keka, or a tenant policy, refused the request.
    #[error("Keka refused the request (403)")]
    Forbidden,
    /// 429: too many requests.
    #[error("Keka is rate limiting (429)")]
    RateLimited,
    /// Keka accepted no connection for 2 minutes (1.0.24's `wait_for_network`).
    #[error("no network connection after 2 minutes")]
    NoNetwork,
    /// A 5xx, a timeout or no connection: worth retrying.
    #[error("Keka is unreachable: {0}")]
    Unavailable(String),
    /// Any other status, or a body that isn't the shape 2.0 knows: Keka's API changed.
    #[error("unexpected response: {0}")]
    UnexpectedShape(String),
}
