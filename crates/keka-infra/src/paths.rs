use std::env;
use std::path::PathBuf;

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
