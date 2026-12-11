#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{env, fs};

use chromiumoxide::Connection;
use chromiumoxide::cdp::browser_protocol::browser::{CloseParams, GetVersionParams};
use chromiumoxide::cdp::browser_protocol::target::{CloseTargetParams, GetTargetsParams, TargetId};
use chromiumoxide::detection::{DetectionOptions, default_executable};
use chromiumoxide::types::{CdpJsonEventMessage, Command, Message};
use futures::StreamExt as _;
use keka_infra::browser::SignInError;
use keka_infra::browser::chrome_for_testing::{
    self, CHROME_VERSION, Platform, chrome_executable_path, install_chrome_zip,
};
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::store::session_file::StorageState;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify};
use tokio::time::{sleep, timeout};
use zip::write::SimpleFileOptions;

// The app runs one sign-in at a time; two Chromes at once stall on Windows CI.
static ONE_CHROME_AT_A_TIME: Mutex<()> = Mutex::const_new(());

#[tokio::test]
async fn an_installed_chrome_is_used_without_downloading() {
    let Some(platform) = Platform::current() else {
        return;
    };
    let browsers_dir = TempDir::new().unwrap();
    let executable = chrome_executable_path(browsers_dir.path(), platform);
    fs::create_dir_all(executable.parent().unwrap()).unwrap();
    fs::write(&executable, b"").unwrap();
    assert_eq!(
        chrome_for_testing::ensure_chrome_for_testing(browsers_dir.path()).await,
        Ok(executable)
    );
}

#[test]
fn install_replaces_a_broken_or_half_unpacked_install_and_older_versions_only() {
    let mut zip_bytes = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(&mut zip_bytes);
    writer
        .start_file(
            "chrome-linux64/chrome",
            SimpleFileOptions::default().unix_permissions(0o755),
        )
        .unwrap();
    writer.write_all(b"#!/bin/sh\n").unwrap();
    writer.finish().unwrap();
    let mut zip_file = tempfile::tempfile().unwrap();
    zip_file.write_all(zip_bytes.get_ref()).unwrap();

    let browsers_dir = TempDir::new().unwrap();
    let install_name = format!("cft-{CHROME_VERSION}");
    for left_over in [
        install_name.clone(),
        format!("{install_name}.partial"),
        "cft-158.0.7400.1".to_owned(),
        "chromium-1255".to_owned(),
    ] {
        fs::create_dir_all(browsers_dir.path().join(&left_over)).unwrap();
        fs::write(browsers_dir.path().join(left_over).join("stale"), b"").unwrap();
    }

    install_chrome_zip(&zip_file, browsers_dir.path()).unwrap();
    let executable = chrome_executable_path(browsers_dir.path(), Platform::Linux64);
    assert_eq!(fs::read(&executable).unwrap(), b"#!/bin/sh\n");
    assert!(
        !browsers_dir
            .path()
            .join(&install_name)
            .join("stale")
            .exists()
    );
    let mut remaining: Vec<String> = fs::read_dir(browsers_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    remaining.sort();
    assert_eq!(remaining, [install_name.as_str(), "chromium-1255"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&executable).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "executable bit kept");
    }
}

// A stand-in for Keka: the tenant page sends the browser to another origin to sign in (that
// origin's cookie must not be saved), and back on the tenant it sets its own cookies and, once the
// test has found the tab, stores the tokens after a delay and their expiry later still.
// Each connection gets its own task: Chrome opens spare connections it may never send on. The
// served paths show in a failed test's output, telling how far the page got.
async fn serve_fake_keka() -> (String, Arc<Notify>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let started_at = Instant::now();
    let tab_found = Arc::new(Notify::new());
    let tab_found_by_test = Arc::clone(&tab_found);
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let tab_found = Arc::clone(&tab_found);
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let read_bytes = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read_bytes]).into_owned();
                let Some(path) = request.split_whitespace().nth(1) else {
                    eprintln!(
                        "fake Keka got a connection with no request at {:?}",
                        started_at.elapsed()
                    );
                    return;
                };
                eprintln!("fake Keka served {path} at {:?}", started_at.elapsed());
                let (status, headers, body) = match path {
                    "/" => (
                        "200 OK",
                        String::new(),
                        format!(
                            "<script>location.href = 'http://localhost:{port}/login';</script>"
                        ),
                    ),
                    "/login" => (
                        "302 Found",
                        format!(
                            "Location: http://127.0.0.1:{port}/?code=1\r\n\
                         Set-Cookie: idsrv.session=session-value; Path=/; HttpOnly\r\n"
                        ),
                        String::new(),
                    ),
                    "/?code=1" => (
                        "200 OK",
                        "Set-Cookie: tenant_session=session-value; Path=/; HttpOnly\r\n".to_owned(),
                        "<script>
                    document.cookie = 'tenant_pref=1; max-age=3600';
                    fetch('/tab-found').then(() => {
                        setTimeout(() => {
                            localStorage.setItem('access_token', 'e30.eyJleHAiOjQxMDI0NDQ4MDB9.sig');
                            localStorage.setItem('refresh_token', 'refresh-value');
                        }, 1500);
                        setTimeout(() => localStorage.setItem('expires_at', '4102444800000'), 3000);
                    });
                </script>"
                            .to_owned(),
                    ),
                    "/tab-found" => {
                        tab_found.notified().await;
                        ("200 OK", String::new(), String::new())
                    }
                    _ => ("404 Not Found", String::new(), String::new()),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\n{headers}Content-Type: text/html\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}/"), tab_found_by_test)
}

async fn check_sign_in_against_fake_keka(chrome_executable: &Path) {
    let _one_chrome = ONE_CHROME_AT_A_TIME.lock().await;
    let (tenant_url, tab_found) = serve_fake_keka().await;
    let data_dir = TempDir::new().unwrap();
    let session_path = data_dir.path().join("session.json");
    let sign_in = async {
        tokio::join!(
            sign_in_with_keka(
                chrome_executable,
                BrowserWindow::Headless,
                &tenant_url,
                data_dir.path(),
            ),
            async {
                let sign_in_chrome = find_sign_in_chrome(&tenant_url).await;
                tab_found.notify_one();
                sign_in_chrome
            }
        )
    };
    let (state, sign_in_chrome) = timeout(Duration::from_secs(90), sign_in).await.unwrap();
    let state = state.unwrap();
    assert_chrome_gone(&sign_in_chrome).await;

    let saved: StorageState = serde_json::from_slice(&fs::read(&session_path).unwrap()).unwrap();
    assert_eq!(saved, state);
    let tenant_origin = tenant_url.trim_end_matches('/');
    assert_eq!(saved.origins.len(), 1);
    assert_eq!(
        saved
            .find_local_storage_value(tenant_origin, "refresh_token")
            .as_deref(),
        Some("refresh-value")
    );
    assert!(
        saved
            .find_local_storage_value(tenant_origin, "access_token")
            .is_some()
    );
    assert_eq!(
        saved
            .find_local_storage_value(tenant_origin, "expires_at")
            .as_deref(),
        Some("4102444800000")
    );
    let find_cookie = |name: &str| {
        let cookie = saved
            .cookies
            .iter()
            .find(|cookie| cookie.name == name)
            .unwrap();
        serde_json::to_value(cookie).unwrap()
    };
    let mut cookie_names: Vec<&str> = saved
        .cookies
        .iter()
        .map(|cookie| cookie.name.as_str())
        .collect();
    cookie_names.sort_unstable();
    assert_eq!(cookie_names, ["tenant_pref", "tenant_session"]);
    let session_cookie = find_cookie("tenant_session");
    assert_eq!(session_cookie["domain"], "127.0.0.1");
    assert_eq!(session_cookie["expires"], -1);
    assert_eq!(session_cookie["httpOnly"], true);
    assert_eq!(session_cookie["sameSite"], "Lax");
    let tenant_cookie = find_cookie("tenant_pref");
    assert!(tenant_cookie["expires"].as_f64().unwrap() > 1_700_000_000.0);
    assert_eq!(tenant_cookie["httpOnly"], false);
}

// CI sets KEKA_BROWSERS_DIR, so these run on the Chrome for Testing build the app ships.
fn find_local_chrome() -> Option<PathBuf> {
    if let Some(browsers_dir) = env::var_os("KEKA_BROWSERS_DIR") {
        return Some(chrome_executable_path(
            Path::new(&browsers_dir),
            Platform::current()?,
        ));
    }
    let found = default_executable(DetectionOptions::default()).ok();
    if found.is_none() {
        eprintln!("SKIPPED: no Chrome or Chromium on this machine for the sign-in check");
    }
    found
}

#[tokio::test]
async fn sign_in_saves_the_tokens_and_cookies_the_page_stored() {
    if let Some(chrome_executable) = find_local_chrome() {
        check_sign_in_against_fake_keka(&chrome_executable).await;
    }
}

// One command on its own CDP connection, as the app talks to Chrome; a test-wide client would
// attach to the sign-in's tab beside the app.
async fn ask_chrome<T: Command>(browser_url: &str, command: T) -> Option<T::Response> {
    let ask = async {
        let mut connection = Connection::<CdpJsonEventMessage>::connect(browser_url)
            .await
            .ok()?;
        let call_id = connection
            .submit_command(
                command.identifier(),
                None,
                serde_json::to_value(&command).ok()?,
            )
            .ok()?;
        while let Some(message) = connection.next().await {
            if let Ok(Message::Response(response)) = message
                && response.id == call_id
            {
                return serde_json::from_value(response.result?).ok();
            }
        }
        None
    };
    timeout(Duration::from_secs(10), ask).await.ok().flatten()
}

struct SignInChrome {
    browser_url: String,
    tab_id: TargetId,
    profile_dir: PathBuf,
}

// The sign-in's Chrome as the user sees it: its profile, in the temp folder, names its DevTools
// port, and its tab shows the tenant, whose port is this test's own. What each scan saw goes in the
// panic message.
async fn find_sign_in_chrome(tenant_url: &str) -> SignInChrome {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last_scan = Vec::new();
    while Instant::now() < deadline {
        last_scan.clear();
        for profile in fs::read_dir(env::temp_dir()).unwrap().flatten() {
            if Instant::now() >= deadline {
                break;
            }
            let Ok(port_file) = fs::read_to_string(profile.path().join("DevToolsActivePort"))
            else {
                continue;
            };
            let profile_dir = profile.path();
            let Some((port, browser_path)) = port_file.split_once('\n') else {
                last_scan.push(format!("{}: unreadable port file", profile_dir.display()));
                continue;
            };
            let browser_url = format!("ws://127.0.0.1:{port}{}", browser_path.trim());
            let Some(targets) = ask_chrome(&browser_url, GetTargetsParams::default()).await else {
                last_scan.push(format!(
                    "{}: {browser_url} gave no answer",
                    profile_dir.display()
                ));
                continue;
            };
            let tabs: Vec<_> = targets
                .target_infos
                .into_iter()
                .filter(|target| target.r#type == "page")
                .collect();
            let tab_urls: Vec<&str> = tabs.iter().map(|tab| tab.url.as_str()).collect();
            last_scan.push(format!(
                "{}: {browser_url}, tabs {tab_urls:?}",
                profile_dir.display()
            ));
            if let Some(tab) = tabs.into_iter().find(|tab| tab.url.starts_with(tenant_url)) {
                return SignInChrome {
                    browser_url,
                    tab_id: tab.target_id,
                    profile_dir,
                };
            }
        }
        sleep(Duration::from_millis(250)).await;
    }
    panic!(
        "no tab showed {tenant_url}; the last scan of {} saw:\n{}",
        env::temp_dir().display(),
        last_scan.join("\n")
    );
}

// The profile holds the sign-in cookies.
async fn assert_chrome_gone(sign_in_chrome: &SignInChrome) {
    assert!(!sign_in_chrome.profile_dir.exists());
    assert!(
        ask_chrome(&sign_in_chrome.browser_url, GetVersionParams::default())
            .await
            .is_none()
    );
}

#[derive(Debug, Clone, Copy)]
enum UserClose {
    // What macOS does: Chrome keeps running without the window.
    Tab,
    // What Windows and Linux do when the last window closes.
    Chrome,
}

#[tokio::test]
async fn closing_the_sign_in_window_cancels_soon_without_writing_a_session() {
    let Some(chrome_executable) = find_local_chrome() else {
        return;
    };
    let _one_chrome = ONE_CHROME_AT_A_TIME.lock().await;
    for user_close in [UserClose::Tab, UserClose::Chrome] {
        let (tenant_url, _) = serve_fake_keka().await;
        let data_dir = TempDir::new().unwrap();
        let sign_in = async {
            let outcome = sign_in_with_keka(
                &chrome_executable,
                BrowserWindow::Headless,
                &format!("{tenant_url}stays-signed-out"),
                data_dir.path(),
            )
            .await;
            (outcome, Instant::now())
        };
        let close = async {
            let sign_in_chrome = find_sign_in_chrome(&tenant_url).await;
            let browser_url = &sign_in_chrome.browser_url;
            match user_close {
                UserClose::Tab => {
                    let close_tab = CloseTargetParams::new(sign_in_chrome.tab_id.clone());
                    ask_chrome(browser_url, close_tab).await.unwrap();
                }
                // Chrome may quit before it answers.
                UserClose::Chrome => {
                    let _ = ask_chrome(browser_url, CloseParams::default()).await;
                }
            }
            (sign_in_chrome, Instant::now())
        };
        let ((outcome, ended_at), (sign_in_chrome, closed_at)) =
            timeout(Duration::from_secs(90), async {
                tokio::join!(sign_in, close)
            })
            .await
            .unwrap();
        assert_eq!(outcome, Err(SignInError::Cancelled), "{user_close:?}");
        assert!(
            ended_at - closed_at < Duration::from_secs(10),
            "{user_close:?} took {:?}",
            ended_at - closed_at
        );
        assert!(!data_dir.path().join("session.json").exists());
        assert_chrome_gone(&sign_in_chrome).await;
    }
}

#[tokio::test]
#[ignore = "downloads the pinned Chrome for Testing (~200 MB)"]
async fn the_pinned_chrome_for_testing_downloads_and_signs_in() {
    let temp_dir = TempDir::new().unwrap();
    let browsers_dir =
        env::var_os("KEKA_BROWSERS_DIR").map_or_else(|| temp_dir.path().to_owned(), PathBuf::from);
    let chrome_executable = chrome_for_testing::ensure_chrome_for_testing(&browsers_dir)
        .await
        .unwrap();
    check_sign_in_against_fake_keka(&chrome_executable).await;
}
