//! Service discovery, backup records and the remove / re-create steps.

use crate::registry::{Data, KeyDump, Value};
use crate::system::{STATE_RUNNING, STATE_STOPPED, System};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tracing::{debug, info, warn};

pub const BACKUP_FORMAT: u32 = 1;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Backup {
    pub format: u32,
    pub tool_version: String,
    pub created: String,
    pub name: String,
    pub was_running: bool,
    pub old_nssm: String,
    pub registry: KeyDump,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NssmService {
    pub name: String,
    pub nssm_exe: PathBuf,
    pub nssm_exists: bool,
    pub application: String,
}

/// Extract the executable path from a service ImagePath value.
pub fn exe_of_image_path(image: &str) -> String {
    let s = image.trim();
    if let Some(rest) = s.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    match s.to_ascii_lowercase().find(".exe") {
        Some(i) => s[..i + 4].to_string(),
        None => s.split_whitespace().next().unwrap_or("").to_string(),
    }
}

/// True if the file name looks like an NSSM executable (`nssm.exe`, `nssm64.exe`, ...).
pub fn is_nssm_exe(p: &Path) -> bool {
    p.file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase().starts_with("nssm"))
        .unwrap_or(false)
}

/// Expand `%VAR%` references using `lookup`; unknown variables are left as-is.
pub fn expand_env_with(s: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after
            .find('%')
            .and_then(|j| lookup(&after[..j]).map(|v| (j, v)))
        {
            Some((j, v)) => {
                out.push_str(&v);
                rest = &after[j + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// All services whose ImagePath is an nssm executable and that carry NSSM parameters.
pub fn discover(sys: &dyn System) -> Result<Vec<NssmService>> {
    let mut out = Vec::new();
    for name in sys.service_names()? {
        let key = match sys.service_key(&name) {
            Ok(Some(k)) => k,
            Ok(None) => continue,
            Err(e) => {
                debug!(service = %name, error = %e, "cannot read service key, skipping");
                continue;
            }
        };
        let Some(image) = key.string("ImagePath") else {
            continue;
        };
        let expanded = expand_env_with(image, |v| std::env::var(v).ok());
        let exe = PathBuf::from(exe_of_image_path(&expanded));
        if !is_nssm_exe(&exe) {
            continue;
        }
        let Some(app) = key
            .subkey("Parameters")
            .and_then(|p| p.string("Application"))
        else {
            continue;
        };
        out.push(NssmService {
            nssm_exists: sys.file_exists(&exe),
            nssm_exe: exe,
            application: app.to_string(),
            name,
        });
    }
    out.sort_by_key(|s| s.name.to_ascii_lowercase());
    debug!(count = out.len(), "discovered NSSM services");
    Ok(out)
}

pub fn is_running(sys: &dyn System, name: &str) -> bool {
    sys.service_state(name).is_some_and(|s| s != STATE_STOPPED)
}

pub fn make_backup(sys: &dyn System, name: &str) -> Result<Backup> {
    let dump = sys
        .service_key(name)?
        .with_context(|| format!("service '{name}' not found in registry"))?;
    let image = dump.string("ImagePath").unwrap_or_default();
    let b = Backup {
        format: BACKUP_FORMAT,
        tool_version: env!("CARGO_PKG_VERSION").into(),
        created: chrono::Local::now().to_rfc3339(),
        name: name.into(),
        was_running: is_running(sys, name),
        old_nssm: exe_of_image_path(image),
        registry: dump,
    };
    debug!(service = name, was_running = b.was_running, "built backup");
    Ok(b)
}

pub fn save_backup(b: &Backup, dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("creating backup dir {}", dir.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
    let path = dir.join(format!("{}-{}.json", b.name, stamp));
    std::fs::write(&path, serde_json::to_string_pretty(b)?)
        .with_context(|| format!("writing {}", path.display()))?;
    info!(service = %b.name, file = %path.display(), "backup written");
    Ok(path)
}

pub fn load_backup(path: &Path) -> Result<Backup> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let b: Backup =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    anyhow::ensure!(
        b.format == BACKUP_FORMAT,
        "unsupported backup format {}",
        b.format
    );
    Ok(b)
}

/// Stop (waiting up to 30 s) and delete the service.
pub fn remove(sys: &dyn System, name: &str) -> Result<()> {
    if is_running(sys, name) {
        info!(service = name, "stopping service");
        sys.stop_service(name)?;
        let mut stopped = false;
        for _ in 0..60 {
            if sys.service_state(name) == Some(STATE_STOPPED) {
                stopped = true;
                break;
            }
            sys.sleep(Duration::from_millis(500));
        }
        if !stopped {
            bail!("service '{name}' did not stop within 30s");
        }
    }
    info!(service = name, "deleting service");
    sys.delete_service(name)
}

fn builtin_account(acct: &str) -> bool {
    let a = acct.to_ascii_lowercase();
    a == "localsystem" || a.starts_with(r"nt authority\") || a.starts_with(r"nt service\")
}

/// Top-level service values to re-apply, plus warnings for what cannot be restored.
/// `ImagePath` is never restored (it must point to the new nssm).
pub fn restorable_values(b: &Backup) -> (Vec<Value>, Vec<String>) {
    let mut values = Vec::new();
    let mut warnings = Vec::new();
    for v in &b.registry.values {
        let n = v.name.to_ascii_lowercase();
        if n == "imagepath" {
            continue;
        }
        if n == "objectname" {
            if let Data::Sz(acct) = &v.data {
                if builtin_account(acct) {
                    values.push(v.clone());
                } else {
                    warnings.push(format!(
                        "service ran as '{acct}'; the password cannot be restored. \
                         Run: nssm set {} ObjectName {acct} <password>",
                        b.name
                    ));
                }
            }
            continue;
        }
        values.push(v.clone());
    }
    (values, warnings)
}

/// Create the service with `new_nssm` and re-apply the backed-up configuration.
/// Returns warnings the user should see.
pub fn create_from_backup(
    sys: &dyn System,
    b: &Backup,
    new_nssm: &Path,
    start: bool,
) -> Result<Vec<String>> {
    let params = b
        .registry
        .subkey("Parameters")
        .context("backup has no Parameters key")?;
    let app = params
        .string("Application")
        .context("backup has no Application value")?;

    info!(service = %b.name, nssm = %new_nssm.display(), "installing service");
    let mut attempt = 0;
    loop {
        attempt += 1;
        match sys.nssm_install(new_nssm, &b.name, app) {
            Ok(()) => break,
            // The deleted service can linger as "marked for deletion" for a moment.
            Err(e) if attempt < 10 => {
                warn!(service = %b.name, attempt, error = %e, "nssm install failed, retrying");
                sys.sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(e),
        }
    }

    let (values, warnings) = restorable_values(b);
    sys.apply_config(&b.name, params, &values)?;
    debug!(service = %b.name, values = values.len(), "configuration applied");

    let mut warnings = warnings;
    if start {
        info!(service = %b.name, "starting service");
        match sys.start_service(&b.name) {
            Ok(()) => {
                let mut running = false;
                for _ in 0..20 {
                    if sys.service_state(&b.name) == Some(STATE_RUNNING) {
                        running = true;
                        break;
                    }
                    sys.sleep(Duration::from_millis(500));
                }
                if !running {
                    warnings.push("service did not reach the running state within 10s".into());
                }
            }
            Err(e) => warnings.push(format!("could not start service: {e}")),
        }
    }
    for w in &warnings {
        warn!(service = %b.name, "{w}");
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_path_parsing() {
        assert_eq!(
            exe_of_image_path(r#""C:\a b\nssm.exe""#),
            r"C:\a b\nssm.exe"
        );
        assert_eq!(
            exe_of_image_path(r#""C:\a b\nssm.exe" extra"#),
            r"C:\a b\nssm.exe"
        );
        assert_eq!(exe_of_image_path(r"C:\x\NSSM.EXE -flag"), r"C:\x\NSSM.EXE");
        assert_eq!(exe_of_image_path(r"C:\x\tool arg"), r"C:\x\tool");
        assert_eq!(exe_of_image_path(""), "");
    }

    #[test]
    fn nssm_detection() {
        assert!(is_nssm_exe(Path::new(r"C:\x\nssm.exe")));
        assert!(is_nssm_exe(Path::new(r"C:\x\NSSM64.exe")));
        assert!(!is_nssm_exe(Path::new(r"C:\x\svchost.exe")));
        assert!(!is_nssm_exe(Path::new("")));
    }

    #[test]
    fn env_expansion() {
        let l = |k: &str| (k == "A").then(|| "1".to_string());
        assert_eq!(expand_env_with("%A%\\x", l), "1\\x");
        assert_eq!(expand_env_with("%B%\\x", l), "%B%\\x");
        assert_eq!(expand_env_with("100%", l), "100%");
        assert_eq!(expand_env_with("%A%%A%", l), "11");
        assert_eq!(expand_env_with("plain", l), "plain");
    }

    fn backup_with(values: Vec<Value>) -> Backup {
        Backup {
            format: BACKUP_FORMAT,
            tool_version: "t".into(),
            created: "now".into(),
            name: "svc".into(),
            was_running: false,
            old_nssm: String::new(),
            registry: KeyDump {
                values,
                subkeys: vec![],
            },
        }
    }

    fn sz(n: &str, v: &str) -> Value {
        Value {
            name: n.into(),
            data: Data::Sz(v.into()),
        }
    }

    #[test]
    fn restorable_values_filter() {
        let b = backup_with(vec![
            sz("ImagePath", "old"),
            sz("DisplayName", "D"),
            sz("ObjectName", "LocalSystem"),
        ]);
        let (v, w) = restorable_values(&b);
        let names: Vec<_> = v.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["DisplayName", "ObjectName"]);
        assert!(w.is_empty());
    }

    #[test]
    fn user_account_is_warned_not_restored() {
        let b = backup_with(vec![sz("ObjectName", r".\bob")]);
        let (v, w) = restorable_values(&b);
        assert!(v.is_empty());
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("nssm set svc ObjectName"));
    }

    #[test]
    fn builtin_accounts() {
        assert!(builtin_account("LocalSystem"));
        assert!(builtin_account(r"NT AUTHORITY\LocalService"));
        assert!(builtin_account(r"NT SERVICE\Foo"));
        assert!(!builtin_account(r".\bob"));
    }

    #[test]
    fn backup_file_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let b = backup_with(vec![sz("DisplayName", "D")]);
        let p = save_backup(&b, dir.path()).unwrap();
        let back = load_backup(&p).unwrap();
        assert_eq!(back.name, "svc");
        assert_eq!(back.registry, b.registry);
    }

    #[test]
    fn load_backup_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.json");
        assert!(load_backup(&p).is_err());
        std::fs::write(&p, "not json").unwrap();
        assert!(load_backup(&p).is_err());
        let mut b = backup_with(vec![]);
        b.format = 99;
        std::fs::write(&p, serde_json::to_string(&b).unwrap()).unwrap();
        let e = load_backup(&p).unwrap_err().to_string();
        assert!(e.contains("unsupported"));
    }
}
