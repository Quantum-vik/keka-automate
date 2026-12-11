//! Keka's attendance API over HTTPS, authorised with the access token the signed-in browser
//! session stored.

mod client;
mod dto;

pub use client::KekaClient;
