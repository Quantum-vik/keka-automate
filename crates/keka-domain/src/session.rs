//! Credentials from the signed-in browser session. `Debug` never shows them.

use std::fmt;

/// A Keka API access token (a JWT).
#[derive(Clone, PartialEq, Eq)]
pub struct AccessToken(String);

impl AccessToken {
    /// Wraps a token read from `session.json`.
    #[must_use]
    pub fn new(access_token: String) -> Self {
        Self(access_token)
    }

    /// The token, for the `Authorization` header only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccessToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_token() {
        let access_token = AccessToken::new("secret-jwt".to_owned());
        assert!(!format!("{access_token:?}").contains("secret-jwt"));
    }
}
