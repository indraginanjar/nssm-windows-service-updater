//! Integration tests: the full CLI flow against the in-memory `MockSystem`.
//! No registry, services or files outside a temp dir are touched.

use clap::Parser;
use nwsu_core::cli::{Cli, execute};
use nwsu_core::mock::MockSystem;
use nwsu_core::registry::{Data, Value};
use nwsu_core::system::{STATE_RUNNING, STATE_STOPPED};
use std::path::Path;

const OLD: &str = r"C:\Grafana\svc-old\nssm.exe";
const NEW: &str = r"C:\Grafana\svc-new\nssm.exe";

fn fleet() -> MockSystem {
    let m = MockSystem::new();
    m.add_file(NEW);
    m.add_nssm_service("web", OLD, false, r"C:\app\web.exe", true)
        .add_nssm_service("worker", OLD, false, r"C:\app\worker.exe", false)
        .add_nssm_service("current", NEW, true, r"C:\app\cur.exe", true)
        .add_plain_service("Spooler", r"C:\Windows\System32\spoolsv.exe");
    m
}

fn run(sys: &MockSystem, args: &[&str], input: &str) -> (anyhow::Result<()>, String) {
    let cli = Cli::try_parse_from(std::iter::once("nwsu").chain(args.iter().copied())).unwrap();
    let mut out = Vec::new();
    let r = execute(&cli, sys, &mut out, &mut input.as_bytes());
    (r, String::from_utf8(out).unwrap())
}

fn image(m: &MockSystem, name: &str) -> String {
    m.key(name)
        .unwrap()
        .string("ImagePath")
        .unwrap()
        .to_string()
}

fn update_args<'a>(dir: &'a Path, extra: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec!["update"];
    v.extend_from_slice(extra);
    v.extend(["--nssm", NEW, "--backup-dir", dir.to_str().unwrap()]);
    v
}

#[test]
fn list_shows_only_nssm_services_and_marks_missing() {
    let m = fleet();
    let (r, out) = run(&m, &["list"], "");
    r.unwrap();
    assert!(out.contains("web") && out.contains("worker") && out.contains("current"));
    assert!(!out.contains("Spooler"));
    assert!(
        out.lines()
            .any(|l| l.starts_with("web") && l.contains("MISSING"))
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("current") && l.contains("ok"))
    );

    let (_, broken) = run(&m, &["list", "--broken"], "");
    assert!(broken.contains("web") && !broken.contains("current"));
}

#[test]
fn backup_writes_one_json_per_service() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(
        &m,
        &[
            "backup",
            "web",
            "worker",
            "--backup-dir",
            dir.path().to_str().unwrap(),
        ],
        "",
    );
    r.unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    assert!(out.contains("web ->"));
    // Services are untouched.
    assert!(m.events().is_empty());
}

#[test]
fn update_broken_recreates_services_with_new_nssm_and_keeps_config() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let before = m.key("web").unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["--broken", "--yes"]), "");
    r.unwrap();

    for name in ["web", "worker"] {
        assert_eq!(image(&m, name), format!("\"{NEW}\""), "{name}");
    }
    // Healthy and non-NSSM services were not touched.
    assert!(
        !m.events()
            .iter()
            .any(|e| e.contains("current") || e.contains("Spooler"))
    );

    let after = m.key("web").unwrap();
    assert_eq!(after.subkey("Parameters"), before.subkey("Parameters"));
    assert_eq!(after.string("Description"), before.string("Description"));
    assert_eq!(after.string("DisplayName"), before.string("DisplayName"));
    assert!(
        after
            .subkey("Parameters")
            .unwrap()
            .subkey("AppExit")
            .is_some()
    );

    // Running state is preserved.
    assert_eq!(m.state("web"), Some(STATE_RUNNING));
    assert_eq!(m.state("worker"), Some(STATE_STOPPED));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    assert!(out.contains("and started"));
}

#[test]
fn update_orders_stop_delete_install_apply_start() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(&m, &update_args(dir.path(), &["web", "--yes"]), "")
        .0
        .unwrap();
    assert_eq!(
        m.events(),
        [
            "stop web",
            "delete web",
            &format!("install web {NEW}"),
            "apply web",
            "start web"
        ]
    );
}

#[test]
fn update_single_named_service_only() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(&m, &update_args(dir.path(), &["WORKER", "--yes"]), "")
        .0
        .unwrap();
    assert_eq!(image(&m, "worker"), format!("\"{NEW}\""));
    assert_eq!(image(&m, "web"), format!("\"{OLD}\""));
}

#[test]
fn update_all_skips_services_already_on_new_nssm() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(&m, &update_args(dir.path(), &["--all", "--yes"]), "")
        .0
        .unwrap();
    assert!(!m.events().iter().any(|e| e.contains("current")));
}

#[test]
fn force_recreates_even_when_already_current() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(
        &m,
        &update_args(dir.path(), &["current", "--force", "--yes"]),
        "",
    )
    .0
    .unwrap();
    assert!(m.events().iter().any(|e| e == "delete current"));
}

#[test]
fn nothing_to_do_when_all_current() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["current", "--yes"]), "");
    r.unwrap();
    assert!(out.contains("nothing to do"));
    assert!(m.events().is_empty());
}

#[test]
fn dry_run_changes_nothing_and_writes_no_backup() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["--broken", "--dry-run"]), "");
    r.unwrap();
    assert!(out.contains("dry run"));
    assert!(m.events().is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn prompt_no_aborts_and_yes_proceeds() {
    let dir = tempfile::tempdir().unwrap();
    let m = fleet();
    let (r, _) = run(&m, &update_args(dir.path(), &["worker"]), "n\n");
    assert!(r.unwrap_err().to_string().contains("aborted"));
    assert!(m.events().is_empty());

    let (r, _) = run(&m, &update_args(dir.path(), &["worker"]), "y\n");
    r.unwrap();
    assert_eq!(image(&m, "worker"), format!("\"{NEW}\""));
}

#[test]
fn no_start_leaves_running_service_stopped() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(
        &m,
        &update_args(dir.path(), &["web", "--yes", "--no-start"]),
        "",
    )
    .0
    .unwrap();
    assert_eq!(m.state("web"), Some(STATE_STOPPED));
}

#[test]
fn transient_install_failures_are_retried() {
    let m = fleet();
    m.fail_next_installs(3);
    let dir = tempfile::tempdir().unwrap();
    run(&m, &update_args(dir.path(), &["worker", "--yes"]), "")
        .0
        .unwrap();
    assert_eq!(image(&m, "worker"), format!("\"{NEW}\""));
    let installs = m
        .events()
        .iter()
        .filter(|e| e.starts_with("install"))
        .count();
    assert_eq!(installs, 4);
}

#[test]
fn persistent_install_failure_keeps_backup_and_restore_recovers() {
    let m = fleet();
    m.fail_next_installs(100);
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["worker", "--yes"]), "");
    let err = r.unwrap_err().to_string();
    assert!(err.contains("1 service(s) failed"));
    assert!(out.contains("FAILED") && out.contains("backup kept at"));
    assert!(
        m.key("worker").is_none(),
        "service was deleted and not re-created"
    );

    // Recover from the backup file once the problem is gone.
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let healthy = fleet();
    let (r, _) = run(
        &healthy,
        &[
            "restore",
            backup.to_str().unwrap(),
            "--nssm",
            NEW,
            "--replace",
        ],
        "",
    );
    r.unwrap();
    assert_eq!(image(&healthy, "worker"), format!("\"{NEW}\""));
}

#[test]
fn one_failure_does_not_stop_other_services() {
    let m = fleet();
    m.make_unstoppable("web");
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(
        &m,
        &update_args(dir.path(), &["web", "worker", "--yes"]),
        "",
    );
    assert!(r.is_err());
    assert!(out.contains("did not stop"));
    // web was never deleted; worker was updated.
    assert_eq!(image(&m, "web"), format!("\"{OLD}\""));
    assert_eq!(image(&m, "worker"), format!("\"{NEW}\""));
}

#[test]
fn non_builtin_account_produces_warning_and_default_account() {
    let m = fleet();
    m.set_value(
        "worker",
        Value {
            name: "ObjectName".into(),
            data: Data::Sz(r".\bob".into()),
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["worker", "--yes"]), "");
    r.unwrap();
    assert!(out.contains("warning") && out.contains("ObjectName"));
    assert_eq!(
        m.key("worker").unwrap().string("ObjectName"),
        Some("LocalSystem")
    );
}

#[test]
fn start_failure_is_a_warning_not_an_error() {
    let m = fleet();
    m.fail_start();
    let dir = tempfile::tempdir().unwrap();
    let (r, out) = run(&m, &update_args(dir.path(), &["web", "--yes"]), "");
    r.unwrap();
    assert!(out.contains("could not start"));
}

#[test]
fn unknown_service_and_missing_selector_are_errors() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let (r, _) = run(&m, &update_args(dir.path(), &["ghost", "--yes"]), "");
    assert!(
        r.unwrap_err()
            .to_string()
            .contains("not a registered NSSM service")
    );
    let (r, _) = run(&m, &update_args(dir.path(), &["--yes"]), "");
    assert!(r.unwrap_err().to_string().contains("specify service names"));
}

#[test]
fn missing_new_nssm_is_rejected_before_any_change() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    let (r, _) = run(
        &m,
        &[
            "update",
            "web",
            "--yes",
            "--nssm",
            r"C:\nowhere\nssm.exe",
            "--backup-dir",
            dir.path().to_str().unwrap(),
        ],
        "",
    );
    assert!(r.unwrap_err().to_string().contains("nssm not found"));
    assert!(m.events().is_empty());
}

#[test]
fn restore_uses_recorded_state_and_nssm_override() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(
        &m,
        &[
            "backup",
            "web",
            "--backup-dir",
            dir.path().to_str().unwrap(),
        ],
        "",
    )
    .0
    .unwrap();
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();

    let (r, out) = run(
        &m,
        &[
            "restore",
            backup.to_str().unwrap(),
            "--nssm",
            NEW,
            "--replace",
        ],
        "",
    );
    r.unwrap();
    assert!(out.contains("restored 'web'"));
    assert_eq!(m.state("web"), Some(STATE_RUNNING));

    // Without --replace an existing service is not overwritten.
    let (r, _) = run(
        &m,
        &["restore", backup.to_str().unwrap(), "--nssm", NEW],
        "",
    );
    assert!(r.is_err());
}

// ---- Administrator rights ----

fn dry_nonadmin() -> MockSystem {
    let m = fleet();
    m.set_not_elevated();
    m
}

#[test]
fn update_without_admin_fails_at_once_and_writes_no_backup() {
    let m = dry_nonadmin();
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("backups");
    let (r, out) = run(&m, &update_args(&backups, &["--broken", "--yes"]), "");
    let err = r.unwrap_err().to_string();
    assert!(
        err.contains("Administrator") && err.contains("--elevate"),
        "{err}"
    );
    assert!(m.events().is_empty());
    assert!(!backups.exists(), "no backup dir must be created");
    assert!(out.is_empty());
}

#[test]
fn restore_without_admin_fails_at_once() {
    let m = dry_nonadmin();
    let (r, _) = run(&m, &["restore", "missing.json"], "");
    assert!(r.unwrap_err().to_string().contains("Administrator"));
    assert!(m.events().is_empty());
}

#[test]
fn dry_run_list_and_backup_do_not_need_admin() {
    let m = dry_nonadmin();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_str().unwrap();
    run(&m, &update_args(dir.path(), &["--broken", "--dry-run"]), "")
        .0
        .unwrap();
    run(&m, &["list"], "").0.unwrap();
    run(&m, &["backup", "web", "--backup-dir", d], "")
        .0
        .unwrap();
    assert!(m.events().is_empty());
}

#[test]
fn elevate_approved_hands_over_to_elevated_copy_and_does_nothing_itself() {
    let m = dry_nonadmin();
    m.set_uac(Some(0));
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("backups");
    let (r, out) = run(
        &m,
        &update_args(&backups, &["--broken", "--yes", "--elevate"]),
        "",
    );
    r.unwrap();
    assert!(out.contains("UAC"));
    assert_eq!(m.events(), ["elevate"]);
    assert!(!backups.exists());
}

#[test]
fn elevate_rejected_exits_with_clear_message_and_no_backup() {
    let m = dry_nonadmin();
    m.set_uac(None);
    let dir = tempfile::tempdir().unwrap();
    let backups = dir.path().join("backups");
    let (r, _) = run(
        &m,
        &update_args(&backups, &["--broken", "--yes", "--elevate"]),
        "",
    );
    let err = r.unwrap_err().to_string();
    assert!(
        err.contains("could not get Administrator rights") && err.contains("rejected"),
        "{err}"
    );
    assert!(!backups.exists());
}

#[test]
fn elevated_child_failure_is_reported() {
    let m = dry_nonadmin();
    m.set_uac(Some(1));
    let (r, _) = run(&m, &["restore", "x.json", "--elevate"], "");
    assert!(r.unwrap_err().to_string().contains("exited with code 1"));
}

#[test]
fn elevate_flag_is_ignored_when_already_admin() {
    let m = fleet();
    let dir = tempfile::tempdir().unwrap();
    run(
        &m,
        &update_args(dir.path(), &["worker", "--yes", "--elevate"]),
        "",
    )
    .0
    .unwrap();
    assert!(!m.events().contains(&"elevate".to_string()));
    assert_eq!(image(&m, "worker"), format!("\"{NEW}\""));
}
