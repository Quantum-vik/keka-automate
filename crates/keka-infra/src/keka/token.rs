use std::io;

use keka_app::AppError;
use keka_app::ports::TokenEndpoint;
use keka_domain::session::{AccessToken, IdToken, RefreshToken, TokenSet};
use reqwest::{Client, StatusCode};
use serde::Deserialize;

use super::client::{build_http_client, describe_network_error};

pub const KEKA_TOKEN_URL: &str = "https://app.keka.com/connect/token";
// Keka's own web page's client id.
const KEKA_CLIENT_ID: &str = "987cc971-fc22-4454-99f9-16c078fa7ff6";

#[derive(Debug, Clone)]
pub struct TokenClient {
    http: Client,
    token_url: String,
}

// No `Debug`: it holds tokens.
#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    // Missing reads as 0, so the next run refreshes again.
    #[serde(default)]
    expires_in: i64,
}

impl TokenClient {
    pub fn new(token_url: &str, tenant_origin: &str) -> io::Result<Self> {
        Ok(Self {
            http: build_http_client(tenant_origin)?,
            token_url: token_url.to_owned(),
        })
    }
}

impl TokenEndpoint for TokenClient {
    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        now_ms: i64,
    ) -> Result<TokenSet, AppError> {
        let response = self
            .http
            .post(&self.token_url)
            .header("accept", "application/json")
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.as_str()),
                ("client_id", KEKA_CLIENT_ID),
            ])
            .send()
            .await
            .map_err(|error| describe_network_error(&error))?;
        match response.status() {
            StatusCode::OK => {}
            // A rejected refresh token never works on a retry; looping on it only risks a lockout.
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED => {
                return Err(AppError::NeedsSignIn);
            }
            StatusCode::FORBIDDEN => return Err(AppError::Forbidden),
            StatusCode::TOO_MANY_REQUESTS => return Err(AppError::RateLimited),
            status if status.is_server_error() => {
                return Err(AppError::Unavailable(format!("HTTP {}", status.as_u16())));
            }
            status => {
                return Err(AppError::UnexpectedShape(format!(
                    "HTTP {} from the token endpoint",
                    status.as_u16()
                )));
            }
        }
        let body = response
            .bytes()
            .await
            .map_err(|error| describe_network_error(&error))?;
        // After a 200 the old refresh token is spent: a reply without new tokens needs a sign-in.
        let tokens: TokenResponse =
            serde_json::from_slice(&body).map_err(|_| AppError::NeedsSignIn)?;
        let non_empty = |token: Option<String>| token.filter(|token| !token.is_empty());
        let (Some(access_token), Some(new_refresh_token)) = (
            non_empty(tokens.access_token),
            non_empty(tokens.refresh_token),
        ) else {
            return Err(AppError::NeedsSignIn);
        };
        Ok(TokenSet {
            access_token: AccessToken::new(access_token),
            refresh_token: Some(RefreshToken::new(new_refresh_token)),
            id_token: non_empty(tokens.id_token).map(IdToken::new),
            expires_at_ms: now_ms.saturating_add(tokens.expires_in.saturating_mul(1000)),
        })
    }
}
