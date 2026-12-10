//! Install or remove the watcher's systemd user unit; set up Claude Code (plugin and
//! deny rule).

use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use crate::core::error::{Error, Result};
use crate::core::xdg_dir;

/// Unit name under `systemd/user/`.
pub const UNIT_NAME: &str = "lazytrack-watch.service";
/// The unit file template, embedded so an installed binary can write it. Its
/// `ExecStart` path is a placeholder: see [`render_unit`].
pub const UNIT: &str = include_str!("../../../contrib/systemd/lazytrack-watch.service");

/// What `setup watcher` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No `$XDG_RUNTIME_DIR/hypr`: not a Hyprland session, nothing written.
    NoHyprland,
    /// `systemctl --user` failed; the unit file may be written but is not started.
    NoSystemd,
    AlreadySetUp,
    Installed {
        unit: PathBuf,
        /// Where a different existing unit was saved.
        backup: Option<PathBuf>,
    },
    Removed {
        unit: PathBuf,
    },
    NotInstalled,
}

/// The template's binary path, replaced by the running binary's path.
const TEMPLATE_BIN: &str = "%h/.local/bin/lazytrack";

/// The unit text for the binary at `exe`: the template with `ExecStart` pointing at it,
/// so a cargo or package install gets a unit that runs the copy that wrote it. Systemd
/// specifiers (`%`) are escaped; a path with spaces or quotes is quoted. A path with a
/// control character (a newline would start a new unit line) is refused: the template
/// comes back as shipped.
#[must_use]
pub fn render_unit(template: &str, exe: &Path) -> String {
    let lossy = exe.to_string_lossy();
    if lossy.chars().any(char::is_control) {
        return template.to_owned();
    }
    let raw = lossy.replace('%', "%%").replace('$', "$$");
    let path = if raw.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
        format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        raw
    };
    template.replace(TEMPLATE_BIN, &path)
}

/// The unit to write: the template for this binary, or as shipped when the running
/// binary's path is unknown.
fn unit_text() -> String {
    match std::env::current_exe() {
        Ok(exe) if exe.is_absolute() => render_unit(UNIT, &exe),
        _ => UNIT.to_owned(),
    }
}

fn unit_path() -> Result<PathBuf> {
    let base = xdg_dir(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        ".config",
    )?;
    Ok(base.join("systemd").join("user").join(UNIT_NAME))
}

/// `systemctl --user <args>`; `false` when it cannot run or exits non-zero.
fn systemctl(args: &[&str]) -> bool {
    Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn hyprland_session() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .is_some_and(|d| d.is_absolute() && d.join("hypr").is_dir())
}

/// Install (write the unit, `daemon-reload`, `enable --now`) or, with `remove`, disable
/// and delete it. Idempotent: an identical, active unit is left alone. The caller has
/// already written `sensors/redact.toml` (every DB-opening run does), so the first
/// start is not fail-closed.
pub fn watcher(remove: bool) -> Result<Outcome> {
    let unit = unit_path()?;
    if remove {
        return remove_unit(&unit);
    }
    if !hyprland_session() {
        return Ok(Outcome::NoHyprland);
    }
    let text = unit_text();
    let existing = fs::read_to_string(&unit).ok();
    if existing.as_deref() == Some(text.as_str()) && systemctl(&["is-active", "--quiet", UNIT_NAME])
    {
        return Ok(Outcome::AlreadySetUp);
    }
    let mut backup = None;
    if let Some(old) = existing.filter(|old| *old != text) {
        let bak = unit.with_extension("service.bak");
        fs::write(&bak, old)?;
        backup = Some(bak);
    }
    if let Some(parent) = unit.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&unit, &text)?;
    if !systemctl(&["daemon-reload"]) || !systemctl(&["enable", "--now", UNIT_NAME]) {
        return Ok(Outcome::NoSystemd);
    }
    Ok(Outcome::Installed { unit, backup })
}

fn remove_unit(unit: &Path) -> Result<Outcome> {
    if !unit.exists() {
        return Ok(Outcome::NotInstalled);
    }
    // Stop it even if systemd is gone; the file goes either way.
    systemctl(&["disable", "--now", UNIT_NAME]);
    fs::remove_file(unit)?;
    systemctl(&["daemon-reload"]);
    Ok(Outcome::Removed {
        unit: unit.to_path_buf(),
    })
}

/// What `setup claude` did with the plugin.
#[derive(Debug, PartialEq, Eq)]
pub enum PluginState {
    /// `claude` is not on `PATH`.
    NoClaude,
    Installed,
    /// A `claude plugin` command failed; the user can run the README's commands.
    Failed,
    Removed,
    /// `claude plugin uninstall` failed.
    RemoveFailed,
}

/// What `setup claude` did with the deny rule in `~/.claude/settings.json`.
#[derive(Debug, PartialEq, Eq)]
pub enum DenyState {
    /// `~/.claude` is absent.
    NoClaudeDir,
    AlreadyDone,
    /// Rule added (or removed); the previous file is at `backup`.
    Changed {
        settings: PathBuf,
        backup: PathBuf,
    },
    /// Settings were not touched: there is no file to edit on `--remove`. (A file that
    /// is not an editable JSON object is an error instead.) The message is a fixed
    /// state, never file text.
    Unchanged(&'static str),
}

/// What `setup claude` did.
#[derive(Debug, PartialEq, Eq)]
pub struct ClaudeOutcome {
    pub plugin: PluginState,
    pub deny: DenyState,
}

/// The marketplace and plugin the README installs.
const MARKETPLACE: &str = "mhoechtl/lazytrack";
const PLUGIN: &str = "lazytrack@lazytrack";

/// `Read(<dir>/**)` for Claude's `permissions.deny`: `~/x` form when `dir` is under
/// `home`, else `//abs` (a single leading `/` would be relative to the settings file).
#[must_use]
pub fn deny_entry(data_dir: &Path, home: &Path) -> String {
    match data_dir.strip_prefix(home) {
        Ok(rest) => format!("Read(~/{}/**)", rest.display()),
        // Claude Code: `//abs` is absolute; a single `/` is relative to the settings file.
        Err(_) => format!("Read(/{}/**)", data_dir.display()),
    }
}

const BAD_SETTINGS: Error =
    Error::Settings("settings.json is not a JSON object lazytrack can edit");

/// The `permissions.deny` array of a settings document, created when `create`.
fn deny_array(root: &mut Value, create: bool) -> Result<Option<&mut Vec<Value>>> {
    let Value::Object(top) = root else {
        return Err(BAD_SETTINGS);
    };
    if !create && !top.contains_key("permissions") {
        return Ok(None);
    }
    let Value::Object(perms) = top
        .entry("permissions")
        .or_insert_with(|| Value::Object(Map::new()))
    else {
        return Err(BAD_SETTINGS);
    };
    if !create && !perms.contains_key("deny") {
        return Ok(None);
    }
    match perms
        .entry("deny")
        .or_insert_with(|| Value::Array(Vec::new()))
    {
        Value::Array(a) => Ok(Some(a)),
        _ => Err(BAD_SETTINGS),
    }
}

fn parse_settings(text: Option<&str>) -> Result<Value> {
    match text {
        None => Ok(Value::Object(Map::new())),
        // Never carry serde's message: it can quote the file.
        Some(t) => serde_json::from_str(t).map_err(|_| BAD_SETTINGS),
    }
}

fn render_settings(root: &Value) -> Result<String> {
    let mut out = serde_json::to_string_pretty(root).map_err(|_| BAD_SETTINGS)?;
    out.push('\n');
    Ok(out)
}

/// Add `entry` to `permissions.deny` of a settings document (`None` = no file yet).
/// Returns the new text, or `None` when the entry is already there. Every other key is
/// kept; a malformed document is an error that does not quote it.
pub fn add_deny(settings: Option<&str>, entry: &str) -> Result<Option<String>> {
    let mut root = parse_settings(settings)?;
    let Some(deny) = deny_array(&mut root, true)? else {
        return Ok(None);
    };
    if deny.iter().any(|v| v.as_str() == Some(entry)) {
        return Ok(None);
    }
    deny.push(Value::String(entry.to_owned()));
    render_settings(&root).map(Some)
}

/// The reverse of [`add_deny`]: `None` when the entry is not there.
pub fn remove_deny(settings: &str, entry: &str) -> Result<Option<String>> {
    let mut root = parse_settings(Some(settings))?;
    let Some(deny) = deny_array(&mut root, false)? else {
        return Ok(None);
    };
    let before = deny.len();
    deny.retain(|v| v.as_str() != Some(entry));
    if deny.len() == before {
        return Ok(None);
    }
    render_settings(&root).map(Some)
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            d.is_absolute()
                && d.join(program)
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

/// `claude <args>`; `false` when it cannot run or exits non-zero.
fn claude_cli(args: &[&str]) -> bool {
    Command::new("claude")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Install the plugin and deny reading the data dir (or, with `remove`, undo both).
/// `settings.json` is rewritten with its keys sorted (`serde_json` without
/// `preserve_order`, which would change key order of stored data); the first
/// `settings.json.lazytrack.bak` keeps the original. Idempotent. Each part skips itself when its tool is absent: no `claude` on `PATH`
/// means no plugin step; no `~/.claude` means no settings edit. A malformed
/// `settings.json` is an error and is left untouched.
pub fn claude(remove: bool) -> Result<ClaudeOutcome> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or(Error::NoHome)?);
    let data_dir = crate::core::db::default_path()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or(Error::NoHome)?;
    let entry = deny_entry(&data_dir, &home);

    let plugin = if !on_path("claude") {
        PluginState::NoClaude
    } else if remove {
        if claude_cli(&["plugin", "uninstall", PLUGIN]) {
            PluginState::Removed
        } else {
            PluginState::RemoveFailed
        }
    } else if claude_cli(&["plugin", "marketplace", "add", MARKETPLACE])
        && claude_cli(&["plugin", "install", PLUGIN])
    {
        PluginState::Installed
    } else {
        PluginState::Failed
    };

    // After the plugin step: `claude` creates `~/.claude` on first use.
    let claude_dir = home.join(".claude");
    let deny = if claude_dir.is_dir() {
        edit_settings(&claude_dir.join("settings.json"), &entry, remove)?
    } else {
        DenyState::NoClaudeDir
    };
    Ok(ClaudeOutcome { plugin, deny })
}

fn edit_settings(settings: &Path, entry: &str, remove: bool) -> Result<DenyState> {
    let existing = match fs::read_to_string(settings) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let next = match (&existing, remove) {
        (Some(t), true) => remove_deny(t, entry)?,
        (None, true) => return Ok(DenyState::Unchanged("no settings.json")),
        (t, false) => add_deny(t.as_deref(), entry)?,
    };
    let Some(next) = next else {
        return Ok(DenyState::AlreadyDone);
    };
    // Through a symlink (dotfiles repos): edit the target, keep the link.
    let target = fs::canonicalize(settings).unwrap_or_else(|_| settings.to_path_buf());
    let backup = settings.with_extension("json.lazytrack.bak");
    if let Some(old) = &existing {
        // Only the first one: it holds the user's original.
        if !backup.exists() {
            write_private(&backup, old)?;
        }
    }
    write_atomic(&target, &next, existing.is_some())?;
    Ok(DenyState::Changed {
        settings: settings.to_path_buf(),
        backup,
    })
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(text.as_bytes())?;
    Ok(())
}

/// Write beside `path`, then rename over it, keeping the old file's mode.
fn write_atomic(path: &Path, text: &str, keep_mode: bool) -> Result<()> {
    let tmp = path.with_extension("json.lazytrack.tmp");
    write_private(&tmp, text)?;
    if keep_mode {
        let mode = fs::metadata(path)?.permissions().mode();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode & 0o777))?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const E: &str = "Read(~/.local/share/lazytrack/**)";

    #[test]
    fn add_deny_inserts_once_keeps_other_keys() {
        let src = r#"{"model":"x","permissions":{"allow":["Bash(ls)"],"deny":["Read(~/.ssh/**)"]},"hooks":{"a":1}}"#;
        let out = add_deny(Some(src), E).unwrap().unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["model"], "x");
        assert_eq!(v["hooks"]["a"], 1);
        assert_eq!(v["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(v["permissions"]["deny"][0], "Read(~/.ssh/**)");
        assert_eq!(v["permissions"]["deny"][1], E);
        assert_eq!(add_deny(Some(&out), E).unwrap(), None);
    }

    #[test]
    fn add_deny_creates_permissions_object() {
        let out = add_deny(Some(r#"{"model":"x"}"#), E).unwrap().unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["permissions"]["deny"][0], E);
        assert_eq!(v["model"], "x");
        let fresh = add_deny(None, E).unwrap().unwrap();
        assert!(fresh.contains(E));
    }

    #[test]
    fn add_deny_malformed_json_is_error_without_content() {
        for bad in [
            r#"{"secret-token": nope"#,
            r#"["secret-token"]"#,
            r#"{"permissions":"secret-token"}"#,
        ] {
            let e = add_deny(Some(bad), E).unwrap_err();
            let shown = format!("{e} {e:?}");
            assert!(!shown.contains("secret-token"), "{shown}");
        }
    }

    #[test]
    fn remove_deny_drops_only_the_entry() {
        let src = format!(r#"{{"permissions":{{"deny":["{E}","Read(~/.ssh/**)"]}},"x":1}}"#);
        let out = remove_deny(&src, E).unwrap().unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["permissions"]["deny"],
            serde_json::json!(["Read(~/.ssh/**)"])
        );
        assert_eq!(v["x"], 1);
        assert_eq!(remove_deny(&out, E).unwrap(), None);
        assert_eq!(remove_deny("{}", E).unwrap(), None);
    }

    #[test]
    fn deny_entry_uses_tilde_under_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            deny_entry(Path::new("/home/u/.local/share/lazytrack"), home),
            E
        );
        assert_eq!(deny_entry(Path::new("/srv/lt"), home), "Read(//srv/lt/**)");
    }

    #[test]
    fn render_unit_escapes_dollar() {
        let out = render_unit(UNIT, Path::new("/h/$USER/lazytrack"));
        assert!(
            out.contains("ExecStart=/h/$$USER/lazytrack watch\n"),
            "{out}"
        );
    }

    #[test]
    fn render_unit_points_at_the_running_binary() {
        let out = render_unit(UNIT, Path::new("/opt/cargo/bin/lazytrack"));
        assert!(out.contains("ExecStart=/opt/cargo/bin/lazytrack watch\n"));
        assert!(!out.contains("%h"));
        let odd = render_unit(UNIT, Path::new("/a b/100%/lazytrack"));
        assert!(
            odd.contains("ExecStart=\"/a b/100%%/lazytrack\" watch\n"),
            "{odd}"
        );
    }

    #[test]
    fn render_unit_refuses_a_path_with_a_newline() {
        let evil = Path::new("/tmp/x\nExecStartPre=/bin/evil/lazytrack");
        assert_eq!(render_unit(UNIT, evil), UNIT);
    }
}
