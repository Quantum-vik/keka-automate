//! `.env`: `KEY=VALUE` settings and credentials, read and rewritten the way 1.0.24 does.

use std::fmt::{self, Write as _};
use std::path::Path;
use std::{env, fs, io};

use super::atomic::write_file_atomically;

const ENV_FILE: &str = ".env";
const ENV_FILE_HEADER: &str = "# Keka credentials + settings. Private — keep chmod 600.";
/// Keys a non-empty environment variable overrides (1.0.24's `_apply_env`).
const KEYS_WHERE_ENV_WINS: [&str; 3] = ["KEKA_BASE_URL", "KEKA_EMAIL", "KEKA_PASSWORD"];

/// The parsed file, keys in first-seen order. `Debug` shows only the keys: values hold the
/// password.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EnvFile(Vec<(String, String)>);

impl EnvFile {
    /// Parses `KEY=VALUE` lines like 1.0.24: skips blank, `#` and `=`-less lines, trims keys and
    /// values, strips surrounding quotes; a repeated key replaces the value in place.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut env_file = Self::default();
        // Windows editors save `.env` with a BOM, which would otherwise stick to the first key.
        for line in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().trim_matches('"').trim_matches('\'');
                env_file.set(key.trim(), value);
            }
        }
        env_file
    }

    /// The file's value for `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(existing_key, _)| existing_key == key)
            .map(|(_, value)| value.as_str())
    }

    /// Sets `key`, keeping its place if it is already there.
    pub fn set(&mut self, key: &str, value: &str) {
        match self
            .0
            .iter_mut()
            .find(|(existing_key, _)| existing_key == key)
        {
            Some((_, existing_value)) => value.clone_into(existing_value),
            None => self.0.push((key.to_owned(), value.to_owned())),
        }
    }

    /// A setting's value: for the base URL, email and password a non-empty environment variable
    /// wins over the file. An empty value counts as unset, so the caller's default applies.
    #[must_use]
    pub fn setting_with_env_override(&self, key: &str) -> Option<String> {
        KEYS_WHERE_ENV_WINS
            .contains(&key)
            .then_some(key)
            .and_then(|key| env::var(key).ok())
            .filter(|value| !value.is_empty())
            .or_else(|| {
                self.get(key)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
    }

    /// The keys and values, in file order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }
}

impl fmt::Debug for EnvFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<&String> = self.0.iter().map(|(key, _)| key).collect();
        formatter.debug_tuple("EnvFile").field(&keys).finish()
    }
}

/// Reads `.env`; a missing file reads as empty.
///
/// # Errors
/// The file exists but can't be read as UTF-8 text.
pub fn read_env_file(data_dir: &Path) -> io::Result<EnvFile> {
    match fs::read_to_string(data_dir.join(ENV_FILE)) {
        Ok(text) => Ok(EnvFile::parse(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(EnvFile::default()),
        Err(error) => Err(error),
    }
}

/// 1.0.24's `update_env`: merges `updates` into `.env` (created if missing), keeping the other
/// keys and their order, and rewrites it with its header line, 0600.
///
/// # Errors
/// A key or value holds a line break (`InvalidInput`: it would inject another key), or reading or
/// writing the file failed.
pub fn update_env_file(data_dir: &Path, updates: &[(&str, &str)]) -> io::Result<()> {
    let has_line_break = |text: &str| text.contains(['\r', '\n']);
    if updates
        .iter()
        .any(|(key, value)| has_line_break(key) || has_line_break(value))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            ".env values must be one line",
        ));
    }
    let mut env_file = read_env_file(data_dir)?;
    for (key, value) in updates {
        env_file.set(key, value);
    }
    let mut text = format!("{ENV_FILE_HEADER}\n");
    for (key, value) in env_file.iter() {
        let _ = writeln!(text, "{key}={value}");
    }
    write_file_atomically(&data_dir.join(ENV_FILE), text.as_bytes())
}
