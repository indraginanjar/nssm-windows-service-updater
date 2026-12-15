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

#[test]
fn update_needs_admin_when_not_elevated() {
    if nwsu_core::elevation::is_elevated() {
        return; // e.g. CI runners are Administrator; the mocked tests cover this path
    }
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("b");
    let o = nwsu()
        .args([
            "update",
            "x",
            "--yes",
            "--nssm",
            "x.exe",
            "--backup-dir",
            backups.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("needs Administrator rights"));
    assert!(!backups.exists());
}
