//! Runs the real `nwsu.exe` binary. Only read-only / argument-error paths are
//! exercised, so no administrator rights are needed.

use std::process::Command;

fn nwsu() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nwsu"));
    c.arg("--no-log-file");
    c
}

#[test]
fn help_lists_all_commands() {
    let o = nwsu().arg("--help").output().unwrap();
    assert!(o.status.success());
    let text = String::from_utf8_lossy(&o.stdout);
    for c in ["list", "backup", "update", "restore"] {
        assert!(text.contains(c), "missing {c}");
    }
}

#[test]
fn version_matches_cargo() {
    let o = nwsu().arg("--version").output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn update_without_selector_fails_with_message() {
    let o = nwsu()
        .args(["update", "--nssm", "x.exe", "--yes"])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("error:"));
}

#[test]
fn list_reads_the_real_registry() {
    let o = nwsu().arg("list").output().unwrap();
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("SERVICE"));
}

#[test]
fn audit_log_file_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("a.log");
    let o = Command::new(env!("CARGO_BIN_EXE_nwsu"))
        .args(["--log-file", log.to_str().unwrap(), "list"])
        .output()
        .unwrap();
    assert!(o.status.success());
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("nwsu started"), "log was: {text}");
}
