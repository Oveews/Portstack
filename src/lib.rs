pub mod agents;
pub mod backup;
pub mod catalog;
pub mod extras;
pub mod heidi;
pub mod mcp;
mod operation;
pub mod projects;
pub mod service;
pub mod sites;
pub mod terminal;
pub mod tools;
pub mod transfer;
pub mod winterm;
use anyhow::{Context, Result, bail, ensure};
use catalog::{IDS, executable, numbers, port, validate};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub active: BTreeMap<String, String>,
    #[serde(default)]
    pub automatic: bool,
}
#[derive(Clone)]
pub struct Stack {
    pub root: PathBuf,
}
pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = NamedTempFile::new_in(path.parent().context("No parent directory")?)?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub fn read_optional<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(
            serde_json::from_slice(&b).with_context(|| format!("Invalid {}", path.display()))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl Stack {
    pub fn open() -> Result<Self> {
        // A long-lived service must not keep the invoking shell or MCP transport pipes open.
        unsafe {
            use windows_sys::Win32::{
                Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation},
                System::Console::{
                    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
                },
            };
            for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let h = GetStdHandle(stream);
                if !h.is_null() && h != INVALID_HANDLE_VALUE {
                    SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
        let root = match env::var_os("PORTSTACK_ROOT") {
            Some(p) => {
                let p = PathBuf::from(p);
                ensure!(p.is_absolute(), "PORTSTACK_ROOT needs an absolute path");
                p
            }
            None => env::current_exe()?
                .parent()
                .context("No executable directory")?
                .to_owned(),
        };
        for name in [
            "packages", "data", "config", "run", "logs", "www", "backups",
        ] {
            fs::create_dir_all(root.join(name))
                .with_context(|| format!("Cannot create {name} in {}", root.display()))?;
        }
        Ok(Self { root })
    }
    pub fn lock(&self) -> Result<File> {
        self.named_lock("manager", true)
    }
    pub(crate) fn package_lock(&self, id: &str) -> Result<File> {
        validate(id)?;
        self.named_lock(id, false)
    }
    pub(crate) fn named_lock(&self, name: &str, wait: bool) -> Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("run").join(format!("{name}.lock")))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            operation::check_cancelled()?;
            match fs2::FileExt::try_lock_exclusive(&f) {
                Ok(()) => break,
                Err(e)
                    if wait
                        && e.raw_os_error() == Some(33)
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("Cannot lock {name}. Retry after its current operation finishes")
                    });
                }
            }
        }
        Ok(f)
    }
    fn statefile(&self) -> PathBuf {
        self.root.join("config/stack.json")
    }
    pub fn state(&self) -> Result<State> {
        Ok(read_optional(&self.statefile())?.unwrap_or_default())
    }
    fn save(&self, s: &State) -> Result<()> {
        atomic(&self.statefile(), &serde_json::to_vec_pretty(s)?)
    }
    pub fn package(&self, id: &str) -> Result<PathBuf> {
        validate(id)?;
        let s = self.state()?;
        let v = s
            .active
            .get(id)
            .with_context(|| format!("Install {id} first"))?;
        numbers(v)?;
        Ok(self.root.join("packages").join(id).join(v))
    }
    pub fn status(&self) -> Result<Value> {
        let s = self.state()?;
        let ports = self.service_ports()?;
        let mut rows = vec![];
        for id in IDS {
            let v = s.active.get(id);
            let running = self.live(id)?.is_some();
            let status = if v.is_none() {
                "available"
            } else if running {
                "running"
            } else if port(id).is_some() {
                "stopped"
            } else {
                "ready"
            };
            rows.push(json!({"package":id,"version":v,"state":status,"port":ports.get(id)}))
        }
        Ok(json!({"root":self.root,"auto_update":s.automatic,"packages":rows}))
    }
    pub fn check(&self, id: &str) -> Result<Value> {
        let r = catalog::latest(id)?;
        let state = self.state()?;
        let current = state.active.get(id);
        let newer = current
            .map(|v| Ok::<_, anyhow::Error>(numbers(&r.version)? > numbers(v)?))
            .transpose()?
            .unwrap_or(false);
        Ok(
            json!({"package":id,"installed":current,"latest":r.version,"update_available":newer,"source":r.url}),
        )
    }
    pub fn install(&self, id: &str, update: bool) -> Result<String> {
        self.install_package(id, update, false)
    }
    fn install_package(&self, id: &str, update: bool, automatic: bool) -> Result<String> {
        let _guard = self.package_lock(id)?;
        let s = self.state()?;
        let old = s.active.get(id);
        if update && old.is_none() {
            bail!("Install {id} before updating")
        }
        let r = catalog::latest(id)?;
        if let Some(prev) = old {
            let a = numbers(prev)?;
            let b = numbers(&r.version)?;
            if b <= a {
                return Ok(format!("{id} {prev} is current"));
            }
            ensure!(self.live(id)?.is_none(), "Stop {id} before updating");
            let depth = match id {
                "postgres" => 1,
                "mysql" | "mariadb" => 2,
                _ => 0,
            };
            if depth > 0 && self.root.join("data").join(id).exists() {
                ensure!(
                    a.get(..depth) == b.get(..depth),
                    "Database migration required: {id} {prev} → {}. Existing data and active version retained.",
                    r.version
                );
            }
        }
        let parent = self.root.join("packages").join(id);
        fs::create_dir_all(&parent)?;
        let dest = parent.join(&r.version);
        if !dest.exists() {
            let stage = tempfile::Builder::new()
                .prefix(".install-")
                .tempdir_in(&parent)?;
            catalog::unpack(&r, stage.path())?;
            let payload = stage.path().join("payload");
            ensure!(
                payload.join(executable(id)).is_file(),
                "Archive layout changed for {id}: missing {}",
                executable(id)
            );
            fs::rename(payload, &dest)?;
        } else {
            ensure!(
                dest.join(executable(id)).is_file(),
                "Incomplete package at {}",
                dest.display()
            )
        }
        operation::check_cancelled()?;
        if !self.activate(id, &r.version, automatic)? {
            return Ok(format!(
                "Automatic updates were turned off. Kept the active {id} version."
            ));
        }
        Ok(format!("Activated {id} {}", r.version))
    }
    fn activate(&self, id: &str, version: &str, automatic: bool) -> Result<bool> {
        // The caller owns this package's lock. Merge with concurrent package activations.
        let _guard = self.lock()?;
        let mut latest = self.state()?;
        if automatic && !latest.automatic {
            return Ok(false);
        }
        latest.active.insert(id.to_owned(), version.to_owned());
        self.save(&latest)?;
        Ok(true)
    }
    pub fn automatic(&self, on: bool) -> Result<()> {
        let _g = self.lock()?;
        let mut s = self.state()?;
        s.automatic = on;
        self.save(&s)
    }
    pub fn maintain(&self) -> Result<Vec<String>> {
        if !self.state()?.automatic {
            return Ok(vec!["Automatic updates are off".into()]);
        }
        let mut msgs = Vec::new();
        for id in self.state()?.active.keys() {
            if !self.state()?.automatic {
                break;
            }
            msgs.push(if self.live(id)?.is_some() {
                format!("{id} is running; update deferred")
            } else {
                self.install_package(id, true, true)
                    .unwrap_or_else(|e| format!("{id}: {e:#}"))
            });
        }
        Ok(msgs)
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;
    #[test]
    fn unrelated_operations_can_finish_during_a_package_install() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let stack = Stack {
            root: folder.path().to_owned(),
        };
        for name in ["config", "run"] {
            fs::create_dir(stack.root.join(name))?;
        }
        let _download = stack.package_lock("node")?;
        assert!(stack.package_lock("node").is_err());
        assert_eq!(stack.stop("nginx")?, "nginx is stopped");
        std::thread::scope(|scope| -> Result<()> {
            let a = scope.spawn(|| stack.activate("node", "24.0.0", false));
            let b = scope.spawn(|| stack.activate("php", "8.4.0", false));
            a.join().unwrap()?;
            b.join().unwrap()?;
            Ok(())
        })?;
        assert_eq!(stack.state()?.active.len(), 2);
        assert!(!stack.activate("node", "26.0.0", true)?);
        assert_eq!(stack.state()?.active["node"], "24.0.0");
        Ok(())
    }
}
