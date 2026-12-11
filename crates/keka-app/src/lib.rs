//! Auto-Keka's business logic: the services and the port traits they run against.

pub mod auth;
pub mod error;
pub mod ports;
pub mod punch;
pub mod schedule;
pub mod shadow;
#[cfg(test)]
mod test_fakes;
pub mod watchdog;

pub use error::AppError;
