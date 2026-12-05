//! `lazytrack rules edit`: dump rules into `$EDITOR`, validate, show the diff, apply on Enter.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{BufRead, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::Connection;

use super::logic;
use super::model::RuleDoc;
use super::service::{self, Plan};
use crate::core::ctx::Ctx;
use crate::core::error::Result;
use crate::core::xdg_dir;

/// Removes the temp file on every exit path.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn temp_path() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| Path::new(d).is_absolute()) {
        Some(d) => PathBuf::from(d),
        None => xdg_dir(
            std::env::var_os("XDG_DATA_HOME"),
            std::env::var_os("HOME"),
            ".local/share",
        )?,
    };
    let dir = base.join("lazytrack");
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    Ok(dir.join(format!("rules-{}.toml", std::process::id())))
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// `$VISUAL`, else `$EDITOR`, else `vi`, run through `sh` so editor arguments work.
fn run_editor(path: &Path) -> Result<bool> {
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|e| !e.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|e| !e.trim().is_empty())
        })
        .unwrap_or_else(|| "vi".to_owned());
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("lazytrack-rules")
        .arg(path)
        .status()?;
    Ok(status.success())
}

fn describe(d: &RuleDoc) -> String {
    let mut s = format!("{} {}", d.kind, d.pattern);
    if let Some(t) = &d.topic {
        s = format!("{s} → {t}");
    }
    if d.redact {
        s.push_str(" [redact]");
    }
    if d.non_work {
        s.push_str(" [non_work]");
    }
    s
}

fn print_plan(p: &Plan, redacted: usize) {
    for d in &p.diff.added {
        println!("  + {}", describe(d));
    }
    for d in &p.diff.changed {
        println!("  ~ {}", describe(d));
    }
    for id in &p.diff.removed {
        if let Some(d) = p.old.iter().find(|o| o.id == Some(*id)) {
            println!("  - {}", describe(d));
        }
    }
    println!(
        "{} added, {} changed, {} removed",
        p.diff.added.len(),
        p.diff.changed.len(),
        p.diff.removed.len()
    );
    if redacted > 0 {
        println!("{redacted} past sessions will be redacted");
    }
}

/// Edit rules in `$EDITOR`. `after` runs inside the apply transaction (scrub past
/// events when the flag is set, re-assign sessions) and returns how many sessions it
/// redacted.
pub fn edit(ctx: &mut Ctx, after: &dyn Fn(&Connection, bool) -> Result<usize>) -> Result<()> {
    let original = service::dump(ctx.db.conn())?;
    let file = TempFile(temp_path()?);
    let mut text = original.clone();
    loop {
        write_private(&file.0, &text)?;
        if !run_editor(&file.0)? {
            println!("editor failed; nothing changed");
            return Ok(());
        }
        let edited = fs::read_to_string(&file.0)?;
        if edited == text || logic::strip_errors(&edited) == logic::strip_errors(&original) {
            println!("no changes");
            return Ok(());
        }
        let p = match service::plan(ctx.db.conn(), &edited)? {
            Ok(p) => p,
            Err(errors) => {
                for e in &errors {
                    eprintln!("lazytrack: {e}");
                }
                text = logic::with_errors(&edited, &errors);
                continue;
            }
        };
        if p.diff.is_empty() {
            println!("no changes");
            return Ok(());
        }
        let now = ctx.clock.now().utc.as_millisecond();
        let redacted = service::apply(ctx.db.conn_mut(), &p, now, false, after)?;
        print_plan(&p, redacted);
        print!("Apply? [Enter = yes, n = no] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        // EOF (no terminal, closed stdin) is not consent.
        let read = std::io::stdin().lock().read_line(&mut answer)?;
        if read == 0 || answer.trim().eq_ignore_ascii_case("n") {
            println!("nothing changed");
            return Ok(());
        }
        service::apply(ctx.db.conn_mut(), &p, now, true, after)?;
        println!("rules saved");
        return Ok(());
    }
}
