//! In-memory [`System`] used by tests. No registry, processes or files are touched.

use crate::registry::{Data, KeyDump, Value};
use crate::system::{STATE_RUNNING, STATE_STOPPED, System};
use anyhow::{Result, bail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Default)]
struct State {
    keys: BTreeMap<String, KeyDump>,
    states: HashMap<String, u32>,
    files: HashSet<PathBuf>,
    events: Vec<String>,
    install_failures: u32,
    stuck: HashSet<String>,
    fail_start: bool,
    not_elevated: bool,
    /// None = UAC rejected; Some(code) = elevated child exits with code.
    uac: Option<i32>,
}

/// Fake machine. Records every mutating call in [`MockSystem::events`].
#[derive(Default)]
pub struct MockSystem {
    s: Mutex<State>,
}

fn sz(n: &str, v: &str) -> Value {
    Value {
        name: n.into(),
        data: Data::Sz(v.into()),
    }
}

fn dword(n: &str, v: u32) -> Value {
    Value {
        name: n.into(),
        data: Data::Dword(v),
    }
}

fn upsert(d: &mut KeyDump, v: Value) {
    match d
        .values
        .iter_mut()
        .find(|x| x.name.eq_ignore_ascii_case(&v.name))
    {
        Some(x) => *x = v,
        None => d.values.push(v),
    }
}

impl MockSystem {
    pub fn new() -> Self {
        Self::default()
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.s.lock().unwrap()
    }

    /// Register a file as existing (e.g. an nssm.exe).
    pub fn add_file(&self, p: impl Into<PathBuf>) -> &Self {
        self.st().files.insert(p.into());
        self
    }

    /// Add an NSSM service. The nssm file is registered as existing only if `nssm_exists`.
    pub fn add_nssm_service(
        &self,
        name: &str,
        nssm: &str,
        nssm_exists: bool,
        app: &str,
        running: bool,
    ) -> &Self {
        let params = KeyDump {
            values: vec![
                sz("Application", app),
                sz("AppParameters", "--flag value"),
                Value {
                    name: "AppEnvironmentExtra".into(),
                    data: Data::MultiSz(vec!["A=1".into(), "B=2".into()]),
                },
                dword("AppStopMethodConsole", 1500),
            ],
            subkeys: vec![(
                "AppExit".into(),
                KeyDump {
                    values: vec![sz("", "Restart")],
                    subkeys: vec![],
                },
            )],
        };
        let key = KeyDump {
            values: vec![
                sz("ImagePath", &format!("\"{nssm}\"")),
                sz("DisplayName", name),
                sz("Description", &format!("{name} description")),
                dword("Start", 2),
                dword("Type", 16),
                sz("ObjectName", "LocalSystem"),
            ],
            subkeys: vec![("Parameters".into(), params)],
        };
        let mut s = self.st();
        if nssm_exists {
            s.files.insert(PathBuf::from(nssm));
        }
        s.keys.insert(name.into(), key);
        s.states.insert(
            name.into(),
            if running {
                STATE_RUNNING
            } else {
                STATE_STOPPED
            },
        );
        drop(s);
        self
    }

    /// Add a non-NSSM service (must be ignored by discovery).
    pub fn add_plain_service(&self, name: &str, image: &str) -> &Self {
        let key = KeyDump {
            values: vec![sz("ImagePath", image), dword("Start", 3)],
            subkeys: vec![],
        };
        self.st().keys.insert(name.into(), key);
        self
    }

    /// Set or replace a top-level value of a service.
    pub fn set_value(&self, name: &str, v: Value) -> &Self {
        if let Some(k) = self.st().keys.get_mut(name) {
            upsert(k, v);
        }
        self
    }

    /// The next `n` `nssm install` calls fail.
    pub fn fail_next_installs(&self, n: u32) -> &Self {
        self.st().install_failures = n;
        self
    }

    /// The service ignores stop requests.
    pub fn make_unstoppable(&self, name: &str) -> &Self {
        self.st().stuck.insert(name.into());
        self
    }

    /// `start_service` fails.
    pub fn fail_start(&self) -> &Self {
        self.st().fail_start = true;
        self
    }

    /// Pretend the process is not elevated (default: elevated).
    pub fn set_not_elevated(&self) -> &Self {
        self.st().not_elevated = true;
        self
    }

    /// Outcome of a UAC re-launch: Some(exit_code) or None for rejected.
    pub fn set_uac(&self, outcome: Option<i32>) -> &Self {
        self.st().uac = outcome;
        self
    }

    pub fn events(&self) -> Vec<String> {
        self.st().events.clone()
    }

    pub fn key(&self, name: &str) -> Option<KeyDump> {
        self.st().keys.get(name).cloned()
    }

    pub fn state(&self, name: &str) -> Option<u32> {
        self.st().states.get(name).copied()
    }
}

impl System for MockSystem {
    fn service_names(&self) -> Result<Vec<String>> {
        Ok(self.st().keys.keys().cloned().collect())
    }

    fn service_key(&self, name: &str) -> Result<Option<KeyDump>> {
        Ok(self.st().keys.get(name).cloned())
    }

    fn service_state(&self, name: &str) -> Option<u32> {
        self.st().states.get(name).copied()
    }

    fn stop_service(&self, name: &str) -> Result<()> {
        let mut s = self.st();
        s.events.push(format!("stop {name}"));
        if !s.stuck.contains(name) {
            s.states.insert(name.into(), STATE_STOPPED);
        }
        Ok(())
    }

    fn delete_service(&self, name: &str) -> Result<()> {
        let mut s = self.st();
        s.events.push(format!("delete {name}"));
        if s.keys.remove(name).is_none() {
            bail!("service '{name}' does not exist");
        }
        s.states.remove(name);
        Ok(())
    }

    fn start_service(&self, name: &str) -> Result<()> {
        let mut s = self.st();
        s.events.push(format!("start {name}"));
        if s.fail_start {
            bail!("start refused");
        }
        s.states.insert(name.into(), STATE_RUNNING);
        Ok(())
    }

    fn nssm_install(&self, nssm: &Path, name: &str, app: &str) -> Result<()> {
        let mut s = self.st();
        s.events.push(format!("install {name} {}", nssm.display()));
        if s.install_failures > 0 {
            s.install_failures -= 1;
            bail!("simulated nssm install failure");
        }
        if !s.files.contains(nssm) {
            bail!("nssm not found: {}", nssm.display());
        }
        if s.keys.contains_key(name) {
            bail!("service '{name}' already exists");
        }
        let key = KeyDump {
            values: vec![
                sz("ImagePath", &format!("\"{}\"", nssm.display())),
                sz("DisplayName", name),
                dword("Start", 2),
                dword("Type", 16),
                sz("ObjectName", "LocalSystem"),
            ],
            subkeys: vec![(
                "Parameters".into(),
                KeyDump {
                    values: vec![sz("Application", app)],
                    subkeys: vec![],
                },
            )],
        };
        s.keys.insert(name.into(), key);
        s.states.insert(name.into(), STATE_STOPPED);
        Ok(())
    }

    fn apply_config(&self, name: &str, parameters: &KeyDump, values: &[Value]) -> Result<()> {
        let mut s = self.st();
        s.events.push(format!("apply {name}"));
        let Some(k) = s.keys.get_mut(name) else {
            bail!("service '{name}' does not exist");
        };
        k.subkeys
            .retain(|(n, _)| !n.eq_ignore_ascii_case("Parameters"));
        k.subkeys.push(("Parameters".into(), parameters.clone()));
        for v in values {
            upsert(k, v.clone());
        }
        Ok(())
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.st().files.contains(path)
    }

    fn is_elevated(&self) -> bool {
        !self.st().not_elevated
    }

    fn relaunch_elevated(&self) -> Result<i32> {
        let mut s = self.st();
        s.events.push("elevate".into());
        match s.uac {
            Some(code) => Ok(code),
            None => bail!("The operation was canceled by the user"),
        }
    }

    fn sleep(&self, _d: Duration) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_requires_nssm_and_free_name() {
        let m = MockSystem::new();
        assert!(m.nssm_install(Path::new("n.exe"), "a", "app").is_err());
        m.add_file("n.exe");
        m.nssm_install(Path::new("n.exe"), "a", "app").unwrap();
        assert!(m.nssm_install(Path::new("n.exe"), "a", "app").is_err());
        assert_eq!(m.state("a"), Some(STATE_STOPPED));
    }

    #[test]
    fn unstoppable_service_stays_running() {
        let m = MockSystem::new();
        m.add_nssm_service("s", "n.exe", true, "app", true)
            .make_unstoppable("s");
        m.stop_service("s").unwrap();
        assert_eq!(m.state("s"), Some(STATE_RUNNING));
    }
}
