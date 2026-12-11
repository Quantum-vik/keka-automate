use std::fmt;

const REFRESH_MARGIN_MS: i64 = 10 * 60 * 1000;

macro_rules! redacted_token {
    ($name:ident) => {
        #[derive(Clone, PartialEq, Eq)]
        pub struct $name(String);

        impl $name {
            #[must_use]
            pub fn new(token: String) -> Self {
                Self(token)
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(<redacted>)"))
            }
        }
    };
}

redacted_token!(AccessToken);
// Keka rotates it on every refresh; sending a used one again may revoke the whole sign-in.
redacted_token!(RefreshToken);
redacted_token!(IdToken);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSet {
    pub access_token: AccessToken,
    // A fresh access token stays usable without one.
    pub refresh_token: Option<RefreshToken>,
    pub id_token: Option<IdToken>,
    pub expires_at_ms: i64,
}

#[must_use]
pub fn needs_refresh(expires_at_ms: i64, now_ms: i64) -> bool {
    expires_at_ms.saturating_sub(now_ms) <= REFRESH_MARGIN_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_a_token() {
        let token_set = TokenSet {
            access_token: AccessToken::new("secret-jwt".to_owned()),
            refresh_token: Some(RefreshToken::new("secret-refresh".to_owned())),
            id_token: Some(IdToken::new("secret-id".to_owned())),
            expires_at_ms: 1,
        };
        let debug_text = format!("{token_set:?}");
        for secret in ["secret-jwt", "secret-refresh", "secret-id"] {
            assert!(!debug_text.contains(secret), "{secret}");
        }
    }

    #[test]
    fn refreshes_with_ten_minutes_or_less_left() {
        let now_ms = 1_796_900_000_000;
        assert!(needs_refresh(now_ms + REFRESH_MARGIN_MS, now_ms));
        assert!(!needs_refresh(now_ms + REFRESH_MARGIN_MS + 1, now_ms));
        assert!(needs_refresh(0, now_ms), "an unknown expiry refreshes");
    }
}
