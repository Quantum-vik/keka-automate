//! The Keka client against a fake Keka (`wiremock`) and the synthetic shapes in `fixtures/keka`.
#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::fs;
use std::path::{Path, PathBuf};

use keka_app::AppError;
use keka_app::ports::KekaApi;
use keka_infra::keka::KekaClient;
use serde_json::json;
use tempfile::TempDir;
use wiremock::matchers::{header, header_regex, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_PATH: &str = "/k/attendance/api/mytime/attendance/";

fn read_fixture(name: &str) -> serde_json::Value {
    let fixture: PathBuf = [env!("CARGO_MANIFEST_DIR"), "../../fixtures/keka", name]
        .iter()
        .collect();
    serde_json::from_slice(&fs::read(fixture).unwrap()).unwrap()
}

/// A data folder whose `session.json` holds a JSON-quoted access token for `tenant_origin`.
fn signed_in_data_dir(tenant_origin: &str) -> TempDir {
    let data_dir = TempDir::new().unwrap();
    let session = json!({
        "cookies": [],
        "origins": [
            {"origin": "https://other.example.com", "localStorage": [
                {"name": "access_token", "value": "wrong-tenant-token"}
            ]},
            {"origin": tenant_origin, "localStorage": [
                {"name": "access_token", "value": "\"fake-access-token\""}
            ]}
        ]
    });
    fs::write(data_dir.path().join("session.json"), session.to_string()).unwrap();
    data_dir
}

async fn serve(server: &MockServer, endpoint: &str, response: ResponseTemplate) {
    server.reset().await;
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}{endpoint}")))
        .respond_with(response)
        .mount(server)
        .await;
}

fn client_for(server: &MockServer, data_dir: &Path) -> KekaClient {
    KekaClient::new(&format!("{}/", server.uri()), data_dir).unwrap()
}

#[tokio::test]
async fn reads_keka_with_browser_headers_and_the_stored_token() {
    let server = MockServer::start().await;
    let data_dir = signed_in_data_dir(&server.uri());
    for (endpoint, fixture) in [
        ("summary", "summary.json"),
        ("getcurrentdate", "current-date.json"),
        ("attendancecapturescheme", "capture-scheme.json"),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{API_PATH}{endpoint}")))
            .and(header("authorization", "Bearer fake-access-token"))
            .and(header_regex("user-agent", r"^Mozilla/5\.0 .* Chrome/"))
            .and(header("origin", server.uri().as_str()))
            .and(header("referer", format!("{}/", server.uri()).as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(read_fixture(fixture)))
            .mount(&server)
            .await;
    }
    let client = client_for(&server, data_dir.path());

    assert_eq!(client.summary().await.unwrap().len(), 9);
    assert_eq!(
        client.current_date().await.unwrap().to_string(),
        "2026-12-08 21:15:30.250"
    );
    assert!(
        client
            .capture_scheme()
            .await
            .unwrap()
            .manual_web_clockin_enabled
    );
}

#[tokio::test]
async fn http_failures_map_to_their_error_kind_and_redirects_are_not_followed() {
    let server = MockServer::start().await;
    let data_dir = signed_in_data_dir(&server.uri());
    let client = client_for(&server, data_dir.path());
    let cases = [
        (403, AppError::Forbidden),
        (429, AppError::RateLimited),
        (500, AppError::Unavailable("HTTP 500".to_owned())),
        (
            404,
            AppError::UnexpectedShape("HTTP 404 from summary".to_owned()),
        ),
        (
            302,
            AppError::UnexpectedShape("HTTP 302 from summary".to_owned()),
        ),
    ];
    for (status, expected) in cases {
        serve(&server, "summary", ResponseTemplate::new(status)).await;
        assert_eq!(client.summary().await.unwrap_err(), expected, "{status}");
    }
}

#[tokio::test]
async fn unknown_body_is_an_unexpected_shape_and_never_quoted() {
    let server = MockServer::start().await;
    let data_dir = signed_in_data_dir(&server.uri());
    let client = client_for(&server, data_dir.path());
    let wrong_shape = json!({"succeeded": true, "data": "secret-value"});
    serve(
        &server,
        "summary",
        ResponseTemplate::new(200).set_body_json(wrong_shape),
    )
    .await;
    let error = client.summary().await.unwrap_err();
    assert_eq!(
        error,
        AppError::UnexpectedShape("summary has an unknown shape".to_owned())
    );
    assert!(!error.to_string().contains("secret-value"));

    let failed = json!({"succeeded": false, "data": null, "message": "secret-value", "errors": []});
    serve(
        &server,
        "summary",
        ResponseTemplate::new(200).set_body_json(failed),
    )
    .await;
    assert_eq!(
        client.summary().await.unwrap_err(),
        AppError::UnexpectedShape("summary did not succeed".to_owned())
    );
}

#[tokio::test]
async fn no_session_or_no_tenant_token_means_no_access_token() {
    let server = MockServer::start().await;
    let empty_dir = TempDir::new().unwrap();
    let client = client_for(&server, empty_dir.path());
    assert_eq!(client.summary().await.unwrap_err(), AppError::NoAccessToken);

    let other_tenant = signed_in_data_dir("https://other-tenant.example.com");
    let client = client_for(&server, other_tenant.path());
    assert_eq!(client.summary().await.unwrap_err(), AppError::NoAccessToken);
}
