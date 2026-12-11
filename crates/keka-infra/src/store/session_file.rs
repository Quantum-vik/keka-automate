// Playwright's storage state, which 1.0.24 must still read after a rollback; fields 2.0 doesn't
// know ride along in `other_fields`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use keka_app::AppError;
use keka_app::ports::SessionRepo;
use keka_domain::session::{AccessToken, IdToken, RefreshToken, TokenSet};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::atomic::write_file_atomically;
use super::lock::SessionLock;

const SESSION_FILE: &str = "session.json";
// 1.0.24's own wait for `session.lock`; it holds the lock for a whole browser punch.
pub(crate) const LOCK_TIMEOUT: Duration = Duration::from_mins(2);

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageState {
    #[serde(default)]
    pub cookies: Vec<Cookie>,
    #[serde(default)]
    pub origins: Vec<Origin>,
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub origin: String,
    #[serde(rename = "localStorage", default)]
    pub local_storage: Vec<StorageItem>,
    #[serde(flatten)]
    pub other_fields: Map<String, Value>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct StorageItem {
    pub name: String,
    pub value: String,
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

impl StorageState {
    // Keka's page may store the value JSON-quoted.
    #[must_use]
    pub fn find_local_storage_value(&self, origin: &str, name: &str) -> Option<String> {
        self.origins
            .iter()
            .filter(|stored_origin| stored_origin.origin == origin)
            .flat_map(|stored_origin| &stored_origin.local_storage)
            .find(|item| item.name == name)
            .map(|item| item.value.trim().trim_matches('"').to_owned())
            .filter(|value| !value.is_empty())
    }
}

pub fn read_session(data_dir: &Path) -> io::Result<StorageState> {
    Ok(serde_json::from_slice(&fs::read(
        data_dir.join(SESSION_FILE),
    )?)?)
}

// Callers hold `SessionLock`.
pub fn write_session(data_dir: &Path, state: &StorageState) -> io::Result<()> {
    write_file_atomically(&data_dir.join(SESSION_FILE), &serde_json::to_vec(state)?)
}

#[derive(Debug, Clone)]
pub struct TenantSession {
    data_dir: PathBuf,
    tenant_origin: String,
    lock_timeout: Duration,
}

impl TenantSession {
    #[must_use]
    pub fn new(data_dir: &Path, tenant_origin: &str) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            tenant_origin: tenant_origin.to_owned(),
            lock_timeout: LOCK_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_lock_timeout(self, lock_timeout: Duration) -> Self {
        Self {
            lock_timeout,
            ..self
        }
    }
}

impl SessionRepo for TenantSession {
    type Lock = SessionLock;

    async fn acquire_session_lock(&self) -> Option<SessionLock> {
        let data_dir = self.data_dir.clone();
        let lock_timeout = self.lock_timeout;
        tokio::task::spawn_blocking(move || SessionLock::acquire(&data_dir, lock_timeout))
            .await
            .ok()
            .flatten()
    }

    fn read_tokens(&self) -> Result<TokenSet, AppError> {
        // One read, so a token and its expiry always come from the same file.
        let session = read_session(&self.data_dir).map_err(|_| AppError::NoSession)?;
        if !session
            .origins
            .iter()
            .any(|origin| origin.origin == self.tenant_origin)
        {
            return Err(AppError::NoSession);
        }
        let read_value = |name| session.find_local_storage_value(&self.tenant_origin, name);
        Ok(TokenSet {
            access_token: AccessToken::new(
                read_value("access_token").ok_or(AppError::NoAccessToken)?,
            ),
            refresh_token: read_value("refresh_token").map(RefreshToken::new),
            id_token: read_value("id_token").map(IdToken::new),
            expires_at_ms: read_value("expires_at")
                .and_then(|expires_at| expires_at.parse().ok())
                .unwrap_or(0),
        })
    }

    // As Keka's page stores them: epoch-ms strings, no JSON quotes; 1.0.24 reads that back.
    fn write_tokens(
        &self,
        _lock: &SessionLock,
        tokens: &TokenSet,
        stored_at_ms: i64,
    ) -> Result<(), AppError> {
        let save_error = |error: io::Error| AppError::SaveSession(error.kind());
        let mut session = read_session(&self.data_dir).map_err(save_error)?;
        let origin = session
            .origins
            .iter_mut()
            .find(|origin| origin.origin == self.tenant_origin)
            .ok_or(AppError::NoSession)?;
        let expires_at = tokens.expires_at_ms.to_string();
        let stored_at = stored_at_ms.to_string();
        let mut updates = vec![
            ("access_token", tokens.access_token.as_str()),
            ("expires_at", &expires_at),
            ("access_token_stored_at", &stored_at),
        ];
        if let Some(refresh_token) = &tokens.refresh_token {
            updates.push(("refresh_token", refresh_token.as_str()));
        }
        if let Some(id_token) = &tokens.id_token {
            updates.extend([
                ("id_token", id_token.as_str()),
                ("id_token_stored_at", &stored_at),
            ]);
        }
        for (name, value) in updates {
            match origin
                .local_storage
                .iter_mut()
                .find(|item| item.name == name)
            {
                Some(item) => value.clone_into(&mut item.value),
                None => origin.local_storage.push(StorageItem {
                    name: name.to_owned(),
                    value: value.to_owned(),
                    other_fields: Map::new(),
                }),
            }
        }
        write_session(&self.data_dir, &session).map_err(save_error)
    }
}
