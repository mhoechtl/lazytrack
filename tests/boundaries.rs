//! Import rules between top-level modules (docs/dev/architecture.md): `sensorlog` is a
//! leaf, `watch` sees only `sensorlog`, and nothing but the binary sees `watch`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// Every `.rs` file under `dir` (recursive), with `//` comments stripped from each line.
/// Panics when `dir` does not exist, so a moved module cannot pass silently.
fn rs_files(dir: &Path) -> Vec<(PathBuf, String)> {
    assert!(dir.is_dir(), "{} must exist", dir.display());
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                let stripped: Vec<&str> = text
                    .lines()
                    .map(|l| l.find("//").map_or(l, |i| &l[..i]))
                    .collect();
                out.push((p, stripped.join("\n")));
            }
        }
    }
    out.sort();
    out
}

fn src(rel: &str) -> PathBuf {
    Path::new(SRC).join(rel)
}

/// `path:line` of every line in `files` for which `bad` holds.
fn offenders(files: &[(PathBuf, String)], bad: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    for (p, text) in files {
        for (i, l) in text.lines().enumerate() {
            if bad(l) {
                out.push(format!("{}:{}", p.display(), i + 1));
            }
        }
    }
    out
}

#[test]
fn sensorlog_imports_nothing_from_crate() {
    let bad = offenders(&rs_files(&src("sensorlog")), |l| {
        l.contains("crate::") || l.contains("super::super")
    });
    assert!(bad.is_empty(), "sensorlog imports crate code: {bad:?}");
}

#[test]
fn watch_imports_only_sensorlog() {
    let bad = offenders(&rs_files(&src("watch")), |l| {
        l.match_indices("crate::")
            .any(|(i, _)| !l[i + "crate::".len()..].starts_with("sensorlog"))
            || l.contains("super::super")
    });
    assert!(bad.is_empty(), "watch imports more than sensorlog: {bad:?}");
}

#[test]
fn nothing_imports_watch() {
    let watch = src("watch");
    let allowed = [src("main.rs"), src("lib.rs")];
    let files: Vec<_> = rs_files(Path::new(SRC))
        .into_iter()
        .filter(|(p, _)| !p.starts_with(&watch) && !allowed.contains(p))
        .collect();
    let bad = offenders(&files, |l| {
        l.contains("crate::watch") || l.contains("lazytrack::watch")
    });
    assert!(bad.is_empty(), "only main.rs may use watch: {bad:?}");
}

#[test]
fn features_do_not_import_watch_or_sensorlog_writer() {
    let bad = offenders(&rs_files(&src("features")), |l| {
        l.contains("sensorlog::Writer") || l.contains("crate::watch")
    });
    assert!(bad.is_empty(), "features use the sensor writer: {bad:?}");
}
