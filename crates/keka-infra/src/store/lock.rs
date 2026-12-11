//! `session.lock`: one writer of `session.json` at a time, across processes and across 1.0.24.
//!
//! [`File::try_lock`] is `flock(LOCK_EX | LOCK_NB)` on unix, the same lock as 1.0.24's
//! `fcntl.flock`. On Windows it is `LockFileEx` over the whole file, which overlaps the byte 0
//! that 1.0.24's `msvcrt.locking(fd, LK_NBLCK, 1)` locks, so each side excludes the other.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(1500);

/// A held `session.lock`, released when dropped.
#[derive(Debug)]
pub struct SessionLock {
    lock_file: File,
}

impl SessionLock {
    /// Takes the lock, retrying every 1.5 s while another process holds it, for up to `timeout`.
    /// `None` if it stayed busy or can't be taken at all: like 1.0.24 the caller then goes on
    /// without it, because a punch must never be skipped over a lock.
    #[must_use]
    pub fn acquire(data_dir: &Path, timeout: Duration) -> Option<Self> {
        fs::create_dir_all(data_dir).ok()?;
        // Windows can't lock a handle opened only for append.
        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join("session.lock"))
            .ok()?;
        let deadline = Instant::now() + timeout;
        loop {
            match lock_file.try_lock() {
                Ok(()) => return Some(Self { lock_file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    // ponytail: blocking sleep; async callers must wrap `acquire` in
                    // `spawn_blocking`.
                    thread::sleep(LOCK_RETRY_INTERVAL);
                }
                Err(_) => return None,
            }
        }
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        // Closing the handle releases it too, but Windows may do that late.
        let _ = self.lock_file.unlock();
    }
}
