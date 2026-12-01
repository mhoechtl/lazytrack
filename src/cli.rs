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
}
