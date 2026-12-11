//! Auto-Keka's business logic: the services and the port traits they run against.

pub mod auth;
pub mod error;
pub mod ports;
pub mod punch;
pub mod shadow;

pub use error::AppError;
