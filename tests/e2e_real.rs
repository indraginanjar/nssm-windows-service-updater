//! Unmocked end-to-end tests: create REAL Windows services with a REAL nssm.exe
//! and run `nwsu` against them.
//!
//! They modify the machine, so they are `#[ignore]`d. Requirements:
//! - an elevated (Administrator) shell
//! - `NWSU_E2E_NSSM` set to the path of a real nssm.exe
//!
//! Run: `cargo test --test e2e_real -- --ignored --test-threads=1`
//!
//! Test services are named `nwsu-e2e-<pid>-<tag>` and are always cleaned up.

use clap::Parser;
use nwsu_core::cli::{Cli, execute};
use nwsu_core::registry::Data;
use nwsu_core::system::{RealSystem, STATE_RUNNING, STATE_STOPPED, System};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Svc(String);

impl Drop for Svc {
    fn drop(&mut self) {
        let _ = Command::new("sc.exe").args(["stop", &self.0]).output();
        std::thread::sleep(Duration::from_secs(2));
        let _ = Command::new("sc.exe").args(["delete", &self.0]).output();
    }
}

fn nssm_path() -> PathBuf {
    let p =
        std::env::var("NWSU_E2E_NSSM").expect("set NWSU_E2E_NSSM to the path of a real nssm.exe");
    let p = PathBuf::from(p);
    assert!(p.is_file(), "NWSU_E2E_NSSM does not exist: {}", p.display());
    p
}

fn nssm(exe: &Path, args: &[&str]) {
    let o = Command::new(exe).args(args).output().unwrap();
    assert!(
        o.status.success(),
        "nssm {args:?} failed: {}",
        String::from_utf8_lossy(&o.stdout).replace('\0', "")
    );
}

fn wait_state(name: &str, want: u32) -> bool {
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        if RealSystem.service_state(name) == Some(want) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

/// Create a service via `old_nssm`, configured so we can check it survives.
fn create_service(old_nssm: &Path, name: &str, workdir: &Path) {
    nssm(
        old_nssm,
        &[
            "install",
            name,
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
        ],
    );
    nssm(
        old_nssm,
        &[
            "set",
            name,
            "AppParameters",
            "-NoProfile -Command Start-Sleep -Seconds 600",
        ],
    );
    nssm(
        old_nssm,
        &["set", name, "AppDirectory", workdir.to_str().unwrap()],
    );
    nssm(
        old_nssm,
        &[
            "set",
            name,
            "AppEnvironmentExtra",
            "NWSU_A=1",
            "NWSU_B=two words",
        ],
    );
    nssm(
        old_nssm,
        &["set", name, "Description", "nwsu e2e test service"],
    );
    nssm(old_nssm, &["set", name, "AppExit", "Default", "Restart"]);
    nssm(old_nssm, &["set", name, "Start", "SERVICE_DEMAND_START"]);
}

fn run_update(args: &[&str]) -> anyhow::Result<String> {
    let cli = Cli::try_parse_from(std::iter::once("nwsu").chain(args.iter().copied()))?;
    let mut out = Vec::new();
    execute(&cli, &RealSystem, &mut out, &mut std::io::empty())?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn assert_config_preserved(name: &str, new_nssm: &Path, workdir: &Path) {
    let key = RealSystem
        .service_key(name)
        .unwrap()
        .expect("service exists");
    let image = key.string("ImagePath").unwrap();
    assert!(
        image
            .to_ascii_lowercase()
            .contains(&new_nssm.to_string_lossy().to_ascii_lowercase()),
        "ImagePath {image} does not use {}",
        new_nssm.display()
    );
    let p = key.subkey("Parameters").unwrap();
    assert_eq!(
        p.string("AppParameters"),
        Some("-NoProfile -Command Start-Sleep -Seconds 600")
    );
    assert_eq!(
        p.string("AppDirectory").map(|s| s.to_ascii_lowercase()),
        Some(workdir.to_string_lossy().to_ascii_lowercase())
    );
    assert_eq!(
        p.value("AppEnvironmentExtra"),
        Some(&Data::MultiSz(vec![
            "NWSU_A=1".into(),
            "NWSU_B=two words".into()
        ]))
    );
    assert!(p.subkey("AppExit").is_some(), "AppExit tree lost");
    assert_eq!(key.string("Description"), Some("nwsu e2e test service"));
    assert_eq!(key.value("Start"), Some(&Data::Dword(3)));
}

/// Broken-nssm scenario: the old nssm folder is deleted (like a Grafana upgrade).
#[test]
#[ignore = "modifies the machine: needs admin and NWSU_E2E_NSSM"]
fn e2e_update_broken_service_after_old_nssm_deleted() {
    let new_nssm = nssm_path();
    let tmp = tempfile::tempdir().unwrap();
    let old_dir = tmp.path().join("old-nssm");
    std::fs::create_dir_all(&old_dir).unwrap();
    let old_nssm = old_dir.join("nssm.exe");
    std::fs::copy(&new_nssm, &old_nssm).unwrap();
    let workdir = tmp.path().join("work");
    std::fs::create_dir_all(&workdir).unwrap();

    let name = format!("nwsu-e2e-{}-broken", std::process::id());
    let _g = Svc(name.clone());
    create_service(&old_nssm, &name, &workdir);
    std::fs::remove_dir_all(&old_dir).unwrap();

    let listing = run_update(&["--no-log-file", "list", "--broken"]).unwrap();
    assert!(
        listing
            .lines()
            .any(|l| l.starts_with(&name) && l.contains("MISSING")),
        "service not reported broken:\n{listing}"
    );

    let backups = tmp.path().join("backups");
    let out = run_update(&[
        "--no-log-file",
        "update",
        &name,
        "--yes",
        "--nssm",
        new_nssm.to_str().unwrap(),
        "--backup-dir",
        backups.to_str().unwrap(),
    ])
    .unwrap();
    assert!(out.contains("created with new nssm"), "{out}");
    assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 1);
    assert_config_preserved(&name, &new_nssm, &workdir);
    assert_eq!(RealSystem.service_state(&name), Some(STATE_STOPPED));
}

/// Running-service scenario: stopped, re-created and started again.
#[test]
#[ignore = "modifies the machine: needs admin and NWSU_E2E_NSSM"]
fn e2e_update_running_service_is_restarted() {
    let new_nssm = nssm_path();
    let tmp = tempfile::tempdir().unwrap();
    let old_dir = tmp.path().join("old-nssm");
    std::fs::create_dir_all(&old_dir).unwrap();
    let old_nssm = old_dir.join("nssm.exe");
    std::fs::copy(&new_nssm, &old_nssm).unwrap();
    let workdir = tmp.path().join("work");
    std::fs::create_dir_all(&workdir).unwrap();

    let name = format!("nwsu-e2e-{}-running", std::process::id());
    let _g = Svc(name.clone());
    create_service(&old_nssm, &name, &workdir);
    Command::new("sc.exe")
        .args(["start", &name])
        .output()
        .unwrap();
    assert!(wait_state(&name, STATE_RUNNING), "service did not start");

    let backups = tmp.path().join("backups");
    run_update(&[
        "--no-log-file",
        "update",
        &name,
        "--yes",
        "--force",
        "--nssm",
        new_nssm.to_str().unwrap(),
        "--backup-dir",
        backups.to_str().unwrap(),
    ])
    .unwrap();

    assert!(
        wait_state(&name, STATE_RUNNING),
        "service not running after update"
    );
    assert_config_preserved(&name, &new_nssm, &workdir);
}
