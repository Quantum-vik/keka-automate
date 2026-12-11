#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::fs;
use std::path::{Path, PathBuf};

use keka_app::AppError;
use keka_app::ports::{KekaApi, Notifier};
use keka_app::punch::PunchServices;
use keka_domain::history::HistoryKind;
use keka_domain::punch::{PunchAction, PunchMode, WorkSchedule};
use keka_infra::keka::{KekaClient, TokenClient};
use keka_infra::os::SystemClock;
use keka_infra::store::DataDirFiles;
use keka_infra::store::history_file::read_history;
use keka_infra::store::session_file::TenantSession;
use serde_json::json;
use tempfile::TempDir;
use wiremock::matchers::{body_json, header, header_regex, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_PATH: &str = "/k/attendance/api/mytime/attendance/";

fn read_fixture(name: &str) -> serde_json::Value {
    let fixture: PathBuf = [env!("CARGO_MANIFEST_DIR"), "../../fixtures/keka", name]
        .iter()
        .collect();
    serde_json::from_slice(&fs::read(fixture).unwrap()).unwrap()
}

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

#[tokio::test]
async fn clock_in_posts_the_inferred_body_with_the_stored_token() {
    let server = MockServer::start().await;
    let data_dir = signed_in_data_dir(&server.uri());
    Mock::given(method("POST"))
        .and(path(format!("{API_PATH}webclockin")))
        .and(header("authorization", "Bearer fake-access-token"))
        .and(header("content-type", "application/json"))
        .and(header_regex("user-agent", r"^Mozilla/5\.0 .* Chrome/"))
        .and(header("origin", server.uri().as_str()))
        .and(body_json(json!({
            "punchStatus": 1,
            "manualClockinType": 1,
            "timestamp": "2026-12-14T18:00:05",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"succeeded": true})))
        .expect(1)
        .mount(&server)
        .await;
    let client = client_for(&server, data_dir.path());
    let punched_at = "2026-12-14T18:00:05.750".parse().unwrap();
    client
        .send_web_clock_in(PunchAction::Out, punched_at)
        .await
        .unwrap();
    server.verify().await;
}

#[tokio::test]
async fn the_clock_in_post_is_refused_for_any_host_but_this_machine() {
    let no_session = TempDir::new().unwrap();
    let keka = KekaClient::new("https://example.keka.com", no_session.path()).unwrap();
    assert_eq!(
        keka.ensure_web_clock_in_allowed(),
        Err(AppError::ClockInRequestUnconfirmed)
    );
    // With no stored token, a broken guard would fail on the token, still before any request.
    let refused = keka
        .send_web_clock_in(PunchAction::In, "2026-12-14T11:00:00".parse().unwrap())
        .await;
    assert_eq!(refused, Err(AppError::ClockInRequestUnconfirmed));
    assert_eq!(
        AppError::ClockInRequestUnconfirmed.to_string(),
        "clock-in request not confirmed yet"
    );
    assert_eq!(AppError::ClockInRequestUnconfirmed.exit_code(), 1);
    for refused in [
        "http://localhost:8080",
        "http://localhost.evil.com",
        "http://localhost@evil.com",
        "http://[::ffff:127.0.0.1]",
    ] {
        let keka = KekaClient::new(refused, no_session.path()).unwrap();
        assert_eq!(
            keka.ensure_web_clock_in_allowed(),
            Err(AppError::ClockInRequestUnconfirmed),
            "{refused}"
        );
    }
    for test_server in ["http://127.0.0.1:8080", "http://[::1]:8080"] {
        let keka = KekaClient::new(test_server, no_session.path()).unwrap();
        assert_eq!(keka.ensure_web_clock_in_allowed(), Ok(()), "{test_server}");
    }
}

struct FailOnNotification;

impl Notifier for FailOnNotification {
    fn notify(&self, message: &str) {
        panic!("unexpected notification: {message}");
    }
}

fn today_row(time_entries: &serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"succeeded": true, "data": [{
        "attendanceDate": "2026-12-14T00:00:00Z",
        "dayType": 0,
        "timeEntries": time_entries,
    }]}))
}

#[tokio::test]
async fn a_punch_posts_once_and_records_it_once_summary_shows_it() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}getcurrentdate")))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"succeeded": true, "data": "2026-12-14T11:00:01.5"})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}summary")))
        .respond_with(today_row(&json!([])))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{API_PATH}summary")))
        .respond_with(today_row(&json!([{
            "timestamp": "2026-12-14T11:00:02",
            "punchStatus": 0,
            "manualClockinType": 1,
            "isDeleted": false,
        }])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{API_PATH}webclockin")))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let data_dir = TempDir::new().unwrap();
    let session = json!({"cookies": [], "origins": [{"origin": server.uri(), "localStorage": [
        {"name": "access_token", "value": "fake-access-token"},
        {"name": "expires_at", "value": "4102444800000"},
    ]}]});
    fs::write(data_dir.path().join("session.json"), session.to_string()).unwrap();
    let keka = KekaClient::new(&server.uri(), data_dir.path())
        .unwrap()
        .without_token_wait();
    let services = PunchServices {
        session: TenantSession::new(data_dir.path(), keka.tenant_origin()),
        token_endpoint: TokenClient::new(
            &format!("{}/connect/token", server.uri()),
            keka.tenant_origin(),
        )
        .unwrap(),
        keka,
        files: DataDirFiles::new(data_dir.path(), WorkSchedule::from_settings(None, None)),
        clock: SystemClock,
        notifier: FailOnNotification,
    };

    services
        .run_punch(PunchAction::In, PunchMode::Manual)
        .await
        .unwrap();
    let history = read_history(data_dir.path(), 10);
    assert_eq!(history.len(), 1);
    assert_eq!(
        (history[0].kind, history[0].message.as_str()),
        (HistoryKind::In, "Clocked in")
    );
    server.verify().await;
}
