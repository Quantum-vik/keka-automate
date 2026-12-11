#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::{env, fs};

use chromiumoxide::detection::{DetectionOptions, default_executable};
use keka_infra::browser::SignInError;
use keka_infra::browser::chrome_for_testing::{
    self, CHROME_VERSION, Platform, chrome_executable_path, install_chrome_zip,
};
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::store::session_file::StorageState;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use zip::write::SimpleFileOptions;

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

// A stand-in for Keka: the tenant page sends the browser to another origin to sign in (a session
// cookie), and back on the tenant it stores the tokens after a delay and their expiry later still.
// Each connection gets its own task: Chrome opens spare connections it may never send on. The
// served paths show in a failed test's output, telling how far the page got.
async fn serve_fake_keka() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = vec![0; 4096];
                let read_bytes = stream.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read_bytes]).into_owned();
                let Some(path) = request.split_whitespace().nth(1) else {
                    return;
                };
                eprintln!("fake Keka served {path}");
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
                        String::new(),
                        "<script>
                    document.cookie = 'tenant_pref=1; max-age=3600';
                    setTimeout(() => {
                        localStorage.setItem('access_token', 'e30.eyJleHAiOjQxMDI0NDQ4MDB9.sig');
                        localStorage.setItem('refresh_token', 'refresh-value');
                    }, 1500);
                    setTimeout(() => localStorage.setItem('expires_at', '4102444800000'), 3000);
                </script>"
                            .to_owned(),
                    ),
                    "/close" => (
                        "200 OK",
                        String::new(),
                        "<script>
                    setTimeout(() => window.close(), 500);
                </script>"
                            .to_owned(),
                    ),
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
    format!("http://127.0.0.1:{port}/")
}

async fn check_sign_in_against_fake_keka(chrome_executable: &Path) {
    let tenant_url = serve_fake_keka().await;
    let data_dir = TempDir::new().unwrap();
    let session_path = data_dir.path().join("session.json");
    let state = sign_in_with_keka(
        chrome_executable,
        BrowserWindow::Headless,
        &tenant_url,
        data_dir.path(),
    )
    .await
    .unwrap();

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
    let session_cookie = find_cookie("idsrv.session");
    assert_eq!(session_cookie["domain"], "localhost");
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

#[tokio::test]
async fn closing_the_sign_in_tab_cancels_without_writing_a_session() {
    let Some(chrome_executable) = find_local_chrome() else {
        return;
    };
    let tenant_url = serve_fake_keka().await;
    let data_dir = TempDir::new().unwrap();
    let outcome = sign_in_with_keka(
        &chrome_executable,
        BrowserWindow::Headless,
        &format!("{tenant_url}close"),
        data_dir.path(),
    )
    .await;
    assert_eq!(outcome, Err(SignInError::Cancelled));
    assert!(!data_dir.path().join("session.json").exists());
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
