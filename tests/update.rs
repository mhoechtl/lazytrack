//! `lazytrack update` against a local fake release (`file://` URLs, no network): the
//! real binary copied to where each install method puts it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const INSTALL_SH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/install.sh");

struct Env {
    root: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Env {
    /// A home and a fake release whose latest tag is `tag`; its binary prints
    /// `lazytrack fake`.
    fn new(name: &str, tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("lt-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let rel = root.join("release");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::copy(INSTALL_SH, rel.join("install.sh")).unwrap();
        let stage = root.join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        executable(&stage.join("lazytrack"), "#!/bin/sh\necho lazytrack fake\n");
        for arch in ["x86_64", "aarch64"] {
            sh(&format!(
                "tar -C '{}' -czf '{}/lazytrack-{arch}-unknown-linux-musl.tar.gz' lazytrack",
                stage.display(),
                rel.display()
            ));
        }
        sh(&format!(
            "cd '{}' && sha256sum lazytrack-*.tar.gz > SHA256SUMS",
            rel.display()
        ));
        std::fs::write(
            root.join("latest.json"),
            format!(r#"{{"tag_name":"{tag}","body":"notes"}}"#),
        )
        .unwrap();
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Copies the real binary to `rel` under home.
    fn place(&self, rel: &str) -> PathBuf {
        let at = self.home().join(rel);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_lazytrack"), &at).unwrap();
        at
    }

    fn update(&self, bin: &Path) -> Output {
        // A binary copied just now can be briefly "text file busy" while another test
        // thread forks with the copy's write fd open; retry that only.
        for _ in 0..50 {
            match self.update_once(bin) {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                r => return r.unwrap(),
            }
        }
        panic!("{} stayed busy", bin.display());
    }

    fn update_once(&self, bin: &Path) -> std::io::Result<Output> {
        // install.sh try-restarts the watcher: shadow the real systemctl.
        let fake = self.root.join("fakebin");
        std::fs::create_dir_all(&fake).unwrap();
        if !fake.join("systemctl").exists() {
            executable(&fake.join("systemctl"), "#!/bin/sh\nexit 0\n");
        }
        Command::new(bin)
            .arg("update")
            .env_clear()
            .env("HOME", self.home())
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("PATH", format!("{}:/usr/bin:/bin", fake.display()))
            .env(
                "LAZYTRACK_LATEST_URL",
                format!("file://{}", self.root.join("latest.json").display()),
            )
            .env(
                "LAZYTRACK_BASE_URL",
                format!("file://{}", self.root.join("release").display()),
            )
            .output()
    }
}

fn executable(at: &Path, body: &str) {
    std::fs::write(at, body).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sh(cmd: &str) {
    assert!(
        Command::new("/bin/sh")
            .arg("-c")
            .arg(cmd)
            .status()
            .unwrap()
            .success()
    );
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn run_bin(bin: &Path) -> String {
    for _ in 0..50 {
        match Command::new(bin).arg("--version").output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return String::from_utf8(r.unwrap().stdout).unwrap(),
        }
    }
    panic!("{} stayed busy", bin.display());
}

#[test]
fn installer_copy_replaces_itself_after_the_checksum() {
    let e = Env::new("self", "v99.0.0");
    let bin = e.place(".local/bin/lazytrack");
    let o = e.update(&bin);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(run_bin(&bin), "lazytrack fake\n");

    // A tampered tarball: install.sh refuses, the binary stays.
    let e = Env::new("tampered", "v99.0.0");
    let bin = e.place(".local/bin/lazytrack");
    let tar = e
        .root
        .join("release/lazytrack-x86_64-unknown-linux-musl.tar.gz");
    let mut b = std::fs::read(&tar).unwrap();
    b.extend_from_slice(b"x");
    std::fs::write(&tar, b).unwrap();
    let tar = e
        .root
        .join("release/lazytrack-aarch64-unknown-linux-musl.tar.gz");
    let mut b = std::fs::read(&tar).unwrap();
    b.extend_from_slice(b"x");
    std::fs::write(&tar, b).unwrap();
    let o = e.update(&bin);
    assert!(!o.status.success(), "{}", text(&o));
    assert!(
        run_bin(&bin).starts_with("lazytrack 0."),
        "binary was replaced"
    );
}

#[test]
fn cargo_copy_is_left_alone_and_gets_its_command() {
    let e = Env::new("cargo", "v99.0.0");
    let bin = e.place(".cargo/bin/lazytrack");
    let o = e.update(&bin);
    assert!(o.status.success(), "{}", text(&o));
    let out = text(&o);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("lazytrack 99.0.0 is available: run cargo install"),
        "{out}"
    );
    assert!(run_bin(&bin).starts_with("lazytrack 0."));
}

#[test]
fn already_latest_is_one_line_and_bad_fetch_fails() {
    let e = Env::new("latest", &format!("v{}", env!("CARGO_PKG_VERSION")));
    let bin = e.place(".local/bin/lazytrack");
    let o = e.update(&bin);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        text(&o),
        format!(
            "lazytrack {} is the latest version\n",
            env!("CARGO_PKG_VERSION")
        )
    );
    std::fs::remove_file(e.root.join("latest.json")).unwrap();
    let o = e.update(&bin);
    assert!(!o.status.success());
    assert_eq!(text(&o), "lazytrack: no published release found\n");
}
