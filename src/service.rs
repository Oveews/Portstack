use crate::{
    Stack, atomic,
    catalog::{executable, port, validate},
    read_optional,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    net::{SocketAddr, TcpListener, TcpStream},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_TIMEOUT},
    System::Threading::*,
};
const HIDDEN: u32 = 0x08000000;
#[derive(Serialize, Deserialize, Clone)]
pub struct Instance {
    pub pid: u32,
    created: u64,
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Handle {
    fn inspect(pid: u32, access: u32) -> Result<Option<(Self, PathBuf, u64)>> {
        unsafe {
            let raw = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | 0x100000 | access,
                0,
                pid,
            );
            if raw.is_null() {
                let e = std::io::Error::last_os_error();
                if e.raw_os_error() == Some(87) {
                    return Ok(None);
                }
                return Err(e.into());
            }
            let h = Self(raw);
            if WaitForSingleObject(raw, 0) != WAIT_TIMEOUT {
                return Ok(None);
            }
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            let mut t = FILETIME::default();
            let mut e = FILETIME::default();
            let mut k = FILETIME::default();
            let mut u = FILETIME::default();
            if QueryFullProcessImageNameW(raw, 0, path.as_mut_ptr(), &mut len) == 0
                || GetProcessTimes(raw, &mut t, &mut e, &mut k, &mut u) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            use std::os::windows::ffi::OsStringExt;
            Ok(Some((
                h,
                PathBuf::from(std::ffi::OsString::from_wide(&path[..len as usize])),
                ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64,
            )))
        }
    }
}
fn cmd(p: impl AsRef<Path>) -> Command {
    let mut c = Command::new(p.as_ref());
    c.creation_flags(HIDDEN).stdin(Stdio::null());
    c
}
fn run(c: &mut Command) -> Result<String> {
    run_with_timeout(c, Duration::from_secs(300))
}
pub(crate) fn run_with_timeout(c: &mut Command, timeout: Duration) -> Result<String> {
    let out = crate::operation::output(c, timeout, 8 << 20)?;
    ensure!(
        out.status.success(),
        "{} ({}): {} {}",
        Path::new(c.get_program())
            .file_name()
            .unwrap_or_default()
            .to_string_lossy(),
        out.status,
        String::from_utf8_lossy(&out.stderr).trim(),
        String::from_utf8_lossy(&out.stdout).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().into())
}
fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}
pub fn is_db(id: &str) -> bool {
    matches!(id, "mariadb" | "mysql" | "postgres")
}
pub(crate) fn database_identifier(id: &str, name: &str) -> Result<String> {
    ensure!(is_db(id), "Choose postgres, mariadb or mysql");
    ensure!(
        !name.is_empty()
            && name.len() <= 63
            && name.as_bytes()[0].is_ascii_alphabetic()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "Use a database name starting with a letter, followed by letters, digits or underscores (63 characters maximum)"
    );
    Ok(if id == "postgres" {
        format!("\"{name}\"")
    } else {
        format!("\u{60}{name}\u{60}")
    })
}
pub(crate) fn process_identity(pid: u32) -> Result<Option<(PathBuf, u64)>> {
    Ok(Handle::inspect(pid, 0)?.map(|(_, path, created)| (path, created)))
}
fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
impl Stack {
    pub fn record_terminal(&self, pid: u32) -> Result<()> {
        let Some((_, exe, created)) = Handle::inspect(pid, 0)? else {
            return Ok(());
        };
        ensure!(
            same_file(&exe, &crate::catalog::sys("cmd.exe")),
            "Unexpected terminal executable"
        );
        let dir = self.root.join("run/terminals");
        fs::create_dir_all(&dir)?;
        atomic(
            &dir.join(format!("{pid}-{created}.json")),
            &serde_json::to_vec(&Instance { pid, created })?,
        )
    }
    pub(crate) fn active_terminal_pids(&self) -> Result<Vec<u32>> {
        let dir = self.root.join("run/terminals");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for item in fs::read_dir(dir)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let path = item.path();
            if path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            if let Some(rec) = read_optional::<Instance>(&path)? {
                if let Some((_, exe, created)) = Handle::inspect(rec.pid, 0)? {
                    if created == rec.created && same_file(&exe, &crate::catalog::sys("cmd.exe")) {
                        ids.push(rec.pid);
                        continue;
                    }
                }
            }
        }
        Ok(ids)
    }
    fn record(&self, id: &str) -> PathBuf {
        self.root.join(format!("run/{id}.json"))
    }
    fn data(&self, id: &str) -> PathBuf {
        self.root.join("data").join(id)
    }
    fn log(&self, id: &str) -> PathBuf {
        self.root.join(format!("logs/{id}.log"))
    }
    fn checked_handle(&self, id: &str, access: u32) -> Result<Option<(Instance, Handle)>> {
        validate(id)?;
        let Some(rec) = read_optional::<Instance>(&self.record(id))? else {
            return Ok(None);
        };
        if let Some((h, path, t)) = Handle::inspect(rec.pid, access)? {
            if rec.created == t && same_file(&path, &self.package(id)?.join(executable(id))) {
                return Ok(Some((rec, h)));
            }
        }
        Ok(None)
    }
    pub fn live(&self, id: &str) -> Result<Option<Instance>> {
        Ok(self.checked_handle(id, 0)?.map(|p| p.0))
    }
    pub fn db_password(&self, id: &str) -> Result<String> {
        ensure!(
            is_db(id) && self.live(id)?.is_some(),
            "Start the database first"
        );
        self.password(id)
    }
    pub fn adminer_url(&self, id: &str) -> Result<String> {
        ensure!(is_db(id), "Choose postgres, mysql or mariadb");
        self.package("php").context("Install PHP to use Adminer")?;
        self.start(id)?;
        self.start("php")?;
        let (driver, user) = if id == "postgres" {
            ("pgsql", "postgres")
        } else {
            ("server", "root")
        };
        Ok(format!(
            "http://127.0.0.1:{}/__portstack/adminer.php?{driver}=127.0.0.1%3A{}&username={user}{}",
            self.service_port("php")?.unwrap(),
            self.service_port(id)?.unwrap(),
            if id == "postgres" { "&db=postgres" } else { "" }
        ))
    }
    fn password(&self, id: &str) -> Result<String> {
        let p = self.root.join(format!("config/{id}.key"));
        match fs::read_to_string(&p) {
            Ok(s) => {
                let s = s.trim();
                ensure!(
                    s.len() == 48 && s.bytes().all(|c| c.is_ascii_hexdigit()),
                    "Invalid key file for {id}"
                );
                Ok(s.to_owned())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ensure!(
                    !self.data(id).exists(),
                    "The existing {id} cluster needs its original config/{id}.key"
                );
                use rand::RngCore;
                let mut b = [0u8; 24];
                rand::rng().fill_bytes(&mut b);
                let s: String = b.iter().map(|v| format!("{v:02x}")).collect();
                atomic(&p, s.as_bytes())?;
                Ok(s)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn prepare_db(&self, id: &str, base: &Path) -> Result<()> {
        let data = self.data(id);
        let pass = self.password(id)?;
        if id != "postgres" {
            let conf = format!(
                "[client]\nuser=root\npassword={pass}\nhost=127.0.0.1\nport={}\nprotocol=TCP\n",
                self.service_port(id)?.unwrap()
            );
            atomic(
                &self.root.join(format!("config/{id}-client.ini")),
                conf.as_bytes(),
            )?;
        }
        if data.exists() {
            ensure!(
                data.join(".portstack-cluster").is_file(),
                "Unrecognized {id} data directory. Inspect {} before starting",
                data.display()
            );
            return Ok(());
        }
        let staging = tempfile::Builder::new()
            .prefix(".init-")
            .tempdir_in(self.root.join("data"))?;
        let cluster = staging.path().join("cluster");
        let bin = base.join("bin");
        match id {
            "postgres" => {
                let pw = staging.path().join("password");
                fs::write(&pw, format!("{pass}\n"))?;
                run(cmd(bin.join("initdb.exe"))
                    .arg("-D")
                    .arg(&cluster)
                    .args([
                        "-U",
                        "postgres",
                        "--encoding=UTF8",
                        "--locale=C",
                        "--auth=scram-sha-256",
                    ])
                    .arg(format!("--pwfile={}", pw.display())))?;
            }
            "mariadb" => {
                let helper = ["mariadb-install-db.exe", "mysql_install_db.exe"]
                    .iter()
                    .map(|n| bin.join(n))
                    .find(|p| p.exists())
                    .context("Missing MariaDB initializer")?;
                run(cmd(helper)
                    .arg(format!("--datadir={}", cluster.display()))
                    .arg(format!("--password={pass}"))
                    .arg(format!("--port={}", self.service_port(id)?.unwrap()))
                    .current_dir(base))?;
            }
            "mysql" => {
                run(cmd(bin.join("mysqld.exe"))
                    .args(["--no-defaults", "--initialize-insecure"])
                    .arg(format!("--basedir={}", base.display()))
                    .arg(format!("--datadir={}", cluster.display())))?;
                fs::write(
                    cluster.join(".first-start.sql"),
                    format!("ALTER USER 'root'@'localhost' IDENTIFIED BY '{pass}';\n"),
                )?;
            }
            _ => bail!("Unknown database"),
        }
        fs::write(cluster.join(".portstack-cluster"), id)?;
        fs::rename(cluster, data)?;
        Ok(())
    }
    fn nginx_args(&self, c: &mut Command) -> Result<()> {
        let prefix = self.root.join("run/nginx");
        fs::create_dir_all(prefix.join("logs"))?;
        fs::create_dir_all(prefix.join("temp"))?;
        c.arg("-p")
            .arg(format!("{}/", slash(&prefix)))
            .arg("-c")
            .arg(self.root.join("run/nginx.conf"));
        Ok(())
    }
    fn service_command(&self, id: &str, base: &Path, port: u16) -> Result<Command> {
        let mut c = cmd(base.join(executable(id)));
        c.current_dir(base);
        let data = self.data(id);

        match id {
            "mysql" | "mariadb" => {
                c.arg("--no-defaults")
                    .arg(format!("--basedir={}", base.display()))
                    .arg(format!("--datadir={}", data.display()))
                    .arg("--bind-address=127.0.0.1")
                    .arg(format!("--port={port}"))
                    .arg("--console");
                if id == "mysql" {
                    c.arg("--mysqlx=OFF");
                    let init = data.join(".first-start.sql");
                    if init.exists() {
                        c.arg(format!("--init-file={}", init.display()));
                    }
                }
            }
            "php" => {
                c.arg("-d")
                    .arg(format!("extension_dir={}", base.join("ext").display()));
                for ext in [
                    "mysqli",
                    "pdo_mysql",
                    "pgsql",
                    "pdo_pgsql",
                    "openssl",
                    "curl",
                    "mbstring",
                ] {
                    if base.join(format!("ext/php_{ext}.dll")).is_file() {
                        c.arg("-d").arg(format!("extension={ext}"));
                    }
                }
                c.arg("-d").arg(format!(
                    "session.save_path={}",
                    self.root.join("run/sessions").display()
                ));
                c.arg("-S")
                    .arg(format!("127.0.0.1:{port}"))
                    .arg("-t")
                    .arg(self.empty_web_root()?)
                    .arg(self.php_router()?);
            }
            "apache" | "nginx" => {
                let config = self.web_config(id, base, port)?;
                let path = self.root.join(if id == "apache" {
                    "run/httpd.conf"
                } else {
                    "run/nginx.conf"
                });
                atomic(&path, config.as_bytes())?;
                if id == "apache" {
                    c.arg("-d").arg(base).arg("-f").arg(path);
                } else {
                    self.nginx_args(&mut c)?;
                }
            }
            _ => bail!("{id} is a terminal runtime"),
        }
        Ok(c)
    }
    pub fn restart(&self, id: &str) -> Result<String> {
        ensure!(port(id).is_some(), "Select a managed service");
        let _g = self.package_lock(id)?;
        self.stop_locked(id)?;
        self.start_locked(id)
    }
    pub fn group(&self, action: &str) -> Result<String> {
        ensure!(
            matches!(action, "start" | "stop" | "restart"),
            "Unknown service action"
        );
        let state = self.state()?;
        let mut ids = vec!["mariadb", "mysql", "postgres", "php", "nginx", "apache"];
        if action == "stop" {
            ids.reverse();
        }
        let mut messages = Vec::new();
        let mut errors = false;
        for id in ids {
            if !state.active.contains_key(id) {
                continue;
            }
            let result = (|| -> Result<Option<String>> {
                let _guard = self.package_lock(id)?;
                if action == "restart" && self.live(id)?.is_none() {
                    return Ok(None);
                }
                if action == "stop" {
                    return Ok(Some(self.stop_locked(id)?));
                }
                if action == "restart" {
                    self.stop_locked(id)?;
                }
                Ok(Some(self.start_locked(id)?))
            })();
            match result {
                Ok(Some(msg)) => messages.push(msg),
                Ok(None) => continue,
                Err(e) => {
                    errors = true;
                    messages.push(format!("{id}: {e:#}"));
                }
            }
        }
        if messages.is_empty() {
            return Ok("No matching services.".into());
        }
        let text = messages.join("\n");
        ensure!(!errors, "{text}");
        Ok(text)
    }
    pub fn start(&self, id: &str) -> Result<String> {
        let _g = self.package_lock(id)?;
        self.start_locked(id)
    }
    fn start_locked(&self, id: &str) -> Result<String> {
        validate(id)?;
        let base = self.package(id)?;
        let port = self
            .service_port(id)?
            .context("Use a Portstack terminal to run this runtime")?;
        if self.live(id)?.is_some() {
            return Ok(format!("{id} is already running"));
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        drop(TcpListener::bind(addr).with_context(|| format!("Port {port} is in use"))?);
        if is_db(id) {
            self.prepare_db(id, &base)?;
        }
        crate::operation::check_cancelled()?;
        if id == "postgres" {
            let log = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.root.join("logs/postgres-control.log"))?;
            let launcher = cmd(base.join("bin/pg_ctl.exe"))
                .stdout(log.try_clone()?)
                .stderr(log)
                .arg("-D")
                .arg(self.data(id))
                .arg("-l")
                .arg(self.log(id))
                .args([
                    "-w",
                    "-t",
                    "60",
                    "-o",
                    &format!("-h 127.0.0.1 -p {port}"),
                    "start",
                ])
                .spawn()?;
            // pg_ctl launches the durable server. Let startup and ownership recording
            // finish before observing a cancellation so the server remains manageable.
            let status = crate::operation::with_cancel(None, || {
                crate::operation::wait_or_terminate(launcher, Duration::from_secs(75), &[], 0)
            })?;
            ensure!(
                status.success(),
                "PostgreSQL startup failed. See logs/postgres-control.log and {}",
                self.log(id).display()
            );
        }
        let pid = if id == "postgres" {
            let lines = fs::read_to_string(self.data(id).join("postmaster.pid"))?;
            lines
                .lines()
                .next()
                .context("Missing postgres PID")?
                .parse()?
        } else {
            let log = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.log(id))?;
            let mut c = self.service_command(id, &base, port)?;
            c.stdout(log.try_clone()?).stderr(log).spawn()?.id()
        };
        let (_, path, created) = Handle::inspect(pid, 0)?.with_context(|| {
            format!("{id} exited during startup. See {}", self.log(id).display())
        })?;
        ensure!(
            same_file(&path, &base.join(executable(id))),
            "Unexpected process image"
        );
        atomic(
            &self.record(id),
            &serde_json::to_vec(&Instance { pid, created })?,
        )?;
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            crate::operation::check_cancelled()?;
            ensure!(
                self.live(id)?.is_some(),
                "{id} exited. See {}",
                self.log(id).display()
            );
            if TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok() {
                let budget = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(3));
                if !is_db(id) || self.query_timeout(id, "SELECT 1", budget).is_ok() {
                    if id == "mysql" && self.data(id).join(".first-start.sql").exists() {
                        fs::remove_file(self.data(id).join(".first-start.sql"))?;
                    }
                    return Ok(format!("{id} is listening on {addr}"));
                }
            }
            thread::sleep(Duration::from_millis(200))
        }
        bail!(
            "{id} has not become ready. Inspect {} and use stop before retrying",
            self.log(id).display()
        )
    }
    pub fn stop(&self, id: &str) -> Result<String> {
        let _g = self.package_lock(id)?;
        self.stop_locked(id)
    }
    fn stop_locked(&self, id: &str) -> Result<String> {
        validate(id)?;
        let Some((rec, h)) =
            self.checked_handle(id, if id == "php" { PROCESS_TERMINATE } else { 0 })?
        else {
            return Ok(format!("{id} is stopped"));
        };
        let base = self.package(id)?;
        match id {
            "php" => unsafe {
                ensure!(
                    TerminateProcess(h.0, 0) != 0,
                    "Could not stop the PHP development server"
                );
            },
            "postgres" => {
                run(cmd(base.join("bin/pg_ctl.exe"))
                    .arg("-D")
                    .arg(self.data(id))
                    .args(["-w", "-t", "60", "-m", "fast", "stop"]))?;
            }
            "mysql" | "mariadb" => {
                let admin = if id == "mysql" {
                    "mysqladmin.exe"
                } else {
                    "mariadb-admin.exe"
                };
                run(cmd(base.join("bin").join(admin))
                    .arg(self.client_option(id))
                    .arg("shutdown"))?;
            }
            "nginx" => {
                let mut c = cmd(base.join("nginx.exe"));
                self.nginx_args(&mut c)?;
                run(c.args(["-s", "quit"]))?;
            }
            "apache" => unsafe {
                let name: Vec<u16> = format!("ap{}_shutdown\0", rec.pid).encode_utf16().collect();
                let raw = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
                ensure!(!raw.is_null(), "Apache shutdown event is unavailable");
                let event = Handle(raw);
                ensure!(SetEvent(event.0) != 0, "Apache shutdown failed");
            },
            _ => bail!("No managed service for {id}"),
        }
        ensure!(
            unsafe { WaitForSingleObject(h.0, 60000) } == 0,
            "Timed out waiting for {id} to stop"
        );
        fs::remove_file(self.record(id))?;
        Ok(format!("Stopped {id}"))
    }
    fn client_option(&self, id: &str) -> String {
        format!(
            "--defaults-file={}",
            self.root.join(format!("config/{id}-client.ini")).display()
        )
    }
    pub(crate) fn db_cmd(&self, id: &str, dump: bool) -> Result<Command> {
        ensure!(is_db(id), "Choose postgres, mariadb or mysql");
        let bin = self.package(id)?.join("bin");
        if id == "postgres" {
            let mut c = cmd(bin.join(if dump { "pg_dump.exe" } else { "psql.exe" }));
            c.env("PGPASSWORD", self.password(id)?).args([
                "-h",
                "127.0.0.1",
                "-p",
                &self.service_port(id)?.unwrap().to_string(),
                "-U",
                "postgres",
                "-w",
            ]);
            if !dump {
                c.args(["-X", "-d", "postgres", "-v", "ON_ERROR_STOP=1"]);
            }
            Ok(c)
        } else {
            let name = match (id, dump) {
                ("mariadb", true) => "mariadb-dump.exe",
                ("mariadb", false) => "mariadb.exe",
                (_, true) => "mysqldump.exe",
                _ => "mysql.exe",
            };
            let mut c = cmd(bin.join(name));
            c.arg(self.client_option(id));
            Ok(c)
        }
    }
    pub(crate) fn query(&self, id: &str, sql: &str) -> Result<String> {
        self.query_timeout(id, sql, Duration::from_secs(60))
    }
    fn query_timeout(&self, id: &str, sql: &str, timeout: Duration) -> Result<String> {
        let mut c = self.db_cmd(id, false)?;
        if id == "postgres" {
            c.args(["-At", "-c", sql]);
        } else {
            c.args(["--batch", "--skip-column-names", "-e", sql]);
        }
        run_with_timeout(&mut c, timeout)
    }
    pub fn db(&self, action: &str, id: &str, name: Option<&str>) -> Result<String> {
        ensure!(is_db(id), "Choose postgres, mariadb or mysql");
        if action == "backup" {
            return Ok(self
                .backup_database(id, name.context("A database name is required")?, None)?
                .dump
                .display()
                .to_string());
        }
        let _g = self.package_lock(id)?;
        ensure!(self.live(id)?.is_some(), "Start {id} first");
        if action == "list" {
            return self.query(
                id,
                if id == "postgres" {
                    "SELECT datname FROM pg_database WHERE NOT datistemplate ORDER BY datname"
                } else {
                    "SHOW DATABASES"
                },
            );
        }
        if action == "console" {
            let mut c = self.db_cmd(id, false)?;
            c.creation_flags(0)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit());
            drop(_g);
            ensure!(c.status()?.success(), "Database console returned an error");
            return Ok(String::new());
        }
        let n = name.context("A database name is required")?;
        let quoted = database_identifier(id, n)?;
        if action == "create" {
            self.query(id, &format!("CREATE DATABASE {quoted}"))?;
            return Ok(format!("Created {n} on {id}"));
        }
        bail!("Unknown database action {action}")
    }
    pub fn log_tail(&self, id: &str) -> Result<String> {
        validate(id)?;
        let mut f = File::open(self.log(id)).context("No service log yet")?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(16384)))?;
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
}
