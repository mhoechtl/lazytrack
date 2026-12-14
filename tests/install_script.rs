//! `install.sh` against a local fake release dir, in a simulated clean account: scratch
//! `HOME` and XDG dirs, `PATH=<fake uname>:/usr/bin:/bin`, no controlling terminal.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SCRIPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh");

struct Env {
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Env {
    /// Fresh account plus a fake release with one tarball per arch. The fake binary
    /// prints `lazytrack <version>-<arch>`.
    fn new(name: &str, version: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lt-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in [
            "home", "data", "config", "state", "cache", "release", "fakebin",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let env = Self { root };
        env.release(version);
        env.uname("x86_64");
        // The real systemctl is on /usr/bin: shadow it, or an install would restart the
        // developer's own watcher.
        for tool in ["systemctl", "claude"] {
            executable(
                &env.root.join("fakebin").join(tool),
                &format!("#!/bin/sh\necho \"{tool} $*\" >> \"$FAKE_LOG\"\n"),
            );
        }
        env
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn bin(&self) -> PathBuf {
        self.home().join(".local/bin/lazytrack")
    }

    fn lt(&self) -> PathBuf {
        self.home().join(".local/bin/lt")
    }

    /// Rebuilds the fake release dir with `version`.
    fn release(&self, version: &str) {
        let rel = self.root.join("release");
        for arch in ["x86_64", "aarch64"] {
            let target = format!("{arch}-unknown-linux-musl");
            let stage = self.root.join(format!("stage-{arch}"));
            std::fs::create_dir_all(&stage).unwrap();
            executable(
                &stage.join("lazytrack"),
                &format!(
                    "#!/bin/sh\n[ -z \"${{FAKE_LOG:-}}\" ] || echo \"lazytrack $*\" >> \"$FAKE_LOG\"\n\
                     echo \"lazytrack {version}-{arch}\"\n"
                ),
            );
            sh(&format!(
                "tar -C '{}' -czf '{}/lazytrack-{target}.tar.gz' lazytrack",
                stage.display(),
                rel.display()
            ));
        }
        sh(&format!(
            "cd '{}' && sha256sum lazytrack-*.tar.gz > SHA256SUMS",
            rel.display()
        ));
    }

    fn uname(&self, machine: &str) {
        executable(
            &self.root.join("fakebin/uname"),
            &format!("#!/bin/sh\ncase \"$1\" in -s) echo Linux ;; *) echo {machine} ;; esac\n"),
        );
    }

    /// Runs the installer. `answer` is written to the file used as the tty; `None`
    /// means no tty at all.
    fn install(&self, answer: Option<&str>, extra_path: Option<&Path>) -> Output {
        self.install_args(answer, extra_path, &[])
    }

    /// Everything the fakes (and the installed fake `lazytrack`) were called with.
    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("calls.log")).unwrap_or_default()
    }

    fn install_args(
        &self,
        answer: Option<&str>,
        extra_path: Option<&Path>,
        args: &[&str],
    ) -> Output {
        let mut dirs = vec![self.root.join("fakebin")];
        dirs.extend(extra_path.map(Path::to_path_buf));
        dirs.extend(["/usr/bin", "/bin"].map(PathBuf::from));
        let path = std::env::join_paths(dirs).unwrap();
        let mut c = Command::new("/usr/bin/setsid");
        c.arg("-w")
            .arg("/bin/sh")
            .arg(SCRIPT)
            .args(args)
            .env_clear()
            .env("FAKE_LOG", self.root.join("calls.log"))
            .env("HOME", self.home())
            .env("XDG_DATA_HOME", self.root.join("data"))
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("PATH", path)
            .env(
                "LAZYTRACK_BASE_URL",
                format!("file://{}", self.root.join("release").display()),
            );
        if let Some(a) = answer {
            let tty = self.root.join("tty");
            std::fs::write(&tty, a).unwrap();
            c.env("LAZYTRACK_TTY", tty);
        }
        c.output().unwrap()
    }

    fn installed(&self) -> String {
        let out = Command::new(self.bin()).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    }
}

fn executable(at: &Path, body: &str) {
    std::fs::write(at, body).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sh(cmd: &str) {
    let ok = Command::new("/bin/sh")
        .arg("-c")
        .arg(cmd)
        .status()
        .unwrap()
        .success();
    assert!(ok, "{cmd}");
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn installs_for_the_detected_arch_and_hints_path() {
    let e = Env::new("arch", "1.0.0");
    let o = e.install(None, None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(e.installed(), "lazytrack 1.0.0-x86_64\n");
    assert!(
        stdout(&o).contains(".local/bin is not on your PATH"),
        "{}",
        stdout(&o)
    );
    assert!(!e.lt().exists(), "no tty: no alias");

    let e = Env::new("arm", "1.0.0");
    e.uname("arm64");
    let o = e.install(None, None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(e.installed(), "lazytrack 1.0.0-aarch64\n");

    let e = Env::new("riscv", "1.0.0");
    e.uname("riscv64");
    let o = e.install(None, None);
    assert!(!o.status.success());
    assert_eq!(stderr(&o).lines().count(), 1, "{}", stderr(&o));
    assert!(stderr(&o).contains("riscv64"));
    assert!(!e.bin().exists());
}

#[test]
fn checksum_mismatch_aborts_with_one_line() {
    let e = Env::new("sum", "1.0.0");
    let tarball = e
        .root
        .join("release/lazytrack-x86_64-unknown-linux-musl.tar.gz");
    let mut bytes = std::fs::read(&tarball).unwrap();
    bytes.extend_from_slice(b"tampered");
    std::fs::write(&tarball, bytes).unwrap();
    let o = e.install(None, None);
    assert!(!o.status.success());
    assert_eq!(stderr(&o).lines().count(), 1, "{}", stderr(&o));
    assert!(stderr(&o).contains("checksum mismatch"), "{}", stderr(&o));
    assert!(!e.bin().exists());
    assert!(
        !e.home().join(".local/bin").exists()
            || e.home()
                .join(".local/bin")
                .read_dir()
                .unwrap()
                .next()
                .is_none()
    );
}

#[test]
fn rerun_upgrades_in_place_and_leaves_data_alone() {
    let e = Env::new("upgrade", "1.0.0");
    assert!(e.install(Some("\n"), None).status.success());
    assert!(e.lt().is_symlink());
    let db = e.root.join("data/lazytrack/lazytrack.db");
    let config = e.root.join("config/lazytrack/config.toml");
    for f in [&db, &config] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b"precious").unwrap();
    }
    e.release("2.0.0");
    // "n" would remove nothing anyway; an upgrade must not ask at all.
    let o = e.install(Some("n\n"), None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        !stderr(&o).contains("[Y/n]"),
        "upgrade asked: {}",
        stderr(&o)
    );
    assert_eq!(e.installed(), "lazytrack 2.0.0-x86_64\n");
    assert!(e.lt().is_symlink());
    assert_eq!(std::fs::read(&db).unwrap(), b"precious");
    assert_eq!(std::fs::read(&config).unwrap(), b"precious");
    let mut names: Vec<_> = std::fs::read_dir(e.home().join(".local/bin"))
        .unwrap()
        .map(|d| d.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["lazytrack", "lt"]);
}

#[test]
fn lt_alias_defaults_to_yes_respects_no_and_never_touches_a_foreign_lt() {
    let e = Env::new("alias-yes", "1.0.0");
    let o = e.install(Some("\n"), None);
    assert!(stderr(&o).contains("[Y/n]"));
    assert_eq!(std::fs::read_link(e.lt()).unwrap(), Path::new("lazytrack"));

    let e = Env::new("alias-no", "1.0.0");
    assert!(e.install(Some("n\n"), None).status.success());
    assert!(!e.lt().exists());

    let e = Env::new("alias-foreign", "1.0.0");
    let other = e.root.join("other");
    std::fs::create_dir_all(&other).unwrap();
    executable(&other.join("lt"), "#!/bin/sh\necho foreign\n");
    let o = e.install(Some("y\n"), Some(&other));
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stderr(&o).contains("short command lt"));
    assert!(stdout(&o).contains(&format!("ln -s lazytrack {}", e.lt().display())));
    assert!(!e.lt().exists());
    assert_eq!(
        std::fs::read_to_string(other.join("lt")).unwrap(),
        "#!/bin/sh\necho foreign\n"
    );

    let e = Env::new("alias-local-foreign", "1.0.0");
    std::fs::create_dir_all(e.lt().parent().unwrap()).unwrap();
    std::fs::write(e.lt(), "mine").unwrap();
    assert!(e.install(Some("y\n"), None).status.success());
    assert_eq!(std::fs::read_to_string(e.lt()).unwrap(), "mine");
}

#[test]
fn a_directory_in_place_of_the_binary_aborts() {
    let e = Env::new("dest-dir", "1.0.0");
    std::fs::create_dir_all(e.bin()).unwrap();
    let o = e.install(None, None);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("is a directory"), "{}", stderr(&o));
    assert_eq!(std::fs::read_dir(e.bin()).unwrap().count(), 0);
}

#[test]
fn truncated_download_runs_nothing() {
    let e = Env::new("trunc", "1.0.0");
    let full = std::fs::read_to_string(SCRIPT).unwrap();
    let cut = full.rfind("main \"$@\"").unwrap();
    for n in [cut / 3, cut / 2, cut] {
        let part = e.root.join("part.sh");
        std::fs::write(&part, &full[..n]).unwrap();
        Command::new("/bin/sh")
            .arg(&part)
            .env_clear()
            .env("HOME", e.home())
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(
            !e.home().join(".local").exists(),
            "prefix of {n} bytes acted"
        );
    }
}

/// A fake older cargo build in `~/.cargo/bin`.
fn cargo_copy(e: &Env) -> PathBuf {
    let dir = e.home().join(".cargo/bin");
    std::fs::create_dir_all(&dir).unwrap();
    executable(
        &dir.join("lazytrack"),
        "#!/bin/sh\necho \"lazytrack 0.1.0\"\n",
    );
    dir
}

#[test]
fn another_copy_first_on_path_is_named_with_its_version_and_fix() {
    let e = Env::new("shadow", "2.0.0");
    let cargo_bin = cargo_copy(&e);
    let o = e.install(None, Some(&cargo_bin));
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    let shadow: Vec<_> = out.lines().filter(|l| l.contains("runs first")).collect();
    assert_eq!(shadow.len(), 1, "{out}");
    let line = shadow[0];
    let path = cargo_bin.join("lazytrack").display().to_string();
    assert!(line.contains(&path), "{line}");
    assert!(line.contains("0.1.0"), "{line}");
    assert!(line.contains("cargo uninstall lazytrack"), "{line}");
    assert!(!out.contains("another copy"), "listed twice: {out}");
}

#[test]
fn other_copies_off_path_are_listed_and_one_copy_is_quiet() {
    let e = Env::new("copies", "2.0.0");
    cargo_copy(&e);
    let local = e.home().join(".local/bin");
    let o = e.install(None, Some(&local));
    assert!(o.status.success(), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(!out.contains("runs first"), "{out}");
    let other: Vec<_> = out.lines().filter(|l| l.contains("another copy")).collect();
    assert_eq!(other.len(), 1, "{out}");
    assert!(other[0].contains("0.1.0"), "{out}");

    let e = Env::new("single", "2.0.0");
    let local = e.home().join(".local/bin");
    let o = e.install(None, Some(&local));
    let out = stdout(&o);
    assert!(
        !out.contains("runs first") && !out.contains("another copy"),
        "{out}"
    );
}

const QUESTION: &str = "Set up automatic tracking";

#[test]
fn first_install_yes_runs_both_setups() {
    let e = Env::new("setup-yes", "1.0.0");
    let o = e.install(Some("\n"), None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains(QUESTION), "{}", stderr(&o));
    let log = e.log();
    assert!(log.contains("lazytrack setup watcher\n"), "{log}");
    assert!(log.contains("lazytrack setup claude\n"), "{log}");
}

#[test]
fn first_install_no_runs_none() {
    let e = Env::new("setup-no", "1.0.0");
    let o = e.install(Some("n\n"), None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!e.log().contains("setup"), "{}", e.log());
}

#[test]
fn no_tty_no_flags_sets_up_nothing_and_names_flags() {
    let e = Env::new("setup-notty", "1.0.0");
    let o = e.install(None, None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!e.log().contains("setup"), "{}", e.log());
    let out = stdout(&o);
    let hint: Vec<_> = out.lines().filter(|l| l.contains("--watcher")).collect();
    assert_eq!(hint.len(), 1, "{}", stdout(&o));
    assert!(hint[0].contains("--claude-hook"));
}

#[test]
fn flags_skip_question() {
    let e = Env::new("setup-flags", "1.0.0");
    let o = e.install_args(Some("y\n"), None, &["--watcher", "--no-claude-hook"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stderr(&o).contains(QUESTION), "{}", stderr(&o));
    let log = e.log();
    assert!(log.contains("lazytrack setup watcher\n"), "{log}");
    assert!(!log.contains("setup claude"), "{log}");

    let e = Env::new("setup-flags-no", "1.0.0");
    let o = e.install_args(None, None, &["--no-watcher", "--no-claude-hook"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!e.log().contains("setup"), "{}", e.log());
    assert!(!stdout(&o).contains("--watcher"), "{}", stdout(&o));
}

#[test]
fn unknown_flag_dies_before_installing() {
    let e = Env::new("setup-badflag", "1.0.0");
    let o = e.install_args(None, None, &["--bogus"]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--bogus"), "{}", stderr(&o));
    assert!(!e.bin().exists());
}

#[test]
fn upgrade_asks_nothing_and_try_restarts() {
    let e = Env::new("setup-upgrade", "1.0.0");
    assert!(e.install(Some("n\n"), None).status.success());
    assert!(
        e.log()
            .contains("systemctl --user try-restart lazytrack-watch.service")
    );
    std::fs::remove_file(e.root.join("calls.log")).unwrap();
    e.release("2.0.0");
    let o = e.install(Some("y\n"), None);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(!stderr(&o).contains(QUESTION), "{}", stderr(&o));
    let log = e.log();
    assert!(!log.contains("setup"), "{log}");
    assert!(
        log.contains("systemctl --user try-restart lazytrack-watch.service\n"),
        "{log}"
    );
}
