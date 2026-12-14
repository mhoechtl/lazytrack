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

/// Raw activity never enters a tidied day: only `tidy/model.rs` builds `UserText`, and
/// only `tidy/` and `compose.rs` call its constructors.
#[test]
fn user_text_constructed_only_in_model() {
    let all = rs_files(Path::new(SRC));
    let model = src("features/tidy/model.rs");
    let others: Vec<_> = all.iter().filter(|(p, _)| *p != model).cloned().collect();
    let bad = offenders(&others, |l| {
        l.match_indices("UserText(")
            .any(|(i, _)| !l[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    });
    assert!(
        bad.is_empty(),
        "UserText built outside tidy/model.rs: {bad:?}"
    );
    let tidy = src("features/tidy");
    let compose = src("compose.rs");
    let outside: Vec<_> = all
        .into_iter()
        .filter(|(p, _)| !p.starts_with(&tidy) && *p != compose)
        .collect();
    let bad = offenders(&outside, |l| {
        [
            "UserText::topic(",
            "UserText::note(",
            "UserText::branch_note(",
        ]
        .iter()
        .any(|c| l.contains(c))
    });
    assert!(
        bad.is_empty(),
        "UserText constructors called outside tidy/ and compose.rs: {bad:?}"
    );
}

#[test]
fn only_ics_rs_names_calcard() {
    let allowed = src("features/calendar/ics.rs");
    let ics = std::fs::read_to_string(&allowed).unwrap();
    assert!(
        ics.contains("calcard_next"),
        "ics.rs no longer names calcard_next"
    );
    let files: Vec<_> = rs_files(Path::new(SRC))
        .into_iter()
        .filter(|(p, _)| *p != allowed)
        .collect();
    let bad = offenders(&files, |l| l.contains("calcard"));
    assert!(bad.is_empty(), "calcard named outside ics.rs: {bad:?}");
}
