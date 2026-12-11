//! The data files 2.0 shares with 1.0.24, each at the same path and in the same format. Every
//! rewrite goes through [`atomic::write_file_atomically`] (only `history.jsonl` is appended in
//! place); `session.json` is written only under [`lock::SessionLock`].
//!
//! The one-value files live here: `paused.flag`, `failure_dismissed`, `license.key` and
//! `remote_token`.

pub mod atomic;
pub mod env_file;
pub mod history_file;
pub mod lock;
pub mod session_file;
pub mod time_off_file;

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::{env, fs, io};

use atomic::write_file_atomically;

const PAUSED_FLAG_FILE: &str = "paused.flag";
const FAILURE_DISMISSED_FILE: &str = "failure_dismissed";
const LICENSE_KEY_FILE: &str = "license.key";
const REMOTE_TOKEN_FILE: &str = "remote_token";

/// Serializes dismissals (desk and phone) so the read, the max and the write can't interleave.
static DISMISS_LOCK: Mutex<()> = Mutex::new(());

/// Whether automation is paused (`paused.flag` exists). Errors read as not paused, so a file
/// system glitch never silently stops punches.
#[must_use]
pub fn is_paused(data_dir: &Path) -> bool {
    data_dir.join(PAUSED_FLAG_FILE).exists()
}

/// Pauses automation by creating `paused.flag`. Only its presence counts: 1.0.24 writes a
/// timestamp in it that nothing reads.
///
/// # Errors
/// The write failed.
pub fn pause(data_dir: &Path) -> io::Result<()> {
    write_file_atomically(&data_dir.join(PAUSED_FLAG_FILE), b"")
}

/// Resumes automation by removing `paused.flag`; fine if it isn't there.
///
/// # Errors
/// The removal failed.
pub fn resume(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(data_dir.join(PAUSED_FLAG_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// The history timestamp (unix ms) of the newest failure the user dismissed; 0 if none or
/// unreadable.
#[must_use]
pub fn read_dismissed_failure_ms(data_dir: &Path) -> i64 {
    fs::read_to_string(data_dir.join(FAILURE_DISMISSED_FILE))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Records a dismissed failure by its history timestamp (unix ms). The mark never moves back, so
/// a stale page dismissing an older failure can't bring back a newer one.
///
/// # Errors
/// The write failed.
pub fn dismiss_failure(data_dir: &Path, failure_timestamp_ms: i64) -> io::Result<()> {
    let _guard = DISMISS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let newest_ms = failure_timestamp_ms.max(read_dismissed_failure_ms(data_dir));
    write_file_atomically(
        &data_dir.join(FAILURE_DISMISSED_FILE),
        newest_ms.to_string().as_bytes(),
    )
}

/// The stored license key, else the `KEKA_LICENSE` environment variable; `None` if neither.
#[must_use]
pub fn read_license_key(data_dir: &Path) -> Option<String> {
    read_trimmed_text(&data_dir.join(LICENSE_KEY_FILE))
        .or_else(|| env::var("KEKA_LICENSE").ok())
        .filter(|license_key| !license_key.is_empty())
}

/// Stores a license key with all whitespace removed: 1.0.24 pads by the raw length, so a
/// wrapped key would fail there after a rollback.
///
/// # Errors
/// The write failed.
pub fn write_license_key(data_dir: &Path, license_key: &str) -> io::Result<()> {
    let license_key: String = license_key.split_whitespace().collect();
    write_file_atomically(&data_dir.join(LICENSE_KEY_FILE), license_key.as_bytes())
}

/// The phone remote's access token, if one is stored.
#[must_use]
pub fn read_remote_token(data_dir: &Path) -> Option<String> {
    read_trimmed_text(&data_dir.join(REMOTE_TOKEN_FILE))
}

/// Stores the phone remote's access token.
///
/// # Errors
/// The write failed.
pub fn write_remote_token(data_dir: &Path, remote_token: &str) -> io::Result<()> {
    write_file_atomically(&data_dir.join(REMOTE_TOKEN_FILE), remote_token.as_bytes())
}

/// A file's trimmed text; `None` if it is missing, unreadable or blank.
fn read_trimmed_text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned()).filter(|trimmed| !trimmed.is_empty())
}
