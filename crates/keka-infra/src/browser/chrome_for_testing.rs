use std::env;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keka_domain::to_hex;
use reqwest::Client;
use sha2::{Digest as _, Sha256};
use zip::ZipArchive;

use super::{SignInError, remove_dir_if_present};
use crate::keka::{install_ring_tls_provider, name_network_failure};

pub const CHROME_VERSION: &str = "159.0.8154.59";
const DOWNLOAD_BASE_URL: &str = "https://storage.googleapis.com/chrome-for-testing-public";
// Not `chromium-*`: 1.0.24's Playwright deletes folders named like its own builds that it doesn't use.
const INSTALL_DIR_PREFIX: &str = "cft-";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux64,
    MacArm64,
    MacX64,
    Win64,
}

impl Platform {
    #[must_use]
    pub fn current() -> Option<Self> {
        match (env::consts::OS, env::consts::ARCH) {
            ("linux", "x86_64") => Some(Self::Linux64),
            ("macos", "aarch64") => Some(Self::MacArm64),
            ("macos", "x86_64") => Some(Self::MacX64),
            ("windows", "x86_64") => Some(Self::Win64),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Linux64 => "linux64",
            Self::MacArm64 => "mac-arm64",
            Self::MacX64 => "mac-x64",
            Self::Win64 => "win64",
        }
    }

    // Hashed from Google's bucket on 11 Dec 2026; Chrome for Testing publishes no checksums.
    fn zip_sha256(self) -> &'static str {
        match self {
            Self::Linux64 => "90a50ae501264dcba9ebacf3986475a8ca4fc42c455d06e431da85bea4cca423",
            Self::MacArm64 => "f5ee4cd641f1c3b0b15ec3f5126881fc08a9bf61a35c84b869379c842b6da0b4",
            Self::MacX64 => "e1d5e822c1d4041ca189a316996476d88f1925169d6f8398e1d2234f55eece05",
            Self::Win64 => "111c3b64dde36b711af2b676d7a36ed224f7de9cce7f59690b272e5809b7716d",
        }
    }

    fn executable_in_zip(self) -> &'static str {
        match self {
            Self::Linux64 => "chrome-linux64/chrome",
            Self::MacArm64 => {
                "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
            }
            Self::MacX64 => {
                "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
            }
            Self::Win64 => "chrome-win64/chrome.exe",
        }
    }
}

fn chrome_download_url(platform: Platform) -> String {
    let platform = platform.as_str();
    format!("{DOWNLOAD_BASE_URL}/{CHROME_VERSION}/{platform}/chrome-{platform}.zip")
}

fn chrome_install_dir(browsers_dir: &Path) -> PathBuf {
    browsers_dir.join(format!("{INSTALL_DIR_PREFIX}{CHROME_VERSION}"))
}

#[must_use]
pub fn chrome_executable_path(browsers_dir: &Path, platform: Platform) -> PathBuf {
    chrome_install_dir(browsers_dir).join(platform.executable_in_zip())
}

pub async fn ensure_chrome_for_testing(browsers_dir: &Path) -> Result<PathBuf, SignInError> {
    let platform = Platform::current().ok_or_else(|| {
        SignInError::BrowserUnavailable("no Chrome for Testing build for this platform".to_owned())
    })?;
    let executable = chrome_executable_path(browsers_dir, platform);
    if executable.is_file() {
        return Ok(executable);
    }
    let (zip_file, zip_sha256) = download_chrome_zip(browsers_dir, platform).await?;
    if zip_sha256 != platform.zip_sha256() {
        return Err(SignInError::BrowserUnavailable(
            "the download failed its SHA-256 check".to_owned(),
        ));
    }
    let browsers_dir = browsers_dir.to_owned();
    tokio::task::spawn_blocking(move || install_chrome_zip(&zip_file, &browsers_dir))
        .await
        .map_err(|_| SignInError::BrowserUnavailable("the install was interrupted".to_owned()))?
        .map_err(|error| SignInError::BrowserUnavailable(format!("install failed: {error}")))?;
    Ok(executable)
}

async fn download_chrome_zip(
    browsers_dir: &Path,
    platform: Platform,
) -> Result<(File, String), SignInError> {
    let download_failed = |error: reqwest::Error| {
        SignInError::BrowserUnavailable(format!("download {}", name_network_failure(&error)))
    };
    let save_failed =
        |error: io::Error| SignInError::BrowserUnavailable(format!("download not saved: {error}"));
    install_ring_tls_provider();
    let client = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(download_failed)?;
    let mut response = client
        .get(chrome_download_url(platform))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(download_failed)?;
    fs::create_dir_all(browsers_dir).map_err(save_failed)?;
    let mut zip_file = tempfile::tempfile_in(browsers_dir).map_err(save_failed)?;
    let mut hasher = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(download_failed)? {
        hasher.update(&chunk);
        zip_file.write_all(&chunk).map_err(save_failed)?;
    }
    Ok((zip_file, to_hex(&hasher.finalize())))
}

// Unpacked into a fixed `.partial` folder and renamed into place, so neither a killed unpack nor a
// broken install ever passes for an install; older versions go once the new one is in.
pub fn install_chrome_zip(zip_file: &File, browsers_dir: &Path) -> io::Result<()> {
    let install_dir = chrome_install_dir(browsers_dir);
    let partial_dir = browsers_dir.join(format!("{INSTALL_DIR_PREFIX}{CHROME_VERSION}.partial"));
    remove_dir_if_present(&partial_dir)?;
    ZipArchive::new(zip_file)
        .and_then(|mut archive| archive.extract(&partial_dir))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    remove_dir_if_present(&install_dir)?;
    fs::rename(&partial_dir, &install_dir)?;
    for entry in fs::read_dir(browsers_dir)? {
        let path = entry?.path();
        let is_other_version = path != install_dir
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(INSTALL_DIR_PREFIX));
        if is_other_version && path.is_dir() {
            remove_dir_if_present(&path)?;
        }
    }
    Ok(())
}
