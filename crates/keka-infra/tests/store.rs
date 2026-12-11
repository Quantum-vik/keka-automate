#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use keka_app::ports::SessionRepo as _;
use keka_domain::history::{HistoryEntry, HistoryKind};
use keka_domain::session::{AccessToken, IdToken, RefreshToken, TokenSet};
use keka_domain::time_off::{TimeOff, TimeOffKind};
use keka_infra::browser::signin::build_storage_state;
use keka_infra::store::env_file::{self, EnvFile};
use keka_infra::store::lock::SessionLock;
use keka_infra::store::session_file::{self, StorageState, TenantSession};
use keka_infra::store::{self, history_file, time_off_file};
use serde_json::{Value, json};
use tempfile::TempDir;

fn sample_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/samples")
        .join(name)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn copy_sample_history(data_dir: &Path) {
    fs::create_dir_all(data_dir.join("logs")).unwrap();
    fs::copy(
        sample_path("history.jsonl"),
        data_dir.join("logs/history.jsonl"),
    )
    .unwrap();
}

#[test]
fn env_samples_parse_to_their_expected_json() {
    for name in ["plain", "bom-quoted"] {
        let text = fs::read_to_string(sample_path(&format!("{name}.env"))).unwrap();
        let parsed: Value = EnvFile::parse(&text)
            .iter()
            .map(|(key, value)| (key.to_owned(), json!(value)))
            .collect();
        assert_eq!(
            parsed,
            read_json(&sample_path(&format!("{name}.expected.json"))),
            "{name}"
        );
    }
}

#[test]
fn env_update_keeps_key_order_and_leaves_the_file_0600() {
    let data_dir = TempDir::new().unwrap();
    let env_path = data_dir.path().join(".env");
    fs::copy(sample_path("bom-quoted.env"), &env_path).unwrap();
    let updates = [("KEKA_EMAIL", "new@example.com"), ("KEKA_ONBOARDED", "1")];
    env_file::update_env_file(data_dir.path(), &updates).unwrap();
    assert_eq!(
        fs::read_to_string(&env_path).unwrap(),
        "# Keka credentials + settings. Private — keep chmod 600.\n\
         KEKA_BASE_URL=https://example.keka.com\nKEKA_EMAIL=new@example.com\n\
         KEKA_PASSWORD=fake=pass'word\nKEKA_IN_TIME=09:30\nKEKA_ONBOARDED=1\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&env_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(
        fs::read_dir(data_dir.path()).unwrap().count(),
        1,
        "no temporary file left"
    );
}

#[test]
fn env_update_rejects_line_breaks_that_would_inject_keys() {
    let data_dir = TempDir::new().unwrap();
    for value in ["x\nKEKA_PASSWORD=stolen", "x\rKEKA_PASSWORD=stolen"] {
        let error = env_file::update_env_file(data_dir.path(), &[("KEKA_EMAIL", value)]);
        assert_eq!(error.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }
    assert!(!data_dir.path().join(".env").exists());
}

#[test]
fn empty_env_value_counts_as_unset() {
    let env_file = EnvFile::parse("KEKA_IN_TIME=\nKEKA_OUT_TIME=18:00\n");
    assert_eq!(env_file.setting_with_env_override("KEKA_IN_TIME"), None);
    assert_eq!(
        env_file
            .setting_with_env_override("KEKA_OUT_TIME")
            .as_deref(),
        Some("18:00")
    );
}

#[test]
fn history_reads_back_the_seven_good_lines_and_appends_them_again() {
    let data_dir = TempDir::new().unwrap();
    copy_sample_history(data_dir.path());
    let entries = history_file::read_history(data_dir.path(), 200);
    assert_eq!(entries.len(), 7);
    assert_eq!(entries[5].kind, HistoryKind::Info);
    assert_eq!(history_file::read_history(data_dir.path(), 2), entries[5..]);

    let fresh_dir = TempDir::new().unwrap();
    for entry in &entries {
        history_file::append_history_entry(fresh_dir.path(), entry).unwrap();
    }
    assert_eq!(history_file::read_history(fresh_dir.path(), 200), entries);
}

#[test]
fn history_append_after_a_torn_line_starts_a_fresh_line() {
    let data_dir = TempDir::new().unwrap();
    copy_sample_history(data_dir.path()); // ends in a half-written line
    let entry = HistoryEntry {
        timestamp_ms: 1_796_960_000_000,
        time: "09:00".into(),
        date: "2026-12-11".into(),
        kind: HistoryKind::In,
        message: "Clocked in".into(),
    };
    history_file::append_history_entry(data_dir.path(), &entry).unwrap();
    let entries = history_file::read_history(data_dir.path(), 200);
    assert_eq!(entries.len(), 8);
    assert_eq!(entries.last(), Some(&entry));
}

#[test]
fn time_off_round_trips_and_is_cleaned_on_write() {
    let data_dir = TempDir::new().unwrap();
    let time_off_path = data_dir.path().join("timeoff.json");
    fs::copy(sample_path("timeoff.json"), &time_off_path).unwrap();
    let entries = time_off_file::read_time_off(data_dir.path());
    assert_eq!(entries.len(), 3);
    assert_eq!(
        time_off_file::write_time_off(data_dir.path(), entries.clone()).unwrap(),
        entries
    );
    assert_eq!(
        read_json(&time_off_path),
        read_json(&sample_path("timeoff.json"))
    );

    let day_off = |date: &str, kind: TimeOffKind, note: &str| TimeOff {
        date: date.into(),
        kind,
        note: note.into(),
    };
    let saved = time_off_file::write_time_off(
        data_dir.path(),
        vec![
            day_off(" 2026-12-25 ", TimeOffKind::Wfh, &"x".repeat(100)),
            day_off("2026-12-25", TimeOffKind::Holiday, ""),
            day_off("2026-02-30", TimeOffKind::Leave, ""),
            day_off("2026-01-02", TimeOffKind::Leave, ""),
        ],
    )
    .unwrap();
    let saved_days: Vec<_> = saved
        .iter()
        .map(|entry| (entry.date.as_str(), entry.kind))
        .collect();
    assert_eq!(
        saved_days,
        [
            ("2026-01-02", TimeOffKind::Leave),
            ("2026-12-25", TimeOffKind::Wfh)
        ]
    );
    assert_eq!(saved[1].note.len(), 80);
}

#[test]
fn hand_edited_time_off_fields_are_read_one_by_one() {
    let data_dir = TempDir::new().unwrap();
    let hand_edited = r#"[{"date": "2026-12-11", "kind": " Holiday", "note": null},
                          {"date": "2026-12-12", "kind": 5, "note": "Trip"},
                          {"date": "bad"}, "junk"]"#;
    fs::write(data_dir.path().join("timeoff.json"), hand_edited).unwrap();
    let entries = time_off_file::read_time_off(data_dir.path());
    let read_back: Vec<_> = entries
        .iter()
        .map(|entry| (entry.date.as_str(), entry.kind, entry.note.as_str()))
        .collect();
    assert_eq!(
        read_back,
        [
            ("2026-12-11", TimeOffKind::Holiday, ""),
            ("2026-12-12", TimeOffKind::Leave, "Trip")
        ]
    );
}

#[test]
fn session_round_trips_with_unknown_fields_and_hides_secrets_in_debug() {
    let mut fixture = read_json(&sample_path("session.json"));
    fixture["unknownTop"] = json!({"secret": "top-secret"});
    fixture["cookies"][0]["partitionKey"] = json!("kept");
    fixture["origins"][0]["unknownOrigin"] = json!(1);
    fixture["origins"][0]["localStorage"][0]["unknownItem"] = json!(null);
    let data_dir = TempDir::new().unwrap();
    let state: StorageState = serde_json::from_value(fixture.clone()).unwrap();
    session_file::write_session(data_dir.path(), &state).unwrap();
    assert_eq!(read_json(&data_dir.path().join("session.json")), fixture);
    assert_eq!(session_file::read_session(data_dir.path()).unwrap(), state);
    let debug_text = format!("{state:?}");
    for secret in ["fake-refresh-token", "fake-identity", "top-secret"] {
        assert!(!debug_text.contains(secret), "{secret}");
    }
}

#[test]
fn session_lock_excludes_a_second_holder_until_released() {
    let data_dir = TempDir::new().unwrap();
    let held_lock = SessionLock::acquire(data_dir.path(), Duration::ZERO).unwrap();
    assert!(SessionLock::acquire(data_dir.path(), Duration::ZERO).is_none());
    drop(held_lock);
    assert!(SessionLock::acquire(data_dir.path(), Duration::ZERO).is_some());
}

#[test]
fn session_lock_creates_a_missing_data_dir() {
    let parent_dir = TempDir::new().unwrap();
    let fresh_data_dir = parent_dir.path().join("Auto-Keka");
    assert!(SessionLock::acquire(&fresh_data_dir, Duration::ZERO).is_some());
    assert!(fresh_data_dir.join("session.lock").exists());
}

#[test]
fn pause_and_resume_toggle_the_flag() {
    let data_dir = TempDir::new().unwrap();
    assert!(!store::is_paused(data_dir.path()));
    store::pause(data_dir.path()).unwrap();
    assert!(store::is_paused(data_dir.path()));
    store::resume(data_dir.path()).unwrap();
    store::resume(data_dir.path()).unwrap();
    assert!(!store::is_paused(data_dir.path()));
}

#[test]
fn dismissing_an_older_failure_keeps_the_newer_mark() {
    let data_dir = TempDir::new().unwrap();
    assert_eq!(store::read_dismissed_failure_ms(data_dir.path()), 0);
    store::dismiss_failure(data_dir.path(), 20).unwrap();
    store::dismiss_failure(data_dir.path(), 10).unwrap();
    assert_eq!(store::read_dismissed_failure_ms(data_dir.path()), 20);
}

#[test]
fn stored_license_key_has_no_whitespace_so_1_0_24_reads_it() {
    let data_dir = TempDir::new().unwrap();
    store::write_license_key(data_dir.path(), "  abc\r\ndef.sig \n").unwrap();
    assert_eq!(
        fs::read_to_string(data_dir.path().join("license.key")).unwrap(),
        "abcdef.sig"
    );
    assert_eq!(
        store::read_license_key(data_dir.path()).as_deref(),
        Some("abcdef.sig")
    );
}

#[test]
fn remote_token_round_trips() {
    let data_dir = TempDir::new().unwrap();
    assert_eq!(store::read_remote_token(data_dir.path()), None);
    store::write_remote_token(data_dir.path(), "tok").unwrap();
    assert_eq!(
        store::read_remote_token(data_dir.path()).as_deref(),
        Some("tok")
    );
}

// 1.0.24's real keka_common functions, compiled alone from its source (stdlib only) with paths
// into the data dir: importing keka_common would touch the real data folder and need Playwright.
const PYTHON_SCRIPT: &str = r#"
import ast, base64, json, os, sys, time
repo, data_dir, mode = sys.argv[1:]
src = ast.parse(open(os.path.join(repo, "keka_common.py"), encoding="utf-8").read())
names = {"_load_env", "_jwt_exp", "session_health", "read_history", "load_timeoff", "_valid_date",
         "_acquire_session_lock", "_release_session_lock"}
from datetime import datetime
ns = {"os": os, "sys": sys, "json": json, "time": time, "base64": base64, "datetime": datetime,
      "ENV_FILE": os.path.join(data_dir, ".env"),
      "SESSION_FILE": os.path.join(data_dir, "session.json"),
      "HISTORY_FILE": os.path.join(data_dir, "logs", "history.jsonl"),
      "TIMEOFF_FILE": os.path.join(data_dir, "timeoff.json"),
      "SESSION_LOCK_FILE": os.path.join(data_dir, "session.lock")}
exec(compile(ast.Module([n for n in src.body if getattr(n, "name", "") in names], []),
             "keka_common.py", "exec"), ns)
if mode == "hold":
    lock = ns["_acquire_session_lock"](timeout=0)
    print("held" if lock else "busy", flush=True)
    sys.stdin.read()
else:
    print(json.dumps({"env": ns["_load_env"](), "health": ns["session_health"](),
                      "history": ns["read_history"](), "timeoff": ns["load_timeoff"](),
                      "lock_free": ns["_acquire_session_lock"](timeout=0) is not None}))
"#;

fn find_python() -> Option<&'static str> {
    ["python3", "python"].into_iter().find(|name| {
        Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    })
}

fn python_command(python: &str, mode: &str, data_dir: &Path) -> Command {
    let mut command = Command::new(python);
    command
        .args(["-c", PYTHON_SCRIPT])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg(data_dir)
        .arg(mode);
    command
}

fn read_with_python(python: &str, data_dir: &Path) -> Value {
    let output = python_command(python, "read", data_dir).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn python_reads_rust_written_files_and_shares_the_session_lock() {
    let Some(python) = find_python() else {
        eprintln!("SKIPPED: no python3 or python on PATH for the 1.0.24 interop check");
        return;
    };

    let data_dir_guard = TempDir::new().unwrap();
    let data_dir = data_dir_guard.path();
    let env_text = fs::read_to_string(sample_path("bom-quoted.env")).unwrap();
    let parsed_env = EnvFile::parse(&env_text);
    env_file::update_env_file(data_dir, &parsed_env.iter().collect::<Vec<_>>()).unwrap();
    let session: StorageState =
        serde_json::from_value(read_json(&sample_path("session.json"))).unwrap();
    session_file::write_session(data_dir, &session).unwrap();
    let fixture_dir = TempDir::new().unwrap();
    copy_sample_history(fixture_dir.path());
    for entry in history_file::read_history(fixture_dir.path(), 200) {
        history_file::append_history_entry(data_dir, &entry).unwrap();
    }
    fs::copy(sample_path("timeoff.json"), data_dir.join("timeoff.json")).unwrap();
    time_off_file::write_time_off(data_dir, time_off_file::read_time_off(data_dir)).unwrap();

    let held_lock = SessionLock::acquire(data_dir, Duration::ZERO).unwrap();
    let python_view = read_with_python(python, data_dir);
    drop(held_lock);
    assert_eq!(
        python_view["env"],
        read_json(&sample_path("bom-quoted.expected.json"))
    );
    let health = &python_view["health"];
    assert_eq!(health["exists"], true);
    assert_eq!(health["token_exp"], 1_796_905_800);
    assert_eq!(health["identity_exp"], json!(1_796_931_000.123_456));
    assert_eq!(health["remember_exp"], json!(1_797_651_000.654_321));
    assert_eq!(python_view["history"].as_array().unwrap().len(), 7);
    assert_eq!(
        python_view["timeoff"],
        read_json(&sample_path("timeoff.json"))
    );
    assert_eq!(
        python_view["lock_free"], false,
        "Python took session.lock while Rust held it"
    );

    let mut python_holder = python_command(python, "hold", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first_line = String::new();
    BufReader::new(python_holder.stdout.take().unwrap())
        .read_line(&mut first_line)
        .unwrap();
    assert_eq!(first_line.trim(), "held");
    let rust_attempt = SessionLock::acquire(data_dir, Duration::ZERO);
    assert!(
        rust_attempt.is_none(),
        "Rust took session.lock while Python held it"
    );
    drop(python_holder.stdin.take());
    assert!(python_holder.wait().unwrap().success());
    assert!(SessionLock::acquire(data_dir, Duration::from_secs(5)).is_some());
}

#[test]
fn python_reads_the_session_rust_wrote_after_a_refresh() {
    let Some(python) = find_python() else {
        eprintln!("SKIPPED: no python3 or python on PATH for the 1.0.24 interop check");
        return;
    };
    let data_dir = TempDir::new().unwrap();
    fs::copy(
        sample_path("session.json"),
        data_dir.path().join("session.json"),
    )
    .unwrap();
    // JWT-shaped tokens whose `exp` is 2100-01-01.
    let refreshed = TokenSet {
        access_token: AccessToken::new("e30.eyJleHAiOjQxMDI0NDQ4MDB9.new-access".to_owned()),
        refresh_token: Some(RefreshToken::new("rotated-refresh-token".to_owned())),
        id_token: Some(IdToken::new(
            "e30.eyJleHAiOjQxMDI0NDQ4MDB9.new-id".to_owned(),
        )),
        expires_at_ms: 4_102_444_800_000,
    };
    let lock = SessionLock::acquire(data_dir.path(), Duration::ZERO).unwrap();
    TenantSession::new(data_dir.path(), "https://example.keka.com")
        .write_tokens(&lock, &refreshed, 4_102_358_400_000)
        .unwrap();
    drop(lock);
    let health = &read_with_python(python, data_dir.path())["health"];
    assert_eq!(health["token_exp"], 4_102_444_800_i64);
    assert_eq!(health["token_valid"], true);
    assert_eq!(
        health["identity_exp"],
        json!(1_796_931_000.123_456),
        "cookies kept"
    );
}

#[test]
fn storage_state_from_browser_cookies_matches_playwrights_and_python_reads_it() {
    let fixture = read_json(&sample_path("session.json"));
    let browser_cookies: Vec<chromiumoxide::cdp::browser_protocol::network::Cookie> =
        fixture["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cookie| {
                let mut browser_cookie = json!({
                    "name": cookie["name"], "value": cookie["value"], "domain": cookie["domain"],
                    "path": cookie["path"], "expires": cookie["expires"], "size": 10,
                    "httpOnly": cookie["httpOnly"], "secure": cookie["secure"],
                    "session": cookie["expires"] == -1, "priority": "Medium",
                    "sourceScheme": "Secure", "sourcePort": 443,
                });
                // Chrome leaves `sameSite` out when the site set none; Playwright saves that as Lax.
                if cookie["name"] != "fake-session-cookie" {
                    browser_cookie["sameSite"] = cookie["sameSite"].clone();
                }
                serde_json::from_value(browser_cookie).unwrap()
            })
            .collect();
    let fixture_origin = &fixture["origins"][0];
    let local_storage = fixture_origin["localStorage"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["name"].as_str().unwrap().to_owned(),
                item["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect();

    let state = build_storage_state(
        &browser_cookies,
        fixture_origin["origin"].as_str().unwrap(),
        local_storage,
    );
    assert_eq!(serde_json::to_value(&state).unwrap(), fixture);

    let Some(python) = find_python() else {
        eprintln!("SKIPPED: no python3 or python on PATH for the 1.0.24 interop check");
        return;
    };
    let data_dir = TempDir::new().unwrap();
    session_file::write_session(data_dir.path(), &state).unwrap();
    let health = &read_with_python(python, data_dir.path())["health"];
    assert_eq!(health["token_exp"], 1_796_905_800);
    assert_eq!(health["identity_exp"], json!(1_796_931_000.123_456));
    assert_eq!(health["remember_exp"], json!(1_797_651_000.654_321));
}
