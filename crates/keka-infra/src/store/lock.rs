// `File::try_lock` is `flock` on unix, like 1.0.24's `fcntl.flock`; on Windows, `LockFileEx` over
// the whole file overlaps the byte 1.0.24's `msvcrt.locking` locks.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub struct SessionLock {
    lock_file: File,
}

impl SessionLock {
    // `None` when busy past `timeout`. Unlike 1.0.24, neither a punch nor a token refresh goes on
    // without it: both fail with `SessionLockBusy`.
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
                    // Blocks the thread: async callers run `acquire` in `spawn_blocking`.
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
