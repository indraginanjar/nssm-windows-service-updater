//! The boundary between `nwsu` logic and the operating system.

use crate::registry::{self, KeyDump, Value};
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::*;

pub const SERVICES_KEY: &str = r"SYSTEM\CurrentControlSet\Services";
/// Windows service state codes as reported by `sc query`.
pub const STATE_STOPPED: u32 = 1;
pub const STATE_RUNNING: u32 = 4;

/// Everything `nwsu` needs from the machine. Implemented by [`RealSystem`] and
/// by [`crate::mock::MockSystem`].
pub trait System {
    /// Names of all registered services.
    fn service_names(&self) -> Result<Vec<String>>;
    /// Full registry dump of a service key (without `Enum`), `None` if absent.
    fn service_key(&self, name: &str) -> Result<Option<KeyDump>>;
    /// Service state code (1 = stopped, 4 = running); `None` if unknown.
    fn service_state(&self, name: &str) -> Option<u32>;
    /// Ask the service to stop. Does not wait.
    fn stop_service(&self, name: &str) -> Result<()>;
    /// Delete the service (does not need the old nssm.exe).
    fn delete_service(&self, name: &str) -> Result<()>;
    /// Ask the service to start. Does not wait.
    fn start_service(&self, name: &str) -> Result<()>;
    /// Run `<nssm> install <name> <app>`.
    fn nssm_install(&self, nssm: &Path, name: &str, app: &str) -> Result<()>;
    /// Replace the service's `Parameters` tree and write the given top-level values.
    fn apply_config(&self, name: &str, parameters: &KeyDump, values: &[Value]) -> Result<()>;
    fn file_exists(&self, path: &Path) -> bool;
    /// True if the process has Administrator rights.
    fn is_elevated(&self) -> bool;
    /// Re-run this program elevated (UAC prompt), wait, and return its exit code.
    /// Errors if the prompt is rejected or cannot be shown.
    fn relaunch_elevated(&self) -> Result<i32>;
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// Production implementation: registry + `sc.exe` + `nssm.exe`.
pub struct RealSystem;

fn sc(args: &[&str]) -> Result<(i32, String)> {
    let o = Command::new("sc.exe")
        .args(args)
        .output()
        .context("running sc.exe")?;
    Ok((
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
    ))
}

/// Parse the numeric state out of `sc query` output (locale independent).
pub fn parse_sc_state(output: &str) -> Option<u32> {
    let line = output
        .lines()
        .find(|l| l.trim_start().starts_with("STATE"))?;
    line.split(':')
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

impl System for RealSystem {
    fn service_names(&self) -> Result<Vec<String>> {
        let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SERVICES_KEY)?;
        Ok(root.enum_keys().collect::<Result<_, _>>()?)
    }

    fn service_key(&self, name: &str) -> Result<Option<KeyDump>> {
        let root = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(SERVICES_KEY)?;
        match root.open_subkey(name) {
            Ok(k) => Ok(Some(registry::dump(&k, &["Enum"])?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn service_state(&self, name: &str) -> Option<u32> {
        parse_sc_state(&sc(&["query", name]).ok()?.1)
    }

    fn stop_service(&self, name: &str) -> Result<()> {
        // Non-zero exit is normal when the service is already stopping.
        let _ = sc(&["stop", name])?;
        Ok(())
    }

    fn delete_service(&self, name: &str) -> Result<()> {
        let (code, out) = sc(&["delete", name])?;
        // 1072 = already marked for deletion.
        if code != 0 && code != 1072 {
            bail!("sc delete exited with {code}: {}", out.trim());
        }
        Ok(())
    }

    fn start_service(&self, name: &str) -> Result<()> {
        let (code, out) = sc(&["start", name])?;
        if code != 0 {
            bail!("sc start exited with {code}: {}", out.trim());
        }
        Ok(())
    }

    fn nssm_install(&self, nssm: &Path, name: &str, app: &str) -> Result<()> {
        let o = Command::new(nssm)
            .args(["install", name, app])
            .output()
            .with_context(|| format!("running {}", nssm.display()))?;
        if !o.status.success() {
            // nssm prints UTF-16; strip NULs so the message is readable.
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
            .replace('\0', "");
            bail!("nssm install failed: {}", text.trim());
        }
        Ok(())
    }

    fn apply_config(&self, name: &str, parameters: &KeyDump, values: &[Value]) -> Result<()> {
        let root = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(SERVICES_KEY, KEY_ALL_ACCESS)?;
        let svc = root.open_subkey_with_flags(name, KEY_ALL_ACCESS)?;
        let _ = svc.delete_subkey_all("Parameters");
        let (pk, _) = svc.create_subkey("Parameters")?;
        registry::write(&pk, parameters)?;
        registry::write(
            &svc,
            &KeyDump {
                values: values.to_vec(),
                subkeys: vec![],
            },
        )
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn is_elevated(&self) -> bool {
        crate::elevation::is_elevated()
    }

    fn relaunch_elevated(&self) -> Result<i32> {
        crate::elevation::relaunch_elevated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_state_from_sc_output() {
        let out = "SERVICE_NAME: x\r\n        TYPE               : 10  WIN32_OWN_PROCESS\r\n        STATE              : 4  RUNNING\r\n";
        assert_eq!(parse_sc_state(out), Some(STATE_RUNNING));
        assert_eq!(
            parse_sc_state("        STATE              : 1  STOPPED"),
            Some(1)
        );
        assert_eq!(parse_sc_state("garbage"), None);
        assert_eq!(parse_sc_state("STATE : abc"), None);
    }
}
