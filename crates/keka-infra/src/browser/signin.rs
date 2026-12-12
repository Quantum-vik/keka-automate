use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chromiumoxide::cdp::browser_protocol::network::Cookie as BrowserCookie;
use chromiumoxide::cdp::browser_protocol::target::{
    CloseTargetParams, CreateTargetParams, GetTargetsParams, TargetId,
};
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::error::CdpError;
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures::StreamExt as _;
use reqwest::Url;
use serde_json::{Map, json};
use tempfile::TempDir;
use tokio::time::{sleep, timeout};

use super::{SignInError, remove_dir_if_present};
use crate::store::lock::SessionLock;
use crate::store::session_file::{
    Cookie, LOCK_TIMEOUT, Origin, StorageItem, StorageState, write_session,
};

pub(crate) const SIGN_IN_TIME_LIMIT: Duration = Duration::from_mins(10);
// chromiumoxide's 20 s is too short for a first start while Windows Defender scans a fresh Chrome.
const LAUNCH_TIMEOUT: Duration = Duration::from_mins(1);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
// Once Chrome has exited, chromiumoxide never answers: its 30 s request timeout doesn't fire then.
pub const CDP_ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
// chromiumoxide never answers once Chrome has exited; a running Chrome gets chromiumoxide's own
// 30 s to open the tab.
const OPEN_TAB_TIMEOUT: Duration = Duration::from_secs(30);
// A Chrome busy during MFA can miss a few checks without the sign-in ending.
const CDP_SILENCE_LIMIT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
const PROFILE_DELETE_ATTEMPTS: u32 = 10;
const PROFILE_DELETE_RETRY_INTERVAL: Duration = Duration::from_millis(500);
const REQUIRED_STORAGE_KEYS: [&str; 3] = ["access_token", "refresh_token", "expires_at"];
// An expiry in seconds stays below this until the year 33658.
const EARLIEST_EXPIRY_MS: i64 = 1_000_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserWindow {
    Visible,
    Headless,
}

// Replaces `data_dir`'s session.json whole, as 1.0.24's Playwright save did: a sign-in is a new
// session. Its own task, so a caller that stops waiting can't leave Chrome, or the profile holding
// the sign-in cookies, behind.
pub async fn sign_in_with_keka(
    chrome_executable: &Path,
    window: BrowserWindow,
    tenant_url: &str,
    data_dir: &Path,
) -> Result<StorageState, SignInError> {
    let parsed_tenant_url = Url::parse(tenant_url).map_err(|_| SignInError::InvalidTenantUrl)?;
    let session = SignInSession {
        chrome_executable: chrome_executable.to_owned(),
        window,
        tenant_url: tenant_url.to_owned(),
        tenant_origin: parsed_tenant_url.origin().ascii_serialization(),
        tenant_host: parsed_tenant_url
            .host_str()
            .ok_or(SignInError::InvalidTenantUrl)?
            .to_owned(),
        data_dir: data_dir.to_owned(),
    };
    tokio::spawn(async move {
        let profile_dir = TempDir::new().map_err(|error| {
            SignInError::BrowserUnavailable(format!("no browser profile folder: {}", error.kind()))
        })?;
        let signed_in = session.run_in_browser(profile_dir.path()).await;
        delete_profile_dir(profile_dir.path()).await;
        signed_in
    })
    .await
    .unwrap_or_else(|_| {
        Err(SignInError::BrowserUnavailable(
            "the sign-in stopped".to_owned(),
        ))
    })
}

#[derive(Debug)]
struct SignInSession {
    chrome_executable: PathBuf,
    window: BrowserWindow,
    tenant_url: String,
    tenant_origin: String,
    tenant_host: String,
    data_dir: PathBuf,
}

impl SignInSession {
    async fn run_in_browser(&self, profile_dir: &Path) -> Result<StorageState, SignInError> {
        let config = configure_browser(&self.chrome_executable, self.window, profile_dir)?;
        let (mut browser, mut handler) = Browser::launch(config).await.map_err(|error| {
            let reason = match error {
                CdpError::LaunchTimeout(_) => "Chrome did not start in time",
                CdpError::LaunchExit(..) => "Chrome exited as it started",
                _ => "Chrome did not start",
            };
            SignInError::BrowserUnavailable(reason.to_owned())
        })?;
        let handler_task = tokio::spawn(async move { while handler.next().await.is_some() {} });
        let saved = async {
            let state = timeout(
                SIGN_IN_TIME_LIMIT,
                self.wait_for_signed_in_session(&mut browser),
            )
            .await
            .unwrap_or(Err(SignInError::TimedOut))?;
            let lock_dir = self.data_dir.clone();
            let _lock =
                tokio::task::spawn_blocking(move || SessionLock::acquire(&lock_dir, LOCK_TIMEOUT))
                    .await
                    .ok()
                    .flatten()
                    .ok_or(SignInError::SessionLockBusy)?;
            write_session(&self.data_dir, &state)
                .map_err(|error| SignInError::SaveSession(error.kind()))?;
            Ok(state)
        }
        .await;
        close_browser(&mut browser).await;
        handler_task.abort();
        saved
    }

    async fn wait_for_signed_in_session(
        &self,
        browser: &mut Browser,
    ) -> Result<StorageState, SignInError> {
        let sign_in_tab = open_only_tab(browser, &self.tenant_url).await?;
        // Checked in the page, so other sites' storage never reaches this process.
        let read_local_storage_js = format!(
            "location.origin === {} ? Object.entries(localStorage) : null",
            json!(self.tenant_origin)
        );
        let mut last_answer_at = Instant::now();
        loop {
            sleep(POLL_INTERVAL).await;
            if let Some(chrome_exit) = read_chrome_exit(browser) {
                return Err(chrome_exit);
            }
            // macOS keeps Chrome running with no window, so the tab, not the process, says the
            // user closed it.
            match list_open_tabs(browser).await {
                Some(tabs) if !tabs.contains(&sign_in_tab) => {
                    return Err(SignInError::Cancelled);
                }
                Some(_) => last_answer_at = Instant::now(),
                None if last_answer_at.elapsed() >= CDP_SILENCE_LIMIT => {
                    return Err(SignInError::BrowserUnavailable(
                        "Chrome stopped answering".to_owned(),
                    ));
                }
                None => continue,
            }
            let Some(page) = find_attached_page(browser, &sign_in_tab).await else {
                continue;
            };
            // Reads fail while the page is on Keka's or Microsoft's sign-in, which is normal.
            let Some(local_storage): Option<Vec<(String, String)>> =
                evaluate_in_current_context(&page, &read_local_storage_js)
                    .await
                    .and_then(|value| serde_json::from_value(value).ok())
            else {
                continue;
            };
            if !holds_session_tokens(&local_storage) {
                continue;
            }
            let Some(cookies) = timeout(CDP_ANSWER_TIMEOUT, browser.get_cookies())
                .await
                .ok()
                .and_then(Result::ok)
            else {
                continue;
            };
            let keka_cookies: Vec<BrowserCookie> = cookies
                .into_iter()
                .filter(|cookie| is_keka_cookie(&cookie.domain, &self.tenant_host))
                .collect();
            return Ok(build_storage_state(
                &keka_cookies,
                &self.tenant_origin,
                local_storage,
            ));
        }
    }
}

// Not `new_page`: it waits for the page to load and fails if the tab closes first. Not a blank tab
// sent on by script: on Windows that navigation was sometimes never made. Chrome opens the URL
// itself, and the page handle is picked up once it attaches (`find_attached_page`).
pub async fn open_only_tab(browser: &mut Browser, url: &str) -> Result<TargetId, SignInError> {
    let created = timeout(
        OPEN_TAB_TIMEOUT,
        browser.execute(CreateTargetParams::new(url)),
    )
    .await
    .ok()
    .and_then(Result::ok);
    let Some(created) = created else {
        return Err(read_chrome_exit(browser).unwrap_or_else(|| {
            SignInError::BrowserUnavailable("Chrome opened no page".to_owned())
        }));
    };
    let tab = created.result.target_id;
    close_other_tabs(browser, &tab).await;
    Ok(tab)
}

pub async fn find_attached_page(browser: &Browser, tab: &TargetId) -> Option<Page> {
    timeout(CDP_ANSWER_TIMEOUT, browser.get_page(tab.clone()))
        .await
        .ok()?
        .ok()
}

// On Windows and Linux, closing the window quits Chrome.
pub fn read_chrome_exit(browser: &mut Browser) -> Option<SignInError> {
    let status = browser.try_wait().ok().flatten()?;
    Some(if status.success() {
        SignInError::Cancelled
    } else {
        SignInError::BrowserUnavailable("Chrome stopped".to_owned())
    })
}

// Microsoft's sign-in cookies (`ESTSAUTH…`) open the user's whole Microsoft 365 account.
fn is_keka_cookie(cookie_domain: &str, tenant_host: &str) -> bool {
    let domain = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    domain == tenant_host.to_ascii_lowercase()
        || domain == "keka.com"
        || domain.ends_with(".keka.com")
}

pub fn configure_browser(
    chrome_executable: &Path,
    window: BrowserWindow,
    profile_dir: &Path,
) -> Result<BrowserConfig, SignInError> {
    // chromiumoxide accepts any certificate unless told not to, and users type passwords here.
    let mut config = BrowserConfig::builder()
        .chrome_executable(chrome_executable)
        .user_data_dir(profile_dir)
        .viewport(None)
        .launch_timeout(LAUNCH_TIMEOUT)
        .respect_https_errors();
    config = match window {
        BrowserWindow::Visible => config.with_head(),
        BrowserWindow::Headless => config.new_headless_mode(),
    };
    // As 1.0.24's Playwright does: Ubuntu 24.04's AppArmor blocks Chrome's user-namespace
    // sandbox for a browser outside /opt.
    if cfg!(target_os = "linux") {
        config = config.no_sandbox();
    }
    config
        .build()
        .map_err(|_| SignInError::BrowserUnavailable("no usable Chrome executable".to_owned()))
}

// Trims quotes as the token refresh's read does, so a JSON-quoted `""` doesn't count.
fn holds_session_tokens(local_storage: &[(String, String)]) -> bool {
    let read_value = |name: &str| {
        local_storage
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().trim_matches('"'))
            .filter(|value| !value.is_empty())
    };
    REQUIRED_STORAGE_KEYS
        .iter()
        .all(|name| read_value(name).is_some())
        && read_value("expires_at")
            .and_then(|expires_at| expires_at.parse::<i64>().ok())
            .is_some_and(|expires_at_ms| expires_at_ms >= EARLIEST_EXPIRY_MS)
}

// Waited for, so Windows releases the profile folder before it is deleted.
pub async fn close_browser(browser: &mut Browser) {
    if !matches!(browser.try_wait(), Ok(Some(_))) {
        let _ = timeout(CDP_ANSWER_TIMEOUT, browser.close()).await;
    }
    if timeout(CLOSE_TIMEOUT, browser.wait()).await.is_err() {
        let _ = browser.kill().await;
    }
}

// Windows may keep Chrome's files locked a moment after it exits.
pub async fn delete_profile_dir(profile_dir: &Path) {
    for _ in 0..PROFILE_DELETE_ATTEMPTS {
        if remove_dir_if_present(profile_dir).is_ok() {
            return;
        }
        sleep(PROFILE_DELETE_RETRY_INTERVAL).await;
    }
}

async fn list_open_tabs(browser: &Browser) -> Option<Vec<TargetId>> {
    let targets = timeout(
        CDP_ANSWER_TIMEOUT,
        browser.execute(GetTargetsParams::default()),
    )
    .await
    .ok()?
    .ok()?;
    Some(
        targets
            .result
            .target_infos
            .into_iter()
            .filter(|target| target.r#type == "page")
            .map(|target| target.target_id)
            .collect(),
    )
}

// Chrome opens its own start tab, which would sit beside Keka's.
async fn close_other_tabs(browser: &Browser, sign_in_tab: &TargetId) {
    for tab in list_open_tabs(browser).await.unwrap_or_default() {
        if tab != *sign_in_tab {
            let _ = timeout(
                CDP_ANSWER_TIMEOUT,
                browser.execute(CloseTargetParams::new(tab)),
            )
            .await;
        }
    }
}

// Not `page.evaluate`: it sends the execution context id chromiumoxide last saw, which a
// cross-origin navigation can leave pointing at a context that is gone. With none, Chrome uses the
// page's current one.
pub async fn evaluate_in_current_context(page: &Page, js: &str) -> Option<serde_json::Value> {
    let evaluation = EvaluateParams {
        return_by_value: Some(true),
        ..EvaluateParams::new(js)
    };
    let answer = timeout(CDP_ANSWER_TIMEOUT, page.execute(evaluation))
        .await
        .ok()?
        .ok()?;
    answer.result.result.value
}

// Playwright's `storageState()` shape: its 8 cookie fields, `sameSite` defaulting to Lax, and
// `expires` -1 for a session cookie.
#[must_use]
pub fn build_storage_state(
    cookies: &[BrowserCookie],
    tenant_origin: &str,
    local_storage: Vec<(String, String)>,
) -> StorageState {
    let cookies = cookies
        .iter()
        .map(|cookie| {
            let expires = if cookie.session {
                json!(-1)
            } else {
                json!(cookie.expires)
            };
            let same_site = cookie.same_site.as_ref().map_or("Lax", AsRef::as_ref);
            let other_fields = [
                ("domain", json!(cookie.domain)),
                ("path", json!(cookie.path)),
                ("expires", expires),
                ("httpOnly", json!(cookie.http_only)),
                ("secure", json!(cookie.secure)),
                ("sameSite", json!(same_site)),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
            Cookie {
                name: cookie.name.clone(),
                value: cookie.value.clone(),
                other_fields,
            }
        })
        .collect();
    let local_storage = local_storage
        .into_iter()
        .map(|(name, value)| StorageItem {
            name,
            value,
            other_fields: Map::new(),
        })
        .collect();
    StorageState {
        cookies,
        origins: vec![Origin {
            origin: tenant_origin.to_owned(),
            local_storage,
            other_fields: Map::new(),
        }],
        other_fields: Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_in_browser_refuses_bad_certificates() {
        let config = configure_browser(
            Path::new("chrome"),
            BrowserWindow::Visible,
            Path::new("profile"),
        )
        .unwrap();
        assert!(format!("{config:?}").contains("ignore_https_errors: false"));
    }

    #[test]
    fn sign_in_waits_for_both_tokens_and_an_expiry_in_ms() {
        let local_storage_with = |expires_at: &str, refresh_token: &str| {
            vec![
                ("access_token".to_owned(), "access".to_owned()),
                ("refresh_token".to_owned(), refresh_token.to_owned()),
                ("expires_at".to_owned(), expires_at.to_owned()),
            ]
        };
        assert!(holds_session_tokens(&local_storage_with(
            "4102444800000",
            "refresh"
        )));
        assert!(!holds_session_tokens(&local_storage_with(
            "4102444800",
            "refresh"
        )));
        assert!(!holds_session_tokens(&local_storage_with(
            "soon", "refresh"
        )));
        assert!(!holds_session_tokens(&local_storage_with(
            "4102444800000",
            "\"\""
        )));
        assert!(!holds_session_tokens(&[]));
    }

    #[test]
    fn only_keka_cookies_are_saved() {
        for (cookie_domain, is_saved) in [
            ("acme.keka.com", true),
            (".ACME.Keka.com", true),
            ("login.keka.com", true),
            (".keka.com", true),
            ("login.microsoftonline.com", false),
            (".microsoftonline.com", false),
            ("evilkeka.com", false),
            ("keka.com.evil.example", false),
        ] {
            assert_eq!(
                is_keka_cookie(cookie_domain, "acme.keka.com"),
                is_saved,
                "{cookie_domain}"
            );
        }
        assert!(is_keka_cookie("127.0.0.1", "127.0.0.1"));
    }
}
