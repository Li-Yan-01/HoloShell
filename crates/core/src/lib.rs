//! UI-independent core of openTerminal: host storage, SSH sessions, SFTP,
//! remote monitoring and local shells.

pub mod cwd;
pub mod edit;
pub mod error;
pub mod geo;
pub mod hosts;
pub mod local;
pub mod monitor;
pub mod output;
pub mod search;
pub mod secrets;
pub mod session;
pub mod sftp;

pub use error::{Error, Result};
