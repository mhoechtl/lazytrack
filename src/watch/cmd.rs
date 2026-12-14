//! `lazytrack watch` entry point: environment, signals, stderr lines, exit codes.

#![allow(clippy::print_stderr)]

use std::path::PathBuf;
use std::process::ExitCode;

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use super::{Error, Notice, RunOpts, Sources, run};
use crate::sensorlog::{self, sensors_dir};

fn notice(n: Notice) {
    match n {
        Notice::NoIdle => {
            eprintln!("lazytrack watch: no Wayland idle notifier; away time is not recorded");
        }
    }
}

/// Run the watcher. Exit 0 on SIGTERM/SIGINT or when another watcher already runs;
/// exit 1 on Wayland loss (systemd restarts it) or any other error. `keep_days` comes
/// from the caller: this module reads no config.
pub fn watch(keep_days: u32) -> ExitCode {
    let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else {
        eprintln!("lazytrack watch: XDG_RUNTIME_DIR is not set");
        return ExitCode::FAILURE;
    };
    let sensors = match sensors_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("lazytrack watch: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (tx, stop) = std::sync::mpsc::channel();
    match Signals::new([SIGTERM, SIGINT]) {
        Ok(mut signals) => {
            std::thread::spawn(move || {
                if signals.forever().next().is_some() {
                    let _ = tx.send(());
                }
                // Keep `tx` alive until a signal arrives: dropping it would stop the loop.
            });
        }
        Err(e) => {
            eprintln!("lazytrack watch: signals: {}", e.kind());
            return ExitCode::FAILURE;
        }
    }
    let sources = Sources {
        runtime_dir,
        wayland: std::env::var_os("WAYLAND_DISPLAY").is_some(),
        sensors_dir: sensors,
        stop,
        notice,
    };
    match run(sources, RunOpts { keep_days }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Log(sensorlog::Error::AlreadyRunning)) => {
            eprintln!("lazytrack watch: already running");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("lazytrack watch: {e}");
            ExitCode::FAILURE
        }
    }
}
