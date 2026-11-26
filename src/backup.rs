use crate::{
    Stack, atomic, operation, read_optional,
    service::{database_identifier, run_with_timeout},
};
use anyhow::{Context, Result, bail, ensure};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default, Serialize, Deserialize)]
struct Destinations {
    default: Option<PathBuf>,
    known: Vec<PathBuf>,
}
#[derive(Serialize, Deserialize)]
struct Manifest {
    format: u8,
    engine: String,
    source_database: String,
    engine_version: String,
    created_unix: u64,
    bytes: u64,
    sha256: String,
    file: String,
}
#[derive(Serialize)]
pub struct BackupReceipt {
    pub dump: PathBuf,
    pub metadata: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

fn hash(file: &mut File) -> Result<(String, u64)> {
    file.rewind()?;
    let mut digest = Sha256::new();
    let mut count = 0u64;
    let mut buf = [0u8; 65536];
    loop {
        operation::check_cancelled()?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        count += n as u64;
    }
    file.rewind()?;
    Ok((format!("{:x}", digest.finalize()), count))
}
fn meta_path(dump: &Path) -> PathBuf {
    let mut name = dump.as_os_str().to_owned();
    name.push(".portstack.json");
    name.into()
}
fn absolute_dir(dir: &Path) -> Result<PathBuf> {
    ensure!(dir.is_absolute(), "Choose an absolute backup directory");
    fs::create_dir_all(dir)?;
    ensure!(
        fs::metadata(dir)?.is_dir(),
        "Backup destination is not a directory"
    );
    Ok(dir.to_owned())
}
fn ordinary(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(
        m.is_file() && m.file_attributes() & 0x400 == 0,
        "Choose a regular backup file"
    );
    Ok(())
}
fn read_manifest(dump: &Path) -> Result<Manifest> {
    let path = meta_path(dump);
    ordinary(&path).context("This backup requires a Portstack manifest. Earlier SQL exports can be opened using the vendor client.")?;
    let f = File::open(&path)?;
    ensure!(
        f.metadata()?.len() <= 65536,
        "Backup manifest exceeds 64 KiB"
    );
    let manifest: Manifest = serde_json::from_reader(f.take(65536))?;
    ensure!(
        manifest.format == 1 && dump.file_name().and_then(|v| v.to_str()) == Some(&manifest.file),
        "Backup manifest belongs to a different file"
    );
    database_identifier(&manifest.engine, &manifest.source_database)?;
    ensure!(
        manifest.sha256.len() == 64 && manifest.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid backup checksum"
    );
    Ok(manifest)
}
fn random_hex(bytes: usize) -> String {
    let mut b = vec![0; bytes];
    rand::rng().fill_bytes(&mut b);
    b.iter().map(|v| format!("{v:02x}")).collect()
}

impl Stack {
    fn destinations(&self) -> Result<Destinations> {
        Ok(read_optional(&self.root.join("config/backups.json"))?.unwrap_or_default())
    }
    fn resolve_destination(&self, dir: &Path) -> PathBuf {
        if dir.is_absolute() {
            dir.into()
        } else {
            self.root.join(dir)
        }
    }
    fn save_destination(&self, path: Option<&Path>, make_default: bool) -> Result<()> {
        let _guard = self.lock()?;
        let mut cfg = self.destinations()?;
        let recorded = path.map(|p| p.strip_prefix(&self.root).unwrap_or(p).to_path_buf());
        if let Some(path) = &recorded {
            if !cfg.known.contains(path) {
                cfg.known.push(path.clone());
            }
        }
        if make_default {
            cfg.default = recorded;
        }
        atomic(
            &self.root.join("config/backups.json"),
            &serde_json::to_vec_pretty(&cfg)?,
        )
    }
    pub fn backup_dir(&self) -> Result<PathBuf> {
        Ok(self
            .destinations()?
            .default
            .map(|v| self.resolve_destination(&v))
            .unwrap_or_else(|| self.root.join("backups")))
    }
    pub fn set_backup_dir(&self, path: Option<&Path>) -> Result<String> {
        let dir = path.map(absolute_dir).transpose()?;
        self.save_destination(dir.as_deref(), true)?;
        Ok(format!(
            "Backups will be saved to {}",
            self.backup_dir()?.display()
        ))
    }
    fn backup_dirs(&self) -> Result<Vec<PathBuf>> {
        let mut dirs = vec![self.root.join("backups")];
        for path in self.destinations()?.known {
            let path = self.resolve_destination(&path);
            if !dirs.contains(&path) {
                dirs.push(path)
            }
        }
        Ok(dirs)
    }
    pub fn backup_database(
        &self,
        engine: &str,
        name: &str,
        destination: Option<&Path>,
    ) -> Result<BackupReceipt> {
        database_identifier(engine, name)?;
        let _guard = self.package_lock(engine)?;
        ensure!(
            self.live(engine)?.is_some(),
            "Start {engine} before backing up"
        );
        let dir = absolute_dir(
            &destination
                .map(Path::to_path_buf)
                .unwrap_or(self.backup_dir()?),
        )?;
        let mut dump = self.db_cmd(engine, true)?;
        let ext = if engine == "postgres" {
            dump.args(["--format=custom", "--no-owner", "--no-privileges"]);
            "dump"
        } else {
            dump.args([
                "--single-transaction",
                "--routines",
                "--events",
                "--hex-blob",
                "--no-tablespaces",
            ]);
            if engine == "mysql" {
                dump.arg("--set-gtid-purged=OFF");
            }
            "sql"
        };
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        operation::write_backup(dump.arg(name), temp.reopen()?)?;
        temp.as_file().sync_all()?;
        let (sha256, bytes) = hash(temp.as_file_mut())?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let file = format!("{engine}-{name}-{}.{}", stamp.as_nanos(), ext);
        let path = dir.join(&file);
        let manifest = Manifest {
            format: 1,
            engine: engine.into(),
            source_database: name.into(),
            engine_version: self
                .state()?
                .active
                .get(engine)
                .context("Missing database engine version")?
                .clone(),
            created_unix: stamp.as_secs(),
            bytes,
            sha256: sha256.clone(),
            file,
        };
        let mut side = tempfile::NamedTempFile::new_in(&dir)?;
        serde_json::to_writer_pretty(side.as_file_mut(), &manifest)?;
        side.as_file().sync_all()?;
        if destination.is_some() {
            self.save_destination(Some(&dir), false)?;
        }
        temp.persist_noclobber(&path)?;
        let metadata = meta_path(&path);
        if let Err(error) = side.persist_noclobber(&metadata) {
            fs::remove_file(&path)?;
            return Err(error.into());
        }
        Ok(BackupReceipt {
            dump: path,
            metadata,
            sha256,
            bytes,
        })
    }
    pub fn backup_inventory(&self) -> Result<Value> {
        let mut entries = vec![];
        for dir in self.backup_dirs()? {
            if !dir.is_dir() {
                entries.push(json!({"directory":dir,"verification":"destination unavailable"}));
                continue;
            }
            for entry in fs::read_dir(&dir)? {
                let path = entry?.path();
                if !matches!(
                    path.extension().and_then(|v| v.to_str()),
                    Some("sql" | "dump")
                ) || ordinary(&path).is_err()
                {
                    continue;
                }
                match read_manifest(&path) {
                    Ok(m) => {
                        let size = fs::metadata(&path)?.len();
                        entries.push(json!({"dump":path,"metadata":meta_path(&path),"engine":m.engine,"source_database":m.source_database,"engine_version":m.engine_version,
                        "created_unix":m.created_unix,"bytes":size,"sha256":m.sha256,"verification":if size!=m.bytes{"size mismatch"}else{"verify checksum before restore"}}));
                    }
                    Err(e) => {
                        entries.push(json!({"dump":path,"verification":format!("unverified: {e}")}))
                    }
                }
            }
        }
        entries.sort_by_key(|item| std::cmp::Reverse(item["created_unix"].as_u64().unwrap_or(0)));
        Ok(Value::Array(entries))
    }
    fn verified_dump(&self, path: &Path) -> Result<(File, Manifest)> {
        ensure!(path.is_absolute(), "Choose an absolute backup file path");
        let parent = path
            .parent()
            .context("Missing backup directory")?
            .canonicalize()?;
        ensure!(
            self.backup_dirs()?
                .iter()
                .any(|dir| dir.canonicalize().is_ok_and(|p| p == parent)),
            "Choose a file directly inside a configured backup directory"
        );
        ordinary(path)?;
        // Keep this read handle open through restore. Windows denies concurrent write/delete opens.
        let mut file = OpenOptions::new().read(true).share_mode(1).open(path)?;
        let m = read_manifest(path)?;
        ensure!(
            m.bytes == file.metadata()?.len(),
            "Backup length does not match its manifest"
        );
        let (digest, _) = hash(&mut file)?;
        ensure!(digest == m.sha256, "Backup checksum mismatch");
        Ok((file, m))
    }
    pub fn verify_backup(&self, path: &Path) -> Result<BackupReceipt> {
        let (_, m) = self.verified_dump(path)?;
        Ok(BackupReceipt {
            dump: path.into(),
            metadata: meta_path(path),
            sha256: m.sha256,
            bytes: m.bytes,
        })
    }
    pub fn restore_database(&self, engine: &str, path: &Path, target: &str) -> Result<String> {
        let name = database_identifier(engine, target)?;
        let _guard = self.package_lock(engine)?;
        ensure!(
            self.live(engine)?.is_some(),
            "Start {engine} before restoring"
        );
        let (file, manifest) = self.verified_dump(path)?;
        ensure!(
            manifest.engine == engine,
            "This backup belongs to {}",
            manifest.engine
        );
        ensure!(
            !manifest.source_database.eq_ignore_ascii_case(target),
            "Choose a new name distinct from the source database"
        );
        let user = format!("psr{}", random_hex(10));
        let secret = random_hex(24);
        // Observe cancellation outside this commit boundary so a successful CREATE
        // cannot be mistaken for a failed one and abandoned without rollback.
        operation::check_cancelled()?;
        let template = if engine == "postgres" {
            " TEMPLATE template0"
        } else {
            ""
        };
        operation::with_cancel(None, || {
            self.query(engine, &format!("CREATE DATABASE {name}{template}"))
        })?;
        let create_user = if engine == "postgres" {
            format!(
                "CREATE ROLE {user} LOGIN PASSWORD '{secret}' NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION"
            )
        } else {
            format!("CREATE USER '{user}'@'localhost' IDENTIFIED BY '{secret}'")
        };
        if let Err(e) = operation::with_cancel(None, || self.query(engine, &create_user)) {
            operation::with_cancel(None, || {
                self.query(engine, &format!("DROP DATABASE {name}"))
            })
            .context("Unable to remove the newly created empty database")?;
            return Err(e);
        }
        let result = (|| -> Result<()> {
            let base = self.package(engine)?.join("bin");
            let port = self.service_port(engine)?.unwrap().to_string();
            let mut importer;
            let mut credentials;
            if engine == "postgres" {
                self.query(engine, &format!("ALTER DATABASE {name} OWNER TO {user}"))?;
                importer = Command::new(base.join("pg_restore.exe"));
                importer.env("PGPASSWORD", &secret).args([
                    "-h",
                    "127.0.0.1",
                    "-p",
                    &port,
                    "-U",
                    &user,
                    "-w",
                    "-d",
                    target,
                    "--single-transaction",
                    "--no-owner",
                    "--no-privileges",
                    "--no-tablespaces",
                    "--no-subscriptions",
                    "--no-publications",
                ]);
            } else {
                let literal_names = engine == "mysql"
                    && self
                        .query(engine, "SHOW VARIABLES LIKE 'partial_revokes'")?
                        .split_whitespace()
                        .nth(1)
                        .is_some_and(|v| v.eq_ignore_ascii_case("ON") || v == "1");
                let grant = if literal_names {
                    name.clone()
                } else {
                    name.replace('_', "\\_")
                };
                self.query(
                    engine,
                    &format!("GRANT ALL PRIVILEGES ON {grant}.* TO '{user}'@'localhost'"),
                )?;
                importer = Command::new(base.join(if engine == "mysql" {
                    "mysql.exe"
                } else {
                    "mariadb.exe"
                }));
                credentials = tempfile::NamedTempFile::new_in(self.root.join("run"))?;
                writeln!(credentials, "[client]\npassword={secret}")?;
                credentials.flush()?;
                importer
                    .arg(format!("--defaults-file={}", credentials.path().display()))
                    .args([
                        "--protocol=TCP",
                        "--host=127.0.0.1",
                        "--port",
                        &port,
                        "--user",
                        &user,
                        "--binary-mode",
                        "--local-infile=0",
                        "--skip-reconnect",
                        "--batch",
                        "--database",
                        target,
                    ]);
                if engine == "mariadb" {
                    importer.arg("--sandbox");
                }
            }
            importer.stdin(file);
            run_with_timeout(&mut importer, Duration::from_secs(24 * 3600))?;
            Ok(())
        })();
        // A restored view, trigger or routine can depend on its owner. Keep that
        // local, database-only account locked after success, with its random password discarded.
        operation::with_cancel(None, || -> Result<()> {
            if let Err(error) = result {
                self.query(engine,&format!("DROP DATABASE {name}")).with_context(||format!("Restore failed ({error:#}); remove the partial database {target} manually"))?;
                self.query(
                    engine,
                    &if engine == "postgres" {
                        format!("DROP ROLE {user}")
                    } else {
                        format!("DROP USER '{user}'@'localhost'")
                    },
                )?;
                bail!("Restore failed; the new database {target} was removed. {error:#}")
            }
            self.query(
                engine,
                &if engine == "postgres" {
                    format!("ALTER ROLE {user} NOLOGIN")
                } else {
                    format!("ALTER USER '{user}'@'localhost' ACCOUNT LOCK")
                },
            )?;
            Ok(())
        })?;
        Ok(format!(
            "Restored {} into the new {engine} database {target}",
            manifest.source_database
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, os::windows::process::CommandExt};

    struct Running<'a>(&'a Stack, &'a str);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            let _ = self.0.stop(self.1);
        }
    }
    struct Junction(PathBuf);
    impl Drop for Junction {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    #[ignore = "requires PORTSTACK_TEST_INSTALL and a private PORTSTACK_TEST_SCRATCH directory"]
    fn backup_verify_and_restore_as_new_for_three_real_engines() -> Result<()> {
        let installed = Stack {
            root: std::env::var("PORTSTACK_TEST_INSTALL")?.into(),
        };
        let tmp = tempfile::tempdir_in(std::env::var("PORTSTACK_TEST_SCRATCH")?)?;
        let external = tempfile::tempdir()?;
        let s = Stack {
            root: tmp.path().into(),
        };
        for dir in ["packages", "config", "run", "data", "logs", "backups"] {
            fs::create_dir(s.root.join(dir))?;
        }
        let mut state = crate::State::default();
        let mut links = vec![];
        for engine in ["postgres", "mysql", "mariadb"] {
            let version = installed.state()?.active[engine].clone();
            let base = s.root.join("packages").join(engine);
            fs::create_dir(&base)?;
            let link = base.join(&version);
            let status = Command::new(crate::catalog::sys("cmd.exe"))
                .creation_flags(0x08000000)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&link)
                .arg(
                    installed
                        .package(engine)?
                        .display()
                        .to_string()
                        .replace('/', "\\"),
                )
                .output()?;
            ensure!(
                status.status.success(),
                "{}",
                String::from_utf8_lossy(&status.stderr)
            );
            links.push(Junction(link));
            state.active.insert(engine.to_owned(), version);
            let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
            s.set_service_port(engine, port)?;
        }
        s.save(&state)?;
        s.set_backup_dir(Some(external.path()))?;
        for engine in ["postgres", "mysql", "mariadb"] {
            eprintln!(
                "Checking {engine} on disposable port {}",
                s.service_port(engine)?.unwrap()
            );
            let guard = Running(&s, engine);
            s.start(engine)
                .with_context(|| format!("{engine} fixture startup"))?;
            s.db("create", engine, Some("original"))?;
            let table = |db: &str, sql: &str| -> Result<String> {
                let mut cmd = s.db_cmd(engine, false)?;
                if engine == "postgres" {
                    cmd.args(["-d", db, "-At", "-c", sql]);
                } else {
                    cmd.args([
                        "--database",
                        db,
                        "--batch",
                        "--skip-column-names",
                        "-e",
                        sql,
                    ]);
                }
                run_with_timeout(&mut cmd, Duration::from_secs(10))
            };
            table(
                "original",
                "CREATE TABLE sample (id INTEGER PRIMARY KEY); INSERT INTO sample VALUES (7)",
            )?;
            let receipt = s.backup_database(engine, "original", None)?;
            assert_eq!(s.verify_backup(&receipt.dump)?.sha256, receipt.sha256);
            assert!(
                s.restore_database(engine, &receipt.dump, "original")
                    .is_err()
            );
            s.restore_database(engine, &receipt.dump, "restore_copy")
                .with_context(|| format!("{engine} restore"))?;
            assert_eq!(table("restore_copy", "SELECT id FROM sample")?, "7");
            assert!(
                s.restore_database(engine, &receipt.dump, "restore_copy")
                    .is_err()
            );
            assert_eq!(table("original", "SELECT id FROM sample")?, "7");
            let mut file = OpenOptions::new().append(true).open(&receipt.dump)?;
            file.write_all(b"changed")?;
            drop(file);
            assert!(s.verify_backup(&receipt.dump).is_err());
            s.stop(engine)?;
            drop(guard);
        }
        assert_eq!(s.backup_inventory()?.as_array().unwrap().len(), 3);
        drop(links);
        Ok(())
    }
}
