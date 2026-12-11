use std::env;
use std::path::PathBuf;

const APP_DIR: &str = "Auto-Keka";

#[must_use]
pub fn locate_data_dir() -> Option<PathBuf> {
    let base_dir = if cfg!(target_os = "macos") {
        env::home_dir()?.join("Library").join("Application Support")
    } else if cfg!(windows) {
        non_empty_env_path("APPDATA")
            .or_else(|| Some(env::home_dir()?.join("AppData").join("Roaming")))?
    } else {
        non_empty_env_path("XDG_DATA_HOME")
            .or_else(|| Some(env::home_dir()?.join(".local").join("share")))?
    };
    Some(base_dir.join(APP_DIR))
}

// 1.0.24's folder; on Windows it sits in `%LOCALAPPDATA%` so ~200 MB of browser doesn't roam.
#[must_use]
pub fn locate_browsers_dir() -> Option<PathBuf> {
    let app_dir = if cfg!(windows) {
        non_empty_env_path("LOCALAPPDATA")
            .or_else(|| Some(env::home_dir()?.join("AppData").join("Local")))?
            .join(APP_DIR)
    } else {
        locate_data_dir()?
    };
    Some(app_dir.join("ms-playwright"))
}

// Inside an AppImage the binary runs from a mount that vanishes on exit, so jobs call the
// `.AppImage` file, as 1.0.24's do.
#[must_use]
pub fn locate_app_executable() -> Option<PathBuf> {
    match non_empty_env_path("APPIMAGE") {
        Some(appimage) if appimage.is_file() => std::path::absolute(appimage).ok(),
        _ => env::current_exe().ok(),
    }
}

fn non_empty_env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
