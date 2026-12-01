//! Command-line definitions. Clap types only; dispatch lives in `main.rs`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "lt", version)]
pub struct Cli {
    /// Use this database file instead of the default location.
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start or switch the timer. No topic resumes the last one.
    Start {
        /// Topic name; several words are joined with spaces.
        topic: Vec<String>,
    },
    /// Stop the running timer.
    Stop,
    /// Show the running topic and elapsed time.
    Status,
    /// Start or end a break. The running topic resumes when it ends.
    Break {
        /// Record a finished break of this length, e.g. 30m or 1h15m.
        #[arg(long = "for")]
        length: Option<String>,
        /// When it started (or ended, if on break), e.g. 12:15.
        #[arg(long)]
        at: Option<String>,
    },
    /// Attach a note to now, or to `--at` time.
    Note {
        /// When, e.g. 9:30.
        #[arg(long)]
        at: Option<String>,
        /// Note text; several words are joined with spaces.
        text: Vec<String>,
    },
}
