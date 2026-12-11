#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Local, Utc};
use keka_app::AppError;
use keka_app::auth::{RefreshPolicy, obtain_access_token};
use keka_app::shadow::record_scheduled_punch;
use keka_domain::punch::{PunchAction, PunchGates, WorkSchedule};
use keka_infra::keka::{KekaClient, TokenClient};
use keka_infra::store::lock::SessionLock;
use keka_infra::store::session_file::TenantSession;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{body_string_contains, header, header_regex, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TENANT: &str = "https://example.keka.com";
const TOKEN_PATH: &str = "/connect/token";
// JWT-shaped (`exp` 2100-01-01), so 1.0.24's `session_health` can read it.
const NEW_ACCESS_TOKEN: &str = "e30.eyJleHAiOjQxMDI0NDQ4MDB9.new-access";
const NEW_ID_TOKEN: &str = "e30.eyJleHAiOjQxMDI0NDQ4MDB9.new-id";
const DAY_MS: i64 = 86_400_000;

fn repo_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

// Adds an item and a field 2.0 doesn't know, to show a rewrite keeps them.
fn store_session(data_dir: &Path, tenant_origin: &str, expires_at_ms: i64) -> Value {
    let mut session = read_json(&repo_path("fixtures/samples/session.json"));
    session["unknownTop"] = json!(true);
    let origin = &mut session["origins"][0];
    origin["origin"] = json!(tenant_origin);
    set_storage_value(origin, "expires_at", &expires_at_ms.to_string());
    let local_storage = origin["localStorage"].as_array_mut().unwrap();
    local_storage.push(json!({"name": "keka_theme", "value": "dark", "unknownItem": 1}));
    fs::write(data_dir.join("session.json"), session.to_string()).unwrap();
    session
}

fn set_storage_value(origin: &mut Value, name: &str, value: &str) {
    let local_storage = origin["localStorage"].as_array_mut().unwrap();
    let item = local_storage
        .iter_mut()
        .find(|item| item["name"] == name)
        .unwrap();
    item["value"] = json!(value);
}

fn storage_value(session: &Value, name: &str) -> String {
    let local_storage = session["origins"][0]["localStorage"].as_array().unwrap();
    let item = local_storage.iter().find(|item| item["name"] == name);
    item.unwrap()["value"].as_str().unwrap().to_owned()
}

fn expiring_session_dir() -> (TempDir, Value) {
    let data_dir = TempDir::new().unwrap();
    let session = store_session(data_dir.path(), TENANT, now_ms() + 5 * 60_000);
    (data_dir, session)
}

fn token_client(server: &MockServer) -> TokenClient {
    TokenClient::new(&format!("{}{TOKEN_PATH}", server.uri()), TENANT).unwrap()
}

fn rotated_tokens() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "access_token": NEW_ACCESS_TOKEN,
        "refresh_token": "rotated-refresh-token",
        "id_token": NEW_ID_TOKEN,
        "expires_in": 86_400,
        "token_type": "Bearer",
        "scope": "openid offline_access kekahr.api hiro.api",
    }))
}

async fn mount_token_endpoint(server: &MockServer, response: ResponseTemplate, calls: u64) {
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .respond_with(response)
        .expect(calls)
        .mount(server)
        .await;
}

#[tokio::test]
async fn a_fresh_token_is_used_without_a_refresh_unless_forced() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(rotated_tokens())
        .expect(0)
        .mount(&server)
        .await;
    let data_dir = TempDir::new().unwrap();
    let stored = store_session(data_dir.path(), TENANT, now_ms() + 11 * 60_000);
    let session = TenantSession::new(data_dir.path(), TENANT);
    let access_token =
        obtain_access_token(&session, &token_client(&server), RefreshPolicy::WhenDue)
            .await
            .unwrap();
    assert_eq!(
        access_token.as_str(),
        storage_value(&stored, "access_token")
    );
    server.verify().await;

    server.reset().await;
    let without_expiry = ResponseTemplate::new(200).set_body_json(json!({
        "access_token": NEW_ACCESS_TOKEN,
        "refresh_token": "rotated-refresh-token",
    }));
    mount_token_endpoint(&server, without_expiry, 1).await;
    let access_token = obtain_access_token(&session, &token_client(&server), RefreshPolicy::Always)
        .await
        .unwrap();
    assert_eq!(access_token.as_str(), NEW_ACCESS_TOKEN, "forced refresh");
    let written = read_json(&data_dir.path().join("session.json"));
    assert_eq!(
        storage_value(&written, "refresh_token"),
        "rotated-refresh-token"
    );
    assert_eq!(
        storage_value(&written, "expires_at"),
        storage_value(&written, "access_token_stored_at"),
        "no expires_in: the next run refreshes"
    );
    server.verify().await;
}

#[tokio::test]
async fn a_missing_refresh_token_matters_only_when_a_refresh_is_due() {
    let server = MockServer::start().await;
    mount_token_endpoint(&server, rotated_tokens(), 0).await;
    let data_dir = TempDir::new().unwrap();
    let mut stored = store_session(data_dir.path(), TENANT, now_ms() + 11 * 60_000);
    let local_storage = stored["origins"][0]["localStorage"].as_array_mut().unwrap();
    local_storage.retain(|item| item["name"] != "refresh_token");
    let session_path = data_dir.path().join("session.json");
    fs::write(&session_path, stored.to_string()).unwrap();
    let session = TenantSession::new(data_dir.path(), TENANT);
    let client = token_client(&server);
    assert!(
        obtain_access_token(&session, &client, RefreshPolicy::WhenDue)
            .await
            .is_ok()
    );
    let error = obtain_access_token(&session, &client, RefreshPolicy::Always)
        .await
        .unwrap_err();
    assert_eq!((&error, error.exit_code()), (&AppError::NoSession, 2));
    server.verify().await;
}

#[tokio::test]
async fn an_expiring_token_refreshes_and_stores_all_six_keys_with_the_rotated_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=fake-refresh-token"))
        .and(body_string_contains(
            "client_id=987cc971-fc22-4454-99f9-16c078fa7ff6",
        ))
        .and(header_regex("user-agent", r"^Mozilla/5\.0 .* Chrome/"))
        .and(header("origin", TENANT))
        .and(header("referer", format!("{TENANT}/").as_str()))
        .respond_with(rotated_tokens())
        .expect(1)
        .mount(&server)
        .await;
    let (data_dir, stored) = expiring_session_dir();
    let session = TenantSession::new(data_dir.path(), TENANT);

    let before_ms = now_ms();
    let access_token =
        obtain_access_token(&session, &token_client(&server), RefreshPolicy::WhenDue)
            .await
            .unwrap();
    assert_eq!(access_token.as_str(), NEW_ACCESS_TOKEN);

    let written = read_json(&data_dir.path().join("session.json"));
    let stored_at = storage_value(&written, "access_token_stored_at");
    let expires_at = storage_value(&written, "expires_at");
    let stored_at_ms: i64 = stored_at.parse().unwrap();
    let expires_at_ms: i64 = expires_at.parse().unwrap();
    assert!((before_ms..=now_ms()).contains(&stored_at_ms));
    assert_eq!(expires_at_ms - stored_at_ms, DAY_MS);
    let mut expected = stored;
    for (name, value) in [
        ("access_token", NEW_ACCESS_TOKEN),
        ("refresh_token", "rotated-refresh-token"),
        ("id_token", NEW_ID_TOKEN),
        ("expires_at", &expires_at),
        ("access_token_stored_at", &stored_at),
        ("id_token_stored_at", &stored_at),
    ] {
        set_storage_value(&mut expected["origins"][0], name, value);
    }
    assert_eq!(written, expected, "only the six keys changed");
    server.verify().await;
}

#[tokio::test]
async fn a_rejected_or_unusable_refresh_needs_sign_in_and_other_failures_are_retryable() {
    let server = MockServer::start().await;
    let (data_dir, _) = expiring_session_dir();
    let session_path = data_dir.path().join("session.json");
    let stored_bytes = fs::read(&session_path).unwrap();
    let session = TenantSession::new(data_dir.path(), TENANT);
    let client = token_client(&server);
    let error_body = |error: &str| json!({"error": error, "error_description": "secret-detail"});
    let cases = [
        (
            ResponseTemplate::new(400).set_body_json(error_body("invalid_grant")),
            AppError::NeedsSignIn,
            2,
        ),
        (ResponseTemplate::new(401), AppError::NeedsSignIn, 2),
        (
            ResponseTemplate::new(503).set_body_string("secret-detail"),
            AppError::Unavailable("HTTP 503".to_owned()),
            1,
        ),
        (ResponseTemplate::new(429), AppError::RateLimited, 1),
        (ResponseTemplate::new(403), AppError::Forbidden, 1),
        (
            ResponseTemplate::new(404).set_body_string("secret-detail"),
            AppError::UnexpectedShape("HTTP 404 from the token endpoint".to_owned()),
            1,
        ),
        (
            ResponseTemplate::new(200).set_body_json(json!({"access_token": "secret-detail"})),
            AppError::NeedsSignIn,
            2,
        ),
        (
            ResponseTemplate::new(200).set_body_string("secret-detail"),
            AppError::NeedsSignIn,
            2,
        ),
    ];
    for (response, expected, exit_code) in cases {
        server.reset().await;
        mount_token_endpoint(&server, response, 1).await;
        let error = obtain_access_token(&session, &client, RefreshPolicy::WhenDue)
            .await
            .unwrap_err();
        assert_eq!((&error, error.exit_code()), (&expected, exit_code));
        assert!(!error.to_string().contains("secret"), "{error}");
        assert_eq!(fs::read(&session_path).unwrap(), stored_bytes, "{error}");
    }

    let closed_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let unreachable = TokenClient::new(
        &format!("http://127.0.0.1:{closed_port}{TOKEN_PATH}"),
        TENANT,
    )
    .unwrap();
    let error = obtain_access_token(&session, &unreachable, RefreshPolicy::WhenDue)
        .await
        .unwrap_err();
    assert_eq!(error, AppError::Unavailable("no connection".to_owned()));
    assert_eq!(error.exit_code(), 1);

    server.reset().await;
    mount_token_endpoint(&server, rotated_tokens(), 0).await;
    let _held_lock = SessionLock::acquire(data_dir.path(), Duration::ZERO).unwrap();
    let busy = session.with_lock_timeout(Duration::ZERO);
    let error = obtain_access_token(&busy, &client, RefreshPolicy::WhenDue)
        .await
        .unwrap_err();
    assert_eq!((&error, error.exit_code()), (&AppError::SessionLockBusy, 1));
    server.verify().await;
}

#[tokio::test]
async fn two_concurrent_callers_refresh_once_with_the_stored_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(TOKEN_PATH))
        .and(body_string_contains("refresh_token=fake-refresh-token&"))
        .respond_with(rotated_tokens().set_delay(Duration::from_millis(500)))
        .expect(1)
        .mount(&server)
        .await;
    let (data_dir, _) = expiring_session_dir();
    let session = TenantSession::new(data_dir.path(), TENANT);
    let client = token_client(&server);
    let (first, second) = tokio::join!(
        obtain_access_token(&session, &client, RefreshPolicy::WhenDue),
        obtain_access_token(&session, &client, RefreshPolicy::WhenDue),
    );
    assert_eq!(first.unwrap().as_str(), NEW_ACCESS_TOKEN);
    assert_eq!(
        second.unwrap().as_str(),
        NEW_ACCESS_TOKEN,
        "the second caller re-read the token under the lock"
    );
    server.verify().await;
}

#[tokio::test]
async fn a_cancelled_caller_still_saves_the_rotated_tokens() {
    let server = MockServer::start().await;
    let slow_refresh = rotated_tokens().set_delay(Duration::from_millis(300));
    mount_token_endpoint(&server, slow_refresh, 1).await;
    let (data_dir, _) = expiring_session_dir();
    let session = TenantSession::new(data_dir.path(), TENANT);
    let client = token_client(&server);
    let caller = obtain_access_token(&session, &client, RefreshPolicy::WhenDue);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), caller)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    let written = read_json(&data_dir.path().join("session.json"));
    assert_eq!(
        storage_value(&written, "refresh_token"),
        "rotated-refresh-token"
    );
    server.verify().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_save_after_a_refresh_needs_sign_in() {
    use std::os::unix::fs::PermissionsExt as _;

    let server = MockServer::start().await;
    mount_token_endpoint(&server, rotated_tokens(), 1).await;
    let (data_dir, _) = expiring_session_dir();
    drop(SessionLock::acquire(data_dir.path(), Duration::ZERO).unwrap());
    let read_only = fs::Permissions::from_mode(0o500);
    fs::set_permissions(data_dir.path(), read_only).unwrap();
    let session = TenantSession::new(data_dir.path(), TENANT);
    let result =
        obtain_access_token(&session, &token_client(&server), RefreshPolicy::WhenDue).await;
    fs::set_permissions(data_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let error = result.unwrap_err();
    assert_eq!(
        (&error, error.exit_code()),
        (
            &AppError::SaveSession(std::io::ErrorKind::PermissionDenied),
            2
        )
    );
    server.verify().await;
}

#[tokio::test]
async fn the_shadow_run_never_refreshes_or_writes_an_expiring_session() {
    let server = MockServer::start().await;
    for (endpoint, fixture) in [
        ("summary", "summary.json"),
        ("getcurrentdate", "current-date.json"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!(
                "/k/attendance/api/mytime/attendance/{endpoint}"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(read_json(&repo_path(&format!("fixtures/keka/{fixture}")))),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .respond_with(rotated_tokens())
        .expect(0)
        .mount(&server)
        .await;
    let data_dir = TempDir::new().unwrap();
    store_session(data_dir.path(), &server.uri(), now_ms() + 60_000);
    let session_path = data_dir.path().join("session.json");
    let stored_bytes = fs::read(&session_path).unwrap();
    let keka = KekaClient::new(&server.uri(), data_dir.path()).unwrap();
    let gates = PunchGates {
        schedule: WorkSchedule::from_settings(Some("11:00"), Some("20:00")),
        is_paused: false,
        time_off: Vec::new(),
    };
    let record = record_scheduled_punch(&keka, PunchAction::In, &gates, Local::now()).await;
    assert!(
        record.keka_now.is_some(),
        "it read Keka: {:?}",
        record.error
    );
    assert_eq!(fs::read(&session_path).unwrap(), stored_bytes);
    server.verify().await;
}
