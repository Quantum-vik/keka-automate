//! Where 1.0.24 keeps its files, so 2.0 reads and writes the same ones.

use std::env;
use std::path::PathBuf;

/// The data folder: `$XDG_DATA_HOME` or `~/.local/share`, then `Auto-Keka`, on Linux;
/// `~/Library/Application Support/Auto-Keka` on macOS; `%APPDATA%\Auto-Keka` on Windows.
/// `None` only when there is no home folder. Not created here.
#[must_use]
pub fn locate_data_dir() -> Option<PathBuf> {
    let non_empty_env_path = |name: &str| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let base_dir = if cfg!(target_os = "macos") {
        env::home_dir()?.join("Library").join("Application Support")
    } else if cfg!(windows) {
        non_empty_env_path("APPDATA")
            .or_else(|| Some(env::home_dir()?.join("AppData").join("Roaming")))?
    } else {
        non_empty_env_path("XDG_DATA_HOME")
            .or_else(|| Some(env::home_dir()?.join(".local").join("share")))?
    };
    Some(base_dir.join("Auto-Keka"))
}
