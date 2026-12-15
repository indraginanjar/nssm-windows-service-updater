//! Command-line interface: argument definitions and command execution.
//!
//! [`execute`] takes the [`System`], output writer and input reader as
//! parameters so it can be driven by tests without touching the machine.

use crate::logging::{self, LogFormat, LogOptions};
use crate::service::{self, NssmService};
use crate::system::System;
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use tracing::{error, info, warn};

/// Back up, remove and re-create NSSM Windows services so they use a new nssm.exe.
#[derive(Parser, Debug)]
#[command(name = "nwsu", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
    /// More log output on stderr (-v info, -vv debug, -vvv trace). RUST_LOG overrides.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,
    /// Audit log file (default: %ProgramData%\nwsu\logs\nwsu.log)
    #[arg(long, global = true, conflicts_with = "no_log_file")]
    pub log_file: Option<PathBuf>,
    /// Do not write the audit log file
    #[arg(long, global = true)]
    pub no_log_file: bool,
    /// Ask for Administrator rights with a UAC prompt when they are needed
    /// (update without --dry-run, restore). Without it, such commands fail if not elevated.
    #[arg(long, global = true)]
    pub elevate: bool,
    /// Internal: set on the elevated copy so its window waits before closing.
    #[arg(long, global = true, hide = true)]
    pub elevated_child: bool,
    /// Audit log file format
    #[arg(long, value_enum, default_value = "text", global = true)]
    pub log_format: LogFormat,
}

impl Cli {
    pub fn log_options(&self) -> LogOptions {
        LogOptions {
            verbosity: self.verbose,
            file: if self.no_log_file {
                None
            } else {
                Some(
                    self.log_file
                        .clone()
                        .unwrap_or_else(logging::default_log_file),
                )
            },
            format: self.log_format,
        }
    }
}

#[derive(Args, Debug)]
pub struct Select {
    /// Service names to process
    pub names: Vec<String>,
    /// Process every registered NSSM service
    #[arg(long, conflicts_with = "names")]
    pub all: bool,
    /// Process only services whose nssm.exe no longer exists
    #[arg(long, conflicts_with_all = ["names", "all"])]
    pub broken: bool,
}

#[derive(Args, Debug)]
pub struct Dirs {
    /// Backup directory (default: %ProgramData%\nwsu\backups)
    #[arg(long)]
    pub backup_dir: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// List registered NSSM services and whether their nssm.exe still exists
    List {
        /// Show only services with a missing nssm.exe
        #[arg(long)]
        broken: bool,
    },
    /// Save service configuration to JSON files (services are not touched)
    Backup {
        #[command(flatten)]
        sel: Select,
        #[command(flatten)]
        dirs: Dirs,
    },
    /// Back up, remove and re-create services using a new nssm.exe
    Update {
        #[command(flatten)]
        sel: Select,
        #[command(flatten)]
        dirs: Dirs,
        /// Path to the new nssm.exe (default: nssm found on PATH)
        #[arg(long)]
        nssm: Option<PathBuf>,
        /// Show what would happen without changing anything
        #[arg(long)]
        dry_run: bool,
        /// Do not ask for confirmation
        #[arg(short, long)]
        yes: bool,
        /// Do not start services that were running before
        #[arg(long)]
        no_start: bool,
        /// Also recreate services that already use the new nssm.exe
        #[arg(long)]
        force: bool,
    },
    /// Re-create a service from a backup file
    Restore {
        file: PathBuf,
        /// nssm.exe to use (default: the one recorded in the backup, else PATH)
        #[arg(long)]
        nssm: Option<PathBuf>,
        /// Delete the service first if it exists
        #[arg(long)]
        replace: bool,
        /// Do not start the service even if it was running
        #[arg(long)]
        no_start: bool,
    },
}

/// Commands that change services need Administrator rights; `--dry-run` does not.
pub fn needs_admin(cmd: &Cmd) -> bool {
    match cmd {
        Cmd::Update { dry_run, .. } => !*dry_run,
        Cmd::Restore { .. } => true,
        Cmd::List { .. } | Cmd::Backup { .. } => false,
    }
}

pub fn default_backup_dir() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
        .join("nwsu")
        .join("backups")
}

fn backup_dir(d: &Dirs) -> PathBuf {
    d.backup_dir.clone().unwrap_or_else(default_backup_dir)
}

/// Run a parsed command.
pub fn execute(
    cli: &Cli,
    sys: &dyn System,
    out: &mut dyn Write,
    input: &mut dyn BufRead,
) -> Result<()> {
    if needs_admin(&cli.cmd) && !sys.is_elevated() {
        if !cli.elevate {
            bail!(
                "this command needs Administrator rights. Run it from an elevated \
                 prompt, or add --elevate to request a UAC prompt."
            );
        }
        info!("not elevated, requesting UAC prompt");
        writeln!(out, "requesting Administrator rights (UAC prompt)...")?;
        return match sys.relaunch_elevated() {
            Ok(0) => Ok(()),
            Ok(code) => {
                bail!("the elevated run exited with code {code}; see its window or the audit log")
            }
            Err(e) => bail!(
                "could not get Administrator rights: the UAC prompt was rejected or \
                 could not be shown ({e})"
            ),
        };
    }
    match &cli.cmd {
        Cmd::List { broken } => list(sys, out, *broken),
        Cmd::Backup { sel, dirs } => {
            let dir = backup_dir(dirs);
            for s in select(sys, sel)? {
                let p = service::save_backup(&service::make_backup(sys, &s.name)?, &dir)?;
                writeln!(out, "{} -> {}", s.name, p.display())?;
            }
            Ok(())
        }
        Cmd::Update {
            sel,
            dirs,
            nssm,
            dry_run,
            yes,
            no_start,
            force,
        } => {
            let opts = UpdateOpts {
                dir: backup_dir(dirs),
                nssm: nssm.clone(),
                dry_run: *dry_run,
                yes: *yes,
                no_start: *no_start,
                force: *force,
            };
            update(sys, sel, &opts, out, input)
        }
        Cmd::Restore {
            file,
            nssm,
            replace,
            no_start,
        } => {
            let b = service::load_backup(file)?;
            let nssm = match nssm {
                Some(p) => p.clone(),
                None if sys.file_exists(Path::new(&b.old_nssm)) => PathBuf::from(&b.old_nssm),
                None => find_nssm_on_path(sys)?,
            };
            check_nssm(sys, &nssm)?;
            if *replace {
                service::remove(sys, &b.name)?;
            }
            let start = b.was_running && !no_start;
            let warnings = service::create_from_backup(sys, &b, &nssm, start)?;
            print_warnings(out, &warnings)?;
            info!(service = %b.name, nssm = %nssm.display(), "restored from backup");
            writeln!(out, "restored '{}' using {}", b.name, nssm.display())?;
            Ok(())
        }
    }
}

fn list(sys: &dyn System, out: &mut dyn Write, broken_only: bool) -> Result<()> {
    writeln!(
        out,
        "{:<32} {:<8} NSSM PATH  ->  APPLICATION",
        "SERVICE", "NSSM"
    )?;
    for s in service::discover(sys)? {
        if broken_only && s.nssm_exists {
            continue;
        }
        writeln!(
            out,
            "{:<32} {:<8} {}  ->  {}",
            s.name,
            if s.nssm_exists { "ok" } else { "MISSING" },
            s.nssm_exe.display(),
            s.application
        )?;
    }
    Ok(())
}

fn select(sys: &dyn System, sel: &Select) -> Result<Vec<NssmService>> {
    let all = service::discover(sys)?;
    if sel.all {
        return Ok(all);
    }
    if sel.broken {
        return Ok(all.into_iter().filter(|s| !s.nssm_exists).collect());
    }
    if sel.names.is_empty() {
        bail!("specify service names, --all or --broken");
    }
    sel.names
        .iter()
        .map(|n| {
            all.iter()
                .find(|s| s.name.eq_ignore_ascii_case(n))
                .cloned()
                .with_context(|| format!("'{n}' is not a registered NSSM service"))
        })
        .collect()
}

fn find_nssm_on_path(sys: &dyn System) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("nssm.exe"))
        .find(|p| sys.file_exists(p))
        .context("nssm.exe not found on PATH; pass --nssm <path>")
}

fn check_nssm(sys: &dyn System, p: &Path) -> Result<()> {
    anyhow::ensure!(sys.file_exists(p), "nssm not found at {}", p.display());
    Ok(())
}

fn print_warnings(out: &mut dyn Write, w: &[String]) -> Result<()> {
    for w in w {
        writeln!(out, "  warning: {w}")?;
    }
    Ok(())
}

/// Canonical form without the `\\?\` prefix; falls back to the input path.
pub fn normalize(p: &Path) -> PathBuf {
    match std::fs::canonicalize(p) {
        Ok(c) => PathBuf::from(c.to_string_lossy().trim_start_matches(r"\\?\")),
        Err(_) => p.to_path_buf(),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a)
        .to_string_lossy()
        .eq_ignore_ascii_case(&normalize(b).to_string_lossy())
}

struct UpdateOpts {
    dir: PathBuf,
    nssm: Option<PathBuf>,
    dry_run: bool,
    yes: bool,
    no_start: bool,
    force: bool,
}

fn update(
    sys: &dyn System,
    sel: &Select,
    o: &UpdateOpts,
    out: &mut dyn Write,
    input: &mut dyn BufRead,
) -> Result<()> {
    let nssm = match &o.nssm {
        Some(p) => p.clone(),
        None => find_nssm_on_path(sys)?,
    };
    check_nssm(sys, &nssm)?;
    let nssm = normalize(&nssm);

    let targets: Vec<_> = select(sys, sel)?
        .into_iter()
        .filter(|s| o.force || !(s.nssm_exists && same_path(&s.nssm_exe, &nssm)))
        .collect();
    if targets.is_empty() {
        writeln!(out, "nothing to do: no selected service needs updating")?;
        return Ok(());
    }
    writeln!(out, "new nssm: {}", nssm.display())?;
    for s in &targets {
        writeln!(
            out,
            "  {}  (current nssm: {})",
            s.name,
            s.nssm_exe.display()
        )?;
    }
    if o.dry_run {
        writeln!(out, "dry run: no changes made")?;
        return Ok(());
    }
    if !o.yes {
        write!(
            out,
            "Back up, remove and re-create {} service(s)? [y/N] ",
            targets.len()
        )?;
        out.flush()?;
        let mut a = String::new();
        input.read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            bail!("aborted");
        }
    }

    info!(count = targets.len(), nssm = %nssm.display(), "update started");
    let mut failed = 0;
    for s in &targets {
        writeln!(out, "[{}]", s.name)?;
        match update_one(sys, &s.name, &o.dir, &nssm, o.no_start, out) {
            Ok(w) => print_warnings(out, &w)?,
            Err(e) => {
                failed += 1;
                error!(target: "nwsu_audit", service = %s.name, error = %format!("{e:#}"), "update failed");
                writeln!(out, "  FAILED: {e:#}")?;
            }
        }
    }
    if failed > 0 {
        warn!(
            failed,
            total = targets.len(),
            "update finished with failures"
        );
        bail!(
            "{failed} service(s) failed; use `nwsu restore <backup.json> --nssm <path>` to retry"
        );
    }
    info!(count = targets.len(), "update finished");
    Ok(())
}

fn update_one(
    sys: &dyn System,
    name: &str,
    dir: &Path,
    nssm: &Path,
    no_start: bool,
    out: &mut dyn Write,
) -> Result<Vec<String>> {
    let b = service::make_backup(sys, name)?;
    let file = service::save_backup(&b, dir)?;
    writeln!(out, "  backup: {}", file.display())?;
    service::remove(sys, name)?;
    writeln!(out, "  removed old service")?;
    let start = b.was_running && !no_start;
    match service::create_from_backup(sys, &b, nssm, start) {
        Ok(w) => {
            writeln!(
                out,
                "  created with new nssm{}",
                if start { " and started" } else { "" }
            )?;
            Ok(w)
        }
        Err(e) => Err(e.context(format!(
            "service was removed but not re-created; backup kept at {}",
            file.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockSystem;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("nwsu").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn parses_update_flags() {
        let c = parse(&["update", "a", "b", "--nssm", "x.exe", "--dry-run", "-yvv"]);
        assert_eq!(c.verbose, 2);
        match c.cmd {
            Cmd::Update {
                sel,
                nssm,
                dry_run,
                yes,
                ..
            } => {
                assert_eq!(sel.names, ["a", "b"]);
                assert_eq!(nssm, Some(PathBuf::from("x.exe")));
                assert!(dry_run && yes);
            }
            _ => panic!("wrong command"),
        }
    }

    #[test]
    fn rejects_conflicting_selectors() {
        assert!(Cli::try_parse_from(["nwsu", "backup", "a", "--all"]).is_err());
        assert!(Cli::try_parse_from(["nwsu", "backup", "--all", "--broken"]).is_err());
        assert!(Cli::try_parse_from(["nwsu", "--log-file", "x", "--no-log-file", "list"]).is_err());
    }

    #[test]
    fn log_options_follow_flags() {
        assert!(
            parse(&["--no-log-file", "list"])
                .log_options()
                .file
                .is_none()
        );
        let o = parse(&["--log-file", "a.log", "-v", "list"]).log_options();
        assert_eq!(o.file, Some(PathBuf::from("a.log")));
        assert_eq!(o.verbosity, 1);
        assert!(parse(&["list"]).log_options().file.is_some());
    }

    #[test]
    fn admin_requirements() {
        assert!(needs_admin(&parse(&["update", "a", "--nssm", "x"]).cmd));
        assert!(!needs_admin(&parse(&["update", "a", "--dry-run"]).cmd));
        assert!(needs_admin(&parse(&["restore", "f.json"]).cmd));
        assert!(!needs_admin(&parse(&["list"]).cmd));
        assert!(!needs_admin(&parse(&["backup", "a"]).cmd));
    }

    #[test]
    fn elevate_flags_parse_anywhere() {
        let c = parse(&["update", "a", "--elevate"]);
        assert!(c.elevate && !c.elevated_child);
        assert!(parse(&["--elevate", "restore", "f"]).elevate);
        assert!(parse(&["list", "--elevated-child"]).elevated_child);
    }

    #[test]
    fn select_requires_a_selector() {
        let m = MockSystem::new();
        let sel = Select {
            names: vec![],
            all: false,
            broken: false,
        };
        assert!(select(&m, &sel).is_err());
    }

    #[test]
    fn select_is_case_insensitive_and_rejects_unknown() {
        let m = MockSystem::new();
        m.add_nssm_service("Web", "nssm.exe", true, "app", false);
        let ok = Select {
            names: vec!["web".into()],
            all: false,
            broken: false,
        };
        assert_eq!(select(&m, &ok).unwrap()[0].name, "Web");
        let bad = Select {
            names: vec!["nope".into()],
            all: false,
            broken: false,
        };
        assert!(select(&m, &bad).is_err());
    }

    #[test]
    fn same_path_ignores_case() {
        assert!(same_path(
            Path::new(r"C:\A\nssm.exe"),
            Path::new(r"c:\a\NSSM.exe")
        ));
        assert!(!same_path(
            Path::new(r"C:\A\nssm.exe"),
            Path::new(r"C:\B\nssm.exe")
        ));
    }
}
