//! `session.json`: the signed-in browser session in Playwright's storage-state format, which
//! 1.0.24 must still read after a rollback. Only names and values are typed; every other field
//! rides along in `other_fields`, so a rewrite keeps what it doesn't know. Write it only while holding
//! [`super::lock::SessionLock`].

use std::fmt;
use std::path::Path;
use std::{fs, io};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::atomic::write_file_atomically;

const SESSION_FILE: &str = "session.json";

/// Playwright's storage state: `{cookies: [...], origins: [{origin, localStorage: [...]}]}`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageState {
    /// Browser cookies.
    #[serde(default)]
    pub cookies: Vec<Cookie>,
    /// Per-origin local storage.
    #[serde(default)]
    pub origins: Vec<Origin>,
    /// Fields 2.0 doesn't use, kept as they are.
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

/// One cookie. `Debug` hides the value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    /// Cookie name.
    pub name: String,
    /// Cookie value (a credential).
    pub value: String,
    /// `domain`, `path`, `expires`, … kept as they are.
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

/// One origin's local storage.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// e.g. `https://example.keka.com`.
    pub origin: String,
    /// Its items, where Keka's SPA keeps the tokens.
    #[serde(rename = "localStorage", default)]
    pub local_storage: Vec<StorageItem>,
    /// Fields 2.0 doesn't use, kept as they are.
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

/// One local-storage item. `Debug` hides the value.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageItem {
    /// Item name, e.g. `access_token`.
    pub name: String,
    /// Item value (may be a token).
    pub value: String,
    /// Fields 2.0 doesn't use, kept as they are.
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

impl fmt::Debug for StorageState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StorageState")
            .field("cookies", &self.cookies)
            .field("origins", &self.origins)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Origin")
            .field("origin", &self.origin)
            .field("local_storage", &self.local_storage)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Cookie {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Cookie")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for StorageItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StorageItem")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// Reads `session.json`.
///
/// # Errors
/// The file is missing (`NotFound`), unreadable, or not a storage state (`InvalidData`).
pub fn read_session(data_dir: &Path) -> io::Result<StorageState> {
    Ok(serde_json::from_slice(&fs::read(
        data_dir.join(SESSION_FILE),
    )?)?)
}

/// Replaces `session.json`, 0600. Hold the session lock while calling it.
///
/// # Errors
/// The write failed.
pub fn write_session(data_dir: &Path, state: &StorageState) -> io::Result<()> {
    write_file_atomically(&data_dir.join(SESSION_FILE), &serde_json::to_vec(state)?)
}
