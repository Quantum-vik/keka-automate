use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::NaiveDateTime;
use keka_app::AppError;
use keka_app::ports::KekaApi;
use keka_domain::attendance::{CaptureScheme, DaySummary};
use keka_domain::session::AccessToken;
use reqwest::header::{HeaderMap, HeaderValue, ORIGIN, REFERER};
use reqwest::{Client, StatusCode, Url, redirect};
use serde::de::DeserializeOwned;
use tokio::net::TcpStream;
use tokio::time::{Instant, sleep, timeout};

use super::dto::ApiResponse;
use crate::store::session_file::read_session;

const CHROME_USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
                                 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const API_PATH: &str = "/k/attendance/api/mytime/attendance/";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const NETWORK_WAIT: Duration = Duration::from_mins(2);
const NETWORK_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const TOKEN_WAIT: Duration = Duration::from_mins(45);
const TOKEN_REREAD_INTERVAL: Duration = Duration::from_mins(1);

// Read-only: it never refreshes a token and never writes `session.json`.
#[derive(Debug)]
pub struct KekaClient {
    http: Client,
    tenant_origin: String,
    tenant_address: String,
    data_dir: PathBuf,
    token_wait_deadline: Instant,
}

impl KekaClient {
    pub fn new(tenant_url: &str, data_dir: &Path) -> io::Result<Self> {
        let tenant_url = Url::parse(tenant_url).map_err(|_| invalid_tenant_url())?;
        let host = tenant_url.host_str().ok_or_else(invalid_tenant_url)?;
        let port = tenant_url
            .port_or_known_default()
            .ok_or_else(invalid_tenant_url)?;
        let tenant_origin = tenant_url.origin().ascii_serialization();
        Ok(Self {
            http: build_http_client(&tenant_origin)?,
            tenant_address: format!("{host}:{port}"),
            tenant_origin,
            data_dir: data_dir.to_owned(),
            token_wait_deadline: Instant::now() + TOKEN_WAIT,
        })
    }

    // The window can't wait 45 minutes for 1.0.24 to save a fresh token; it asks for a sign-in.
    #[must_use]
    pub fn with_token_wait(self, token_wait: Duration) -> Self {
        Self {
            token_wait_deadline: Instant::now() + token_wait,
            ..self
        }
    }

    #[must_use]
    pub fn tenant_origin(&self) -> &str {
        &self.tenant_origin
    }

    // No lock: this client only reads, and 1.0.24 replaces the file atomically.
    fn read_tenant_storage_item(&self, name: &str) -> Option<String> {
        read_session(&self.data_dir)
            .ok()?
            .find_local_storage_value(&self.tenant_origin, name)
    }

    fn read_access_token(&self) -> Result<AccessToken, AppError> {
        self.read_tenant_storage_item("access_token")
            .map(AccessToken::new)
            .ok_or(AppError::NoAccessToken)
    }

    // 1.0.24 may store a fresh token meanwhile: re-read every minute, up to 45 min from creation.
    async fn wait_for_new_access_token(&self, rejected: &AccessToken) -> Option<AccessToken> {
        while Instant::now() + TOKEN_REREAD_INTERVAL <= self.token_wait_deadline {
            sleep(TOKEN_REREAD_INTERVAL).await;
            if let Ok(access_token) = self.read_access_token()
                && access_token != *rejected
            {
                return Some(access_token);
            }
        }
        None
    }

    async fn fetch_data<Data: DeserializeOwned>(&self, endpoint: &str) -> Result<Data, AppError> {
        let mut access_token = self.read_access_token()?;
        loop {
            match self.fetch_data_with(endpoint, &access_token).await {
                Err(AppError::Unauthorized) => {
                    access_token = self
                        .wait_for_new_access_token(&access_token)
                        .await
                        .ok_or(AppError::Unauthorized)?;
                }
                result => return result,
            }
        }
    }

    async fn fetch_data_with<Data: DeserializeOwned>(
        &self,
        endpoint: &str,
        access_token: &AccessToken,
    ) -> Result<Data, AppError> {
        let response = self
            .http
            .get(format!("{}{API_PATH}{endpoint}", self.tenant_origin))
            .bearer_auth(access_token.as_str())
            .send()
            .await
            .map_err(|error| describe_network_error(&error))?;
        match response.status() {
            StatusCode::UNAUTHORIZED => return Err(AppError::Unauthorized),
            StatusCode::FORBIDDEN => return Err(AppError::Forbidden),
            StatusCode::TOO_MANY_REQUESTS => return Err(AppError::RateLimited),
            status if status.is_server_error() => {
                return Err(AppError::Unavailable(format!("HTTP {}", status.as_u16())));
            }
            status if !status.is_success() => {
                return Err(AppError::UnexpectedShape(format!(
                    "HTTP {} from {endpoint}",
                    status.as_u16()
                )));
            }
            _ => {}
        }
        let body = response
            .bytes()
            .await
            .map_err(|error| describe_network_error(&error))?;
        // serde's message quotes the offending value, so only the endpoint is named.
        match serde_json::from_slice(&body) {
            Ok(ApiResponse {
                succeeded: true,
                data: Some(data),
            }) => Ok(data),
            Ok(_) => Err(AppError::UnexpectedShape(format!(
                "{endpoint} did not succeed"
            ))),
            Err(_) => Err(AppError::UnexpectedShape(format!(
                "{endpoint} has an unknown shape"
            ))),
        }
    }
}

// The gateway in front of Keka answers 403 to anything but a browser `User-Agent`.
pub(super) fn build_http_client(tenant_origin: &str) -> io::Result<Client> {
    let invalid_origin = |_| invalid_tenant_url();
    let mut headers = HeaderMap::new();
    headers.insert(
        ORIGIN,
        HeaderValue::from_str(tenant_origin).map_err(invalid_origin)?,
    );
    headers.insert(
        REFERER,
        HeaderValue::from_str(&format!("{tenant_origin}/")).map_err(invalid_origin)?,
    );
    install_ring_tls_provider();
    Client::builder()
        .user_agent(CHROME_USER_AGENT)
        .default_headers(headers)
        .timeout(REQUEST_TIMEOUT)
        // A redirect means the session went to the sign-in page: report it, don't follow it.
        .redirect(redirect::Policy::none())
        .build()
        .map_err(io::Error::other)
}

pub(crate) fn install_ring_tls_provider() {
    // Fails only when a provider is already installed, which is just as good.
    #[allow(
        deprecated,
        reason = "ring has no post-quantum key exchange; Keka doesn't need it"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn invalid_tenant_url() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "KEKA_BASE_URL is not a URL")
}

// A coarse kind only: reqwest's own message carries the URL.
pub(super) fn describe_network_error(error: &reqwest::Error) -> AppError {
    AppError::Unavailable(name_network_failure(error).to_owned())
}

pub(crate) fn name_network_failure(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "no connection"
    } else {
        "request failed"
    }
}

impl KekaApi for KekaClient {
    async fn summary(&self) -> Result<Vec<DaySummary>, AppError> {
        self.fetch_data("summary").await
    }

    async fn current_date(&self) -> Result<NaiveDateTime, AppError> {
        let keka_now: String = self.fetch_data("getcurrentdate").await?;
        keka_now.parse().map_err(|_| {
            AppError::UnexpectedShape("getcurrentdate is not a local date-time".to_owned())
        })
    }

    async fn capture_scheme(&self) -> Result<CaptureScheme, AppError> {
        self.fetch_data("attendancecapturescheme").await
    }

    // 1.0.24's `wait_for_network`: a run caught up on wake starts before Wi-Fi is back.
    async fn wait_for_network(&self) -> bool {
        let deadline = Instant::now() + NETWORK_WAIT;
        loop {
            let connection = timeout(
                NETWORK_RETRY_INTERVAL,
                TcpStream::connect(&self.tenant_address),
            );
            if matches!(connection.await, Ok(Ok(_))) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            sleep(NETWORK_RETRY_INTERVAL).await;
        }
    }

    // Keka's page stores it in unix ms.
    fn read_access_token_expiry_ms(&self) -> Option<i64> {
        self.read_tenant_storage_item("expires_at")?.parse().ok()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::TempDir;
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const TENANT: &str = "https://example.keka.com";

    fn store_access_token(data_dir: &Path, access_token: &str) {
        store_tenant_access_token(data_dir, TENANT, access_token);
    }

    fn store_tenant_access_token(data_dir: &Path, tenant_origin: &str, access_token: &str) {
        let session = json!({"origins": [{"origin": tenant_origin, "localStorage": [
            {"name": "access_token", "value": access_token}
        ]}]});
        fs::write(data_dir.join("session.json"), session.to_string()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_401_waits_for_a_different_stored_token_then_gives_up() {
        let data_dir = TempDir::new().unwrap();
        store_access_token(data_dir.path(), "rejected");
        let client = KekaClient::new(TENANT, data_dir.path()).unwrap();
        let rejected = AccessToken::new("rejected".to_owned());

        let started = Instant::now();
        let data_path = data_dir.path().to_owned();
        let writer = tokio::spawn(async move {
            sleep(Duration::from_secs(150)).await;
            store_access_token(&data_path, "\"fresh\"");
        });
        let fresh = client.wait_for_new_access_token(&rejected).await;
        assert_eq!(fresh, Some(AccessToken::new("fresh".to_owned())));
        assert_eq!(
            started.elapsed(),
            Duration::from_secs(180),
            "re-read every minute"
        );
        writer.await.unwrap();

        store_access_token(data_dir.path(), "rejected");
        assert_eq!(client.wait_for_new_access_token(&rejected).await, None);
        assert!(started.elapsed() <= TOKEN_WAIT, "never past 45 minutes");
    }

    #[tokio::test]
    async fn a_401_with_no_fresh_token_in_time_is_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let data_dir = TempDir::new().unwrap();
        store_tenant_access_token(data_dir.path(), &server.uri(), "rejected");
        let mut client = KekaClient::new(&server.uri(), data_dir.path()).unwrap();
        client.token_wait_deadline = Instant::now();
        assert_eq!(client.summary().await.unwrap_err(), AppError::Unauthorized);
    }
}
