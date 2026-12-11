//! Auto-Keka adapters: the file-backed repositories, the Keka HTTP client, browser sign-in, the
//! OS scheduler, notifier and machine id. Implements the ports `keka-app` declares.

pub mod keka;
pub mod os;
pub mod paths;
pub mod store;
