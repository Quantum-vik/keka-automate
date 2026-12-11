//! Auto-Keka business logic: the services (punch, auth, watchdog, status, settings, license)
//! and the port traits they run against. Depends on `keka-domain` only, never on `keka-infra`.

pub mod error;
pub mod ports;
pub mod shadow;

pub use error::AppError;
