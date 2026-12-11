//! Records the shape of Keka's own clock-in request while the user clocks in by hand.
//!
//! A visible Chrome for Testing window opens at the tenant with a fresh profile; the user signs in
//! there if asked. It then opens the attendance page and waits up to 15 minutes for the user's own
//! click on Web Clock-In or Clock-out. It clicks nothing and saves no session. The summary holds
//! names, JSON types and only non-secret values: never a token, a cookie or a header value.

use std::collections::BTreeSet;
use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use std::{env, fs};

use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams, EventLoadingFinished, EventRequestWillBeSent, EventRequestWillBeSentExtraInfo,
    EventResponseReceived, GetRequestPostDataParams, GetResponseBodyParams, Headers,
};
use chromiumoxide::cdp::browser_protocol::page::NavigateParams;
use chromiumoxide::{Browser, Page};
use chrono::{DateTime, NaiveDateTime};
use futures::StreamExt as _;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{BrowserWindow, close_browser, configure_browser};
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
    match capture_clock_in_request().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::print_stdout, reason = "the capture's output")]
async fn capture_clock_in_request() -> CaptureResult<()> {
    let summary_path = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("usage: capture_clock_in_request <summary file>")?,
    );
    let data_dir = locate_data_dir().ok_or("no home folder")?;
    let tenant_url = read_env_file(&data_dir)?
        .setting_with_env_override("KEKA_BASE_URL")
        .ok_or("KEKA_BASE_URL is not set")?;
    let tenant_origin = Url::parse(&tenant_url)?.origin().ascii_serialization();
    let chrome_executable =
        ensure_chrome_for_testing(&locate_browsers_dir().ok_or("no home folder")?).await?;
    let profile_dir = TempDir::new()?;
    let config = configure_browser(
        &chrome_executable,
        BrowserWindow::Visible,
        profile_dir.path(),
    )?;
    let (mut browser, mut handler) = Browser::launch(config).await?;
    let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });
    // Ctrl+C ends the wait too, so the browser still closes and the profile is still deleted.
    let summary = tokio::select! {
        summary = record_clock_in_request(&browser, &tenant_origin) => summary,
        _ = tokio::signal::ctrl_c() => Err("stopped with Ctrl+C".into()),
    };
    close_browser(&mut browser).await;
    handler_task.abort();
    let summary = serde_json::to_string_pretty(&summary?)?;
    fs::write(&summary_path, format!("{summary}\n"))?;
    println!("{summary}");
    println!("written to {}", summary_path.display());
    Ok(())
}

#[allow(clippy::print_stdout, reason = "prompts for the user at the window")]
async fn record_clock_in_request(browser: &Browser, tenant_origin: &str) -> CaptureResult<Value> {
    let page = browser.new_page(tenant_origin).await?;
    // Listening from the start, so a click made before the prompt is still recorded.
    let mut requests = page.event_listener::<EventRequestWillBeSent>().await?;
    let mut extra_headers = page
        .event_listener::<EventRequestWillBeSentExtraInfo>()
        .await?;
    let mut responses = page.event_listener::<EventResponseReceived>().await?;
    let mut finished_loads = page.event_listener::<EventLoadingFinished>().await?;
    page.execute(EnableParams::default()).await?;
    println!("Sign in to Keka in the window if it asks.");
    timeout(SIGN_IN_TIME_LIMIT, wait_for_sign_in(&page, tenant_origin))
        .await
        .map_err(|_| "no sign-in within 10 minutes")?;
    // Not `goto`: a change of the `#` part never fires the load event it waits for.
    page.execute(NavigateParams::new(format!(
        "{tenant_origin}/#/me/attendance/logs"
    )))
    .await?;
    println!(
        "Click Web Clock-In or Clock-out yourself within 15 minutes; nothing is clicked for you."
    );

    let clock_in = timeout(CLICK_TIME_LIMIT, async {
        while let Some(event) = requests.next().await {
            let is_clock_in = event.request.method == "POST"
                && Url::parse(&event.request.url)
                    .is_ok_and(|url| url.path().ends_with("/webclockin"));
            if is_clock_in {
                return Some(event);
            }
        }
        None
    })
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

    let body = page
        .execute(GetRequestPostDataParams::new(request_id.clone()))
        .await
        .ok()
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
        page.execute(GetResponseBodyParams::new(request_id.clone()))
            .await
            .ok()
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

async fn wait_for_sign_in(page: &Page, tenant_origin: &str) {
    let is_signed_in_js = format!(
        "location.origin === {} && !!localStorage.getItem('access_token')",
        Value::from(tenant_origin)
    );
    loop {
        sleep(POLL_INTERVAL).await;
        // Fails on Keka's and Microsoft's sign-in pages, which is normal.
        let is_signed_in = page
            .evaluate(is_signed_in_js.as_str())
            .await
            .ok()
            .and_then(|evaluation| evaluation.into_value::<bool>().ok());
        if is_signed_in == Some(true) {
            return;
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
    use super::*;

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
