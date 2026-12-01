#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[test]
fn version_flag_prints_name_and_version() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lt"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("lt {}\n", env!("CARGO_PKG_VERSION"))
    );
}
