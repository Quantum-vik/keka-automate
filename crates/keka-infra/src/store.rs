pub mod atomic;
pub mod env_file;
pub mod history_file;
pub mod lock;
pub mod session_file;
pub mod time_off_file;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::{env, fs, io};

use atomic::write_file_atomically;
use chrono::NaiveTime;
use keka_app::AppError;
use keka_app::ports::{PunchFiles, SettingsRepo};
use keka_domain::history::HistoryEntry;
use keka_domain::punch::{PunchGates, WorkSchedule};

const PAUSED_FLAG_FILE: &str = "paused.flag";
const FAILURE_DISMISSED_FILE: &str = "failure_dismissed";
const LICENSE_KEY_FILE: &str = "license.key";
const REMOTE_TOKEN_FILE: &str = "remote_token";

// Desk and phone may dismiss at once; the read, max and write must not interleave.
static DISMISS_LOCK: Mutex<()> = Mutex::new(());

// An error reads as not paused, so a file system glitch never silently stops punches.
#[must_use]
pub fn is_paused(data_dir: &Path) -> bool {
    data_dir.join(PAUSED_FLAG_FILE).exists()
}

// Only its presence counts: 1.0.24 writes a timestamp in it that nothing reads.
pub fn pause(data_dir: &Path) -> io::Result<()> {
    write_file_atomically(&data_dir.join(PAUSED_FLAG_FILE), b"")
}

pub fn resume(data_dir: &Path) -> io::Result<()> {
    match fs::remove_file(data_dir.join(PAUSED_FLAG_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[must_use]
pub fn read_dismissed_failure_ms(data_dir: &Path) -> i64 {
    fs::read_to_string(data_dir.join(FAILURE_DISMISSED_FILE))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

// The mark never moves back, so a stale page can't bring back a newer failure.
pub fn dismiss_failure(data_dir: &Path, failure_timestamp_ms: i64) -> io::Result<()> {
    let _guard = DISMISS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let newest_ms = failure_timestamp_ms.max(read_dismissed_failure_ms(data_dir));
    write_file_atomically(
        &data_dir.join(FAILURE_DISMISSED_FILE),
        newest_ms.to_string().as_bytes(),
    )
}

#[must_use]
pub fn read_license_key(data_dir: &Path) -> Option<String> {
    read_trimmed_text(&data_dir.join(LICENSE_KEY_FILE))
        .or_else(|| env::var("KEKA_LICENSE").ok())
        .filter(|license_key| !license_key.is_empty())
}

// 1.0.24 pads by the raw length, so a wrapped key would fail there after a rollback.
pub fn write_license_key(data_dir: &Path, license_key: &str) -> io::Result<()> {
    let license_key: String = license_key.split_whitespace().collect();
    write_file_atomically(&data_dir.join(LICENSE_KEY_FILE), license_key.as_bytes())
}

#[must_use]
pub fn read_remote_token(data_dir: &Path) -> Option<String> {
    read_trimmed_text(&data_dir.join(REMOTE_TOKEN_FILE))
}

pub fn write_remote_token(data_dir: &Path, remote_token: &str) -> io::Result<()> {
    write_file_atomically(&data_dir.join(REMOTE_TOKEN_FILE), remote_token.as_bytes())
}

fn read_trimmed_text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(text.trim().to_owned()).filter(|trimmed| !trimmed.is_empty())
}

#[derive(Debug, Clone)]
pub struct DataDirFiles {
    data_dir: PathBuf,
    schedule: WorkSchedule,
}

impl DataDirFiles {
    #[must_use]
    pub fn new(data_dir: &Path, schedule: WorkSchedule) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            schedule,
        }
    }
}

impl PunchFiles for DataDirFiles {
    fn read_punch_gates(&self) -> PunchGates {
        PunchGates {
            schedule: self.schedule,
            is_paused: is_paused(&self.data_dir),
            time_off: time_off_file::read_time_off(&self.data_dir),
        }
    }

    // As 1.0.24 does: a punch never fails over its history line.
    fn append_history(&self, entry: &HistoryEntry) {
        let _ = history_file::append_history_entry(&self.data_dir, entry);
    }

    fn read_history(&self, max_entries: usize) -> Vec<HistoryEntry> {
        history_file::read_history(&self.data_dir, max_entries)
    }
}

// Both times must be in `.env`: a schedule never saved has nothing to restore.
#[must_use]
pub fn read_saved_work_times(data_dir: &Path) -> Option<(NaiveTime, NaiveTime)> {
    let env_file = env_file::read_env_file(data_dir).ok()?;
    let schedule = WorkSchedule::from_settings(
        Some(env_file.get("KEKA_IN_TIME")?),
        Some(env_file.get("KEKA_OUT_TIME")?),
    );
    schedule.in_time.zip(schedule.out_time)
}

impl SettingsRepo for DataDirFiles {
    fn read_saved_work_times(&self) -> Option<(NaiveTime, NaiveTime)> {
        read_saved_work_times(&self.data_dir)
    }

    fn save_work_times(&self, in_time: &str, out_time: &str) -> Result<(), AppError> {
        env_file::update_env_file(
            &self.data_dir,
            &[("KEKA_IN_TIME", in_time), ("KEKA_OUT_TIME", out_time)],
        )
        .map_err(|error| AppError::SaveSettings(error.kind()))
    }
}
