//! Records the shape of Keka's own clock-in request while the user clocks in by hand.
//!
//! A visible Chrome for Testing window opens at the tenant with a fresh profile; the user signs in
//! there if asked. It then opens the attendance page and waits up to 15 minutes for the user's own
//! click on Web Clock-In or Clock-out. It clicks nothing and saves no session. The summary holds
//! names, JSON types and only non-secret values: never a token, a cookie or a header value.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use std::{env, fs};

use chromiumoxide::cdp::IntoEventKind;
use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams, EventLoadingFinished, EventRequestWillBeSent, EventRequestWillBeSentExtraInfo,
    EventResponseReceived, GetRequestPostDataParams, GetResponseBodyParams, Headers,
};
use chromiumoxide::cdp::browser_protocol::target::TargetId;
use chromiumoxide::listeners::EventStream;
use chromiumoxide::{Browser, Page};
use chrono::{DateTime, NaiveDateTime};
use futures::StreamExt as _;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{
    BrowserWindow, CDP_ANSWER_TIMEOUT, close_browser, configure_browser, delete_profile_dir,
    evaluate_in_current_context, find_attached_page, open_only_tab, read_chrome_exit,
};
use keka_infra::paths::{locate_browsers_dir, locate_data_dir};
use keka_infra::store::env_file::read_env_file;
use reqwest::Url;
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

const SIGN_IN_TIME_LIMIT: Duration = Duration::from_mins(10);
const CLICK_TIME_LIMIT: Duration = Duration::from_mins(15);
const RESPONSE_TIME_LIMIT: Duration = Duration::from_secs(30);
const EXTRA_HEADERS_WAIT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
// Larger integers may be ids; enum codes stay well below this.
const LARGEST_ENUM_VALUE: i64 = 999;

type CaptureResult<Output> = Result<Output, Box<dyn Error>>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match capture_to_file().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::print_stdout, reason = "the capture's output")]
async fn capture_to_file() -> CaptureResult<()> {
    let summary_path = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("usage: capture_clock_in_request <summary file>")?,
    );
    let data_dir = locate_data_dir().ok_or("no home folder")?;
    let tenant_url = read_env_file(&data_dir)?
        .setting_with_env_override("KEKA_BASE_URL")
        .ok_or("KEKA_BASE_URL is not set")?;
    let chrome_executable =
        ensure_chrome_for_testing(&locate_browsers_dir().ok_or("no home folder")?).await?;
    let summary =
        capture_clock_in_request(&chrome_executable, BrowserWindow::Visible, &tenant_url).await?;
    let summary = serde_json::to_string_pretty(&summary)?;
    fs::write(&summary_path, format!("{summary}\n"))?;
    println!("{summary}");
    println!("written to {}", summary_path.display());
    Ok(())
}

async fn capture_clock_in_request(
    chrome_executable: &Path,
    window: BrowserWindow,
    tenant_url: &str,
) -> CaptureResult<Value> {
    let tenant_origin = Url::parse(tenant_url)?.origin().ascii_serialization();
    let profile_dir = TempDir::new()?;
    let config = configure_browser(chrome_executable, window, profile_dir.path())?;
    let (mut browser, mut handler) = Browser::launch(config).await?;
    let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });
    // Ctrl+C ends the wait too, so the browser still closes and the profile is still deleted.
    let summary = tokio::select! {
        summary = record_clock_in_request(&mut browser, &tenant_origin) => summary,
        _ = tokio::signal::ctrl_c() => Err("stopped with Ctrl+C".into()),
    };
    close_browser(&mut browser).await;
    handler_task.abort();
    delete_profile_dir(profile_dir.path()).await;
    summary
}

#[allow(clippy::print_stdout, reason = "prompts for the user at the window")]
async fn record_clock_in_request(
    browser: &mut Browser,
    tenant_origin: &str,
) -> CaptureResult<Value> {
    let tab = open_only_tab(browser, tenant_origin).await?;
    let page = timeout(SIGN_IN_TIME_LIMIT, wait_for_page(browser, &tab))
        .await
        .map_err(|_| "Chrome showed no page within 10 minutes")??;
    // Listening before the attendance page opens, so a click made before the prompt is recorded.
    let mut requests = listen::<EventRequestWillBeSent>(&page).await?;
    let mut extra_headers = listen::<EventRequestWillBeSentExtraInfo>(&page).await?;
    let mut responses = listen::<EventResponseReceived>(&page).await?;
    let mut finished_loads = listen::<EventLoadingFinished>(&page).await?;
    timeout(CDP_ANSWER_TIMEOUT, page.execute(EnableParams::default())).await??;
    println!("Sign in to Keka in the window if it asks.");
    timeout(
        SIGN_IN_TIME_LIMIT,
        wait_for_sign_in(browser, &page, tenant_origin),
    )
    .await
    .map_err(|_| "no sign-in within 10 minutes")??;
    // Not `Page.navigate`: chromiumoxide then waits for a load that a change of the `#` part
    // never fires, and gives up after 30 s.
    let open_attendance_js = format!(
        "location.assign({})",
        Value::from(format!("{tenant_origin}/#/me/attendance/logs"))
    );
    evaluate_in_current_context(&page, &open_attendance_js).await;
    println!(
        "Click Web Clock-In or Clock-out yourself within 15 minutes; nothing is clicked for you."
    );

    let clock_in = timeout(CLICK_TIME_LIMIT, wait_for_clock_in(&mut requests))
        .await
        .map_err(|_| "no clock-in within 15 minutes")?
        .ok_or("the window was closed")?;
    let request_id = clock_in.request_id.clone();

    let mut header_names = read_header_names(&clock_in.request.headers);
    let extra_header_names = timeout(EXTRA_HEADERS_WAIT, async {
        while let Some(event) = extra_headers.next().await {
            if event.request_id == request_id {
                return read_header_names(&event.headers);
            }
        }
        BTreeSet::new()
    })
    .await
    .unwrap_or_default();
    header_names.extend(extra_header_names);

    let body = timeout(
        CDP_ANSWER_TIMEOUT,
        page.execute(GetRequestPostDataParams::new(request_id.clone())),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .map(|post_data| post_data.result.post_data);
    let response_status = timeout(RESPONSE_TIME_LIMIT, async {
        while let Some(event) = responses.next().await {
            if event.request_id == request_id {
                return Some(event.response.status);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let has_finished_loading = timeout(RESPONSE_TIME_LIMIT, async {
        while let Some(event) = finished_loads.next().await {
            if event.request_id == request_id {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    let response_body = if has_finished_loading {
        timeout(
            CDP_ANSWER_TIMEOUT,
            page.execute(GetResponseBodyParams::new(request_id.clone())),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|response| !response.result.base64_encoded)
        .map(|response| response.result.body.clone())
    } else {
        None
    };

    Ok(json!({
        "method": clock_in.request.method,
        "path": Url::parse(&clock_in.request.url)?.path(),
        "request_header_names": header_names,
        "request_body_fields": body.as_deref().map(describe_body_fields),
        "response_status": response_status,
        "response_top_level_fields": response_body.as_deref().map(read_top_level_field_names),
    }))
}

async fn wait_for_clock_in(
    requests: &mut EventStream<EventRequestWillBeSent>,
) -> Option<Arc<EventRequestWillBeSent>> {
    while let Some(event) = requests.next().await {
        let is_clock_in = event.request.method == "POST"
            && Url::parse(&event.request.url).is_ok_and(|url| url.path().ends_with("/webclockin"));
        if is_clock_in {
            return Some(event);
        }
    }
    None
}

async fn listen<Event: IntoEventKind + Unpin>(page: &Page) -> CaptureResult<EventStream<Event>> {
    Ok(timeout(CDP_ANSWER_TIMEOUT, page.event_listener::<Event>()).await??)
}

async fn wait_for_page(browser: &mut Browser, tab: &TargetId) -> CaptureResult<Page> {
    loop {
        sleep(POLL_INTERVAL).await;
        if let Some(chrome_exit) = read_chrome_exit(browser) {
            return Err(chrome_exit.into());
        }
        if let Some(page) = find_attached_page(browser, tab).await {
            return Ok(page);
        }
    }
}

async fn wait_for_sign_in(
    browser: &mut Browser,
    page: &Page,
    tenant_origin: &str,
) -> CaptureResult<()> {
    let is_signed_in_js = format!(
        "location.origin === {} && !!localStorage.getItem('access_token')",
        Value::from(tenant_origin)
    );
    loop {
        sleep(POLL_INTERVAL).await;
        if let Some(chrome_exit) = read_chrome_exit(browser) {
            return Err(chrome_exit.into());
        }
        // Fails on Keka's and Microsoft's sign-in pages, which is normal.
        if evaluate_in_current_context(page, &is_signed_in_js).await == Some(Value::Bool(true)) {
            return Ok(());
        }
    }
}

fn read_header_names(headers: &Headers) -> BTreeSet<String> {
    headers
        .inner()
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .map(|name| name.to_ascii_lowercase())
        .collect()
}

fn read_top_level_field_names(body: &str) -> Value {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(fields)) => fields.keys().cloned().collect(),
        Ok(_) => Value::from("not a JSON object"),
        Err(_) => Value::from("not JSON"),
    }
}

fn describe_body_fields(body: &str) -> Value {
    let Ok(body) = serde_json::from_str::<Value>(body) else {
        return Value::from(format!("not JSON ({} bytes)", body.len()));
    };
    let mut fields = Map::new();
    describe_json_fields("", &body, &mut fields);
    Value::Object(fields)
}

fn describe_json_fields(path: &str, value: &Value, fields: &mut Map<String, Value>) {
    let join = |name: &str| {
        if path.is_empty() {
            name.to_owned()
        } else {
            format!("{path}.{name}")
        }
    };
    match value {
        Value::Object(object) if !object.is_empty() => {
            for (name, field) in object {
                describe_json_fields(&join(name), field, fields);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, item) in items.iter().enumerate() {
                describe_json_fields(&format!("{path}[{index}]"), item, fields);
            }
        }
        _ => {
            fields.insert(path.to_owned(), describe_json_value(value));
        }
    }
}

// Values only for enum-sized integers, booleans and timestamps; a location, a note or an id
// shows only its type.
fn describe_json_value(value: &Value) -> Value {
    let is_enum_sized = |value: &Value| {
        value
            .as_i64()
            .is_some_and(|number| number.abs() <= LARGEST_ENUM_VALUE)
    };
    let is_timestamp = |text: &str| {
        text.parse::<NaiveDateTime>().is_ok() || DateTime::parse_from_rfc3339(text).is_ok()
    };
    match value {
        Value::Null => json!({"type": "null"}),
        Value::Bool(_) => json!({"type": "boolean", "value": value}),
        Value::Number(_) if is_enum_sized(value) => json!({"type": "number", "value": value}),
        Value::Number(_) => json!({"type": "number"}),
        Value::String(text) if is_timestamp(text) => json!({"type": "string", "value": value}),
        Value::String(_) => json!({"type": "string"}),
        Value::Array(_) => json!({"type": "array", "length": 0}),
        Value::Object(_) => json!({"type": "object", "fields": 0}),
    }
}

#[cfg(test)]
mod tests {
    use chromiumoxide::detection::{DetectionOptions, default_executable};
    use keka_infra::browser::chrome_for_testing::{Platform, chrome_executable_path};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    // Keka's page as the capture meets it: signed in at once, and on the attendance page it posts
    // a clock-in with a token, an id, an address and a note that must never be shown.
    const FAKE_KEKA_PAGE: &str = "<script>
        localStorage.setItem('access_token', 'SECRET-TOKEN');
        addEventListener('hashchange', () => setTimeout(() => fetch(
            '/k/attendance/api/mytime/attendance/webclockin',
            {
                method: 'POST',
                headers: {'Content-Type': 'application/json', 'Authorization': 'Bearer SECRET-TOKEN'},
                body: JSON.stringify({
                    punchStatus: 0, manualClockinType: 1, timestamp: '2026-12-14T10:55:00',
                    locationAddress: 'SECRET-ADDRESS', note: 'SECRET-NOTE', employeeId: 'SECRET-ID'
                })
            }), 500));
    </script>";
    const FAKE_CLOCK_IN_ANSWER: &str =
        r#"{"data": {"id": "SECRET-ID"}, "succeeded": true, "message": null, "errors": []}"#;

    async fn serve_fake_keka() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut request = vec![0; 8192];
                    let read_bytes = stream.read(&mut request).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&request[..read_bytes]).into_owned();
                    let (content_type, body) = match request.split_whitespace().nth(1) {
                        Some("/") => ("text/html", FAKE_KEKA_PAGE),
                        Some(path) if path.ends_with("/webclockin") => {
                            ("application/json", FAKE_CLOCK_IN_ANSWER)
                        }
                        _ => ("text/plain", ""),
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    // CI sets KEKA_BROWSERS_DIR to the Chrome for Testing build the app ships.
    fn find_local_chrome() -> Option<PathBuf> {
        if let Some(browsers_dir) = env::var_os("KEKA_BROWSERS_DIR") {
            return Some(chrome_executable_path(
                Path::new(&browsers_dir),
                Platform::current()?,
            ));
        }
        let found = default_executable(DetectionOptions::default()).ok();
        if found.is_none() {
            eprintln!("SKIPPED: no Chrome or Chromium on this machine for the capture check");
        }
        found
    }

    #[tokio::test]
    async fn a_clock_in_on_a_fake_keka_is_summarised_without_its_secrets() {
        let Some(chrome_executable) = find_local_chrome() else {
            return;
        };
        let tenant_url = serve_fake_keka().await;
        let summary = timeout(
            Duration::from_secs(90),
            capture_clock_in_request(&chrome_executable, BrowserWindow::Headless, &tenant_url),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(summary["method"], "POST");
        assert_eq!(
            summary["path"],
            "/k/attendance/api/mytime/attendance/webclockin"
        );
        let header_names = summary["request_header_names"].as_array().unwrap();
        assert!(header_names.contains(&json!("authorization")));
        let body_fields = &summary["request_body_fields"];
        assert_eq!(body_fields["punchStatus"]["value"], 0);
        assert_eq!(body_fields["manualClockinType"]["value"], 1);
        assert_eq!(body_fields["timestamp"]["value"], "2026-12-14T10:55:00");
        assert_eq!(body_fields["note"], json!({"type": "string"}));
        assert_eq!(summary["response_status"], 200);
        assert_eq!(
            summary["response_top_level_fields"],
            json!(["data", "errors", "message", "succeeded"])
        );
        assert!(!summary.to_string().contains("SECRET"));
    }

    #[test]
    fn only_enum_codes_booleans_and_timestamps_keep_their_values() {
        let body = json!({
            "punchStatus": 0,
            "manualClockinType": 1,
            "timestamp": "2026-12-14T10:55:12",
            "isRemote": false,
            "employeeId": 123_456,
            "location": {"latitude": 12.97, "address": "secret street"},
            "note": "secret note",
            "entries": [{"token": "secret-token"}],
        });
        let fields = describe_body_fields(&body.to_string());
        assert_eq!(fields["punchStatus"], json!({"type": "number", "value": 0}));
        assert_eq!(fields["timestamp"]["value"], "2026-12-14T10:55:12");
        assert_eq!(fields["isRemote"]["value"], false);
        for hidden in [
            "employeeId",
            "location.latitude",
            "location.address",
            "note",
            "entries[0].token",
        ] {
            assert!(fields[hidden]["type"].is_string(), "{hidden}");
            assert!(fields[hidden].get("value").is_none(), "{hidden}");
        }
        assert!(!fields.to_string().contains("secret"));
        assert_eq!(
            read_top_level_field_names(r#"{"data": {"token": "secret"}, "succeeded": true}"#),
            json!(["data", "succeeded"])
        );
    }
}
