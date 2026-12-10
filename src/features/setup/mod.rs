//! `lazytrack setup`: one-time installation steps. `setup watcher` installs and starts
//! the systemd user unit that runs `lazytrack watch`; `setup claude` installs the plugin
//! and denies Claude reading the data dir.

pub mod cmd;
pub mod service;

pub use service::{Outcome, UNIT_NAME};
