use serde::Deserialize;

// `message` and `errors` stay unread: they are body text, which 2.0 never logs.
#[derive(Debug, Deserialize)]
pub(super) struct ApiResponse<Data> {
    pub data: Option<Data>,
    pub succeeded: bool,
}
