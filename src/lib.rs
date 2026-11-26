pub mod catalog;
pub mod mcp;
pub mod service;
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
    process::Command,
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
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join("run/manager.lock"))?;
        fs2::FileExt::try_lock_exclusive(&f)
            .context("Another Portstack operation is in progress. Retry after it finishes")?;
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
            rows.push(json!({"package":id,"version":v,"state":status,"port":port(id)}))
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
        let _guard = self.lock()?;
        self.install_locked(id, update)
    }
    fn install_locked(&self, id: &str, update: bool) -> Result<String> {
        validate(id)?;
        let mut s = self.state()?;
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
        s.active.insert(id.into(), r.version.clone());
        self.save(&s)?;
        Ok(format!("Activated {id} {}", r.version))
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
            let _g = self.lock()?;
            if !self.state()?.automatic {
                break;
            }
            msgs.push(if self.live(id)?.is_some() {
                format!("{id} is running; update deferred")
            } else {
                self.install_locked(id, true)
                    .unwrap_or_else(|e| format!("{id}: {e:#}"))
            });
        }
        Ok(msgs)
    }
    pub fn shell(&self, new_window: bool) -> Result<()> {
        use std::os::windows::process::CommandExt;
        let mut paths = vec![env::current_exe()?.parent().unwrap().to_path_buf()];
        let state = self.state()?;
        for id in IDS {
            if state.active.contains_key(id) {
                let p = self.package(id)?;
                paths.push(p.join(executable(id)).parent().unwrap().to_path_buf());
                if id == "python" {
                    paths.push(p.join("Scripts"))
                }
            }
        }
        let npm = self.root.join("data/npm");
        fs::create_dir_all(&npm)?;
        paths.push(npm.clone());
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        let mut c = Command::new(catalog::sys("cmd.exe"));
        c.args(["/D", "/K"])
            .env("PATH", env::join_paths(paths)?)
            .env("PORTSTACK_ROOT", &self.root)
            .env("NPM_CONFIG_PREFIX", npm)
            .env("NPM_CONFIG_CACHE", self.root.join("data/npm-cache"))
            .env("PIP_CACHE_DIR", self.root.join("data/pip-cache"))
            .env("PYTHONUSERBASE", self.root.join("data/python-user"))
            .env("PROMPT", "(portstack) $P$G")
            .current_dir(self.root.join("www"));
        if new_window {
            c.creation_flags(0x10).spawn()?;
        } else {
            c.status()?;
        }
        Ok(())
    }
}
