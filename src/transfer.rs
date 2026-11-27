use crate::{Stack, agents, atomic, catalog, projects, read_optional, tools};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    path::{Path, PathBuf},
};

pub const SERVICES: [&str; 6] = ["mariadb", "mysql", "postgres", "php", "nginx", "apache"];

#[derive(Serialize, Deserialize)]
struct MoveRecord {
    app: PathBuf,
    workspace: PathBuf,
}
impl Stack {
    pub fn service_ports(&self) -> Result<BTreeMap<String, u16>> {
        let mut settings =
            read_optional::<BTreeMap<String, u16>>(&self.root.join("config/ports.json"))?
                .unwrap_or_default();
        ensure!(
            settings.keys().all(|id| SERVICES.contains(&id.as_str())),
            "Invalid service in config/ports.json"
        );
        for id in SERVICES {
            settings
                .entry(id.into())
                .or_insert(catalog::port(id).unwrap());
        }
        let distinct = settings.values().copied().collect::<BTreeSet<_>>();
        ensure!(
            distinct.len() == SERVICES.len() && !distinct.contains(&0),
            "Service port overrides must contain unique nonzero ports"
        );
        Ok(settings)
    }
    pub fn service_port(&self, id: &str) -> Result<Option<u16>> {
        catalog::validate(id)?;
        Ok(self.service_ports()?.get(id).copied())
    }
    pub fn set_service_port(&self, id: &str, port: u16) -> Result<String> {
        ensure!(
            SERVICES.contains(&id) && port > 0,
            "Choose a service and a port from 1 through 65535"
        );
        let _service = self.package_lock(id)?;
        let _proxies = if id == "php" {
            vec![self.package_lock("nginx")?, self.package_lock("apache")?]
        } else {
            vec![]
        };
        let _state = self.lock()?;
        let mut settings = self.service_ports()?;
        if settings[id] == port {
            return Ok(format!("{id} already uses port {port}"));
        }
        ensure!(
            self.live(id)?.is_none(),
            "Stop {id} before changing its port"
        );
        if id == "php" {
            ensure!(
                self.live("nginx")?.is_none() && self.live("apache")?.is_none(),
                "Stop nginx and Apache before changing the PHP upstream port"
            );
        }
        ensure!(
            !settings.values().any(|&p| p == port),
            "Port {port} is assigned to another Portstack service"
        );
        let _available = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("Loopback port {port} is unavailable"))?;
        settings.insert(id.to_owned(), port);
        atomic(
            &self.root.join("config/ports.json"),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
        Ok(format!("{id} will listen on 127.0.0.1:{port}"))
    }
    pub fn diagnostics(&self) -> Result<Value> {
        let ports = self.service_ports()?;
        let mut services = vec![];
        let mut listeners = None;
        for (id, port) in &ports {
            let owned = self.live(id)?;
            let status = if owned.is_some() {
                "managed"
            } else if TcpListener::bind(("127.0.0.1", *port)).is_err() {
                "unavailable"
            } else {
                "available"
            };
            let mut pid = owned.map(|p| p.pid);
            let mut suggested = None;
            if status == "unavailable" {
                let rows = listeners.get_or_insert_with(loopback_listeners);
                pid = rows.get(port).copied();
                suggested = (*port..=u16::MAX).skip(1).take(200).find(|p| {
                    !ports.values().any(|used| used == p)
                        && TcpListener::bind(("127.0.0.1", *p)).is_ok()
                });
            }
            services.push(json!({"service":id,"port":port,"state":status,"pid":pid,"suggested_port":suggested}));
        }
        let app = tools::app_dir()?;
        let record = read_optional::<MoveRecord>(&self.root.join("config/move.json"))?;
        let previous_path = record
            .as_ref()
            .map(|r| tools::path_at(&r.app, "status").unwrap_or_else(|e| e.to_string()));
        let registration = match agents::registration() {
            Ok(Some(entry)) => {
                json!({"command":entry["transport"]["command"],"workspace":entry["transport"]["env"]["PORTSTACK_ROOT"],"enabled":entry["enabled"]})
            }
            Ok(None) => Value::Null,
            Err(e) => json!({"error":e.to_string()}),
        };
        Ok(
            json!({"workspace":self.root,"application":app,"services":services,
            "terminal_pids":self.active_terminal_pids()?,"heidisql":crate::heidi::active_engines(self)?,"projects":projects::running(self)?,
            "prepared_move":record,"previous_path":previous_path,"current_path":tools::path_at(&app,"status")?,
            "codex_registration":registration}),
        )
    }
    pub fn prepare_move(&self) -> Result<String> {
        let _heidi = self.named_lock("heidisql", false)?;
        let _terminal = self.named_lock("windows-terminal", false)?;
        // Keep downloads, backups and service transitions from changing the
        // workspace during the final readiness check and move-record write.
        let _packages = catalog::IDS
            .iter()
            .map(|id| self.package_lock(id))
            .collect::<Result<Vec<_>>>()?;
        let data = self.diagnostics()?;
        let mut blockers: Vec<String> = data["services"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["state"] == "managed")
            .map(|s| s["service"].as_str().unwrap().to_owned())
            .collect();
        for pid in data["terminal_pids"].as_array().unwrap() {
            blockers.push(format!("terminal PID {pid}"));
        }
        for engine in data["heidisql"].as_array().unwrap() {
            blockers.push(format!("HeidiSQL for {engine}"));
        }
        if data["projects"].as_array().is_none_or(|p| !p.is_empty()) {
            blockers.push(format!("running project processes: {}", data["projects"]));
        }
        ensure!(
            blockers.is_empty(),
            "Stop or close these before moving: {}",
            blockers.join(", ")
        );
        let _guard = self.lock()?;
        let record = MoveRecord {
            app: tools::app_dir()?,
            workspace: self.root.clone(),
        };
        atomic(
            &self.root.join("config/move.json"),
            &serde_json::to_vec_pretty(&record)?,
        )?;
        Ok("Ready to move. Close Portstack and any external shells using this workspace, move the whole installation, then run Repair move from its new location.".into())
    }
    pub fn repair_portable(&self, previous_root: Option<&Path>) -> Result<String> {
        let app = tools::app_dir()?;
        let file = self.root.join("config/move.json");
        let record = match previous_root {
            Some(p) => {
                ensure!(
                    p.is_absolute() && p.parent().is_some(),
                    "Provide the previous absolute Portstack directory"
                );
                MoveRecord {
                    app: p.into(),
                    workspace: p.into(),
                }
            }
            None => read_optional::<MoveRecord>(&file)?
                .context("No prepared move was found. Supply the old installation directory.")?,
        };
        let mut messages = vec![];
        if record.app != app {
            messages.push(tools::relocate_path(&record.app, &app)?);
        }
        if record.app != app || record.workspace != self.root {
            messages.push(agents::relocate_registration(
                &record.app,
                &record.workspace,
                &app,
                self,
            )?);
        }
        let _guard = self.lock()?;
        atomic(
            &file,
            &serde_json::to_vec_pretty(&MoveRecord {
                app,
                workspace: self.root.clone(),
            })?,
        )?;
        messages.push(
            "Portable paths refreshed. Open new terminals to use the current installation.".into(),
        );
        Ok(messages.join("\n"))
    }
}

fn loopback_listeners() -> BTreeMap<u16, u32> {
    let mut listeners = BTreeMap::new();
    let Ok(output) = crate::operation::output(
        std::process::Command::new(catalog::sys("netstat.exe"))
            .args(["-a", "-n", "-o", "-p", "tcp"]),
        std::time::Duration::from_secs(5),
        8 << 20,
    ) else {
        return listeners;
    };
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut cells = line.split_whitespace();
        if cells.next() != Some("TCP") {
            continue;
        }
        let Some((host, port)) = cells.next().and_then(|v| v.rsplit_once(':')) else {
            continue;
        };
        if !matches!(host, "0.0.0.0" | "127.0.0.1" | "[::]")
            || !cells.next().is_some_and(|remote| remote.ends_with(":0"))
        {
            continue;
        }
        if let (Ok(port), Some(pid)) = (port.parse(), cells.last().and_then(|s| s.parse().ok())) {
            listeners.insert(port, pid);
        }
    }
    listeners
}

pub fn dispatch(s: &Stack, args: &[&str]) -> Result<Option<String>> {
    let message = match args {
        ["ports"] => serde_json::to_string_pretty(&s.service_ports()?)?,
        ["port", "set", id, port] => s.set_service_port(id, port.parse()?)?,
        ["doctor"] | ["move", "status"] => serde_json::to_string_pretty(&s.diagnostics()?)?,
        ["move", "prepare"] => s.prepare_move()?,
        ["move", "repair"] => s.repair_portable(None)?,
        ["move", "repair", old] => s.repair_portable(Some(Path::new(old)))?,
        ["backup", "directory"] => s.backup_dir()?.display().to_string(),
        ["backup", "directory", "--reset"] => s.set_backup_dir(None)?,
        ["backup", "directory", dir] => s.set_backup_dir(Some(Path::new(dir)))?,
        ["backup", "list"] => serde_json::to_string_pretty(&s.backup_inventory()?)?,
        ["backup", "verify", path] => {
            serde_json::to_string_pretty(&s.verify_backup(Path::new(path))?)?
        }
        ["db", "backup", engine, db, "--to", dir] => {
            serde_json::to_string_pretty(&s.backup_database(engine, db, Some(Path::new(dir)))?)?
        }
        ["db", "restore", engine, dump, "--as", name] => {
            s.restore_database(engine, Path::new(dump), name)?
        }
        _ => return Ok(None),
    };
    Ok(Some(message))
}
