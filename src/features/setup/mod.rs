//! `lazytrack setup`: one-time installation steps. `setup watcher` installs and starts
//! the systemd user unit that runs `lazytrack watch`.

pub mod cmd;
pub mod service;

pub use service::{Outcome, UNIT_NAME};
