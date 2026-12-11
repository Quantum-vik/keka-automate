//! Keka's wire format.

use serde::Deserialize;

/// Every response's wrapper: `{data, succeeded, message, errors}`. `message` and `errors` are
/// left unread: they are body text, which 2.0 never logs.
#[derive(Debug, Deserialize)]
pub(super) struct ApiResponse<Data> {
    pub data: Option<Data>,
    pub succeeded: bool,
}
