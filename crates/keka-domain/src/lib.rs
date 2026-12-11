//! Auto-Keka's domain: types and pure rules, synchronous, with no IO.

pub mod attendance;
pub mod history;
pub mod license;
pub mod punch;
pub mod session;
pub mod stats;
pub mod time_off;

use std::fmt::Write as _;

#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}
