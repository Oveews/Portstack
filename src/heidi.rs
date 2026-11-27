use crate::{
    Stack, atomic,
    catalog::{self, Release},
    read_optional,
    service::{is_db, process_identity},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const REPOSITORY: &str = "https://github.com/HeidiSQL/HeidiSQL";
const RELEASE_API: &str = "https://api.github.com/repos/HeidiSQL/HeidiSQL/releases/latest";
#[derive(Serialize, Deserialize)]
struct Installed {
    version: String,
    archive_sha256: String,
    exe_sha256: String,
}
#[derive(Serialize, Deserialize)]
struct Instance {
    pid: u32,
    created: u64,
    exe: PathBuf,
}

fn release(v: &Value) -> Result<Release> {
    ensure!(
        v["draft"] == false && v["prerelease"] == false,
        "Expected a published stable HeidiSQL release"
    );
    let tag = v["tag_name"]
        .as_str()
        .context("Missing HeidiSQL version tag")?;
    let version = tag.strip_prefix('v').context("Unrecognized release tag")?;
    catalog::numbers(version)?;
    let name = format!("HeidiSQL_{version}_64_Portable.zip");
    let url = format!("{REPOSITORY}/releases/download/{tag}/{name}");
    let asset = v["assets"]
        .as_array()
        .context("Missing HeidiSQL assets")?
        .iter()
        .find(|a| a["name"] == name)
        .context("The official release does not contain its x64 portable archive")?;
    ensure!(
        asset["state"] == "uploaded" && asset["browser_download_url"] == url,
        "Unexpected HeidiSQL archive origin"
    );
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("The official release is missing a SHA-256 asset digest")?;
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid official archive digest"
    );
    Ok(Release {
        version: version.into(),
        url,
        hash: digest.to_owned(),
        folder: String::new(),
    })
}
fn latest() -> Result<Release> {
    release(&serde_json::from_slice(&catalog::get(RELEASE_API)?)?)
}
fn receipt(s: &Stack) -> PathBuf {
    s.root.join("config/heidisql.json")
}
fn directory(s: &Stack, version: &str) -> Result<PathBuf> {
    catalog::numbers(version)?;
    Ok(s.root.join("packages/heidisql").join(version))
}
fn current(s: &Stack) -> Result<Option<Installed>> {
    let i = read_optional::<Installed>(&receipt(s))?;
    if let Some(i) = &i {
        ensure!(
            directory(s, &i.version)?.join("heidisql.exe").is_file(),
            "HeidiSQL {} is incomplete. Restore the package folder or remove the broken installation receipt before installing again.",
            i.version
        );
    }
    Ok(i)
}
pub fn is_installed(s: &Stack) -> Result<bool> {
    Ok(current(s)?.is_some())
}
fn exe_digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
fn install(s: &Stack, update: bool) -> Result<String> {
    let _guard = s.named_lock("heidisql", false)?;
    let old = current(s)?;
    ensure!(!update || old.is_some(), "Install HeidiSQL Portable first");
    let r = latest()?;
    if let Some(i) = &old {
        if catalog::numbers(&i.version)? >= catalog::numbers(&r.version)? {
            ensure!(
                i.version != r.version || i.archive_sha256 == r.hash,
                "Official digest changed for an already installed version"
            );
            return Ok(format!("HeidiSQL Portable {} is current.", i.version));
        }
    }
    // v13's Windows client uses a different portable settings format and ignores
    // --psettings. Keep the active version until its profile migration is supported.
    ensure!(
        catalog::numbers(&r.version)?[0] == 12,
        "HeidiSQL {} requires a newer Portstack portable profile adapter.",
        r.version
    );
    let parent = s.root.join("packages/heidisql");
    fs::create_dir_all(&parent)?;
    let dest = directory(s, &r.version)?;
    let stage = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&parent)?;
    catalog::unpack(&r, stage.path())?;
    let payload = stage.path().join("payload");
    for file in [
        "heidisql.exe",
        "portable.lock",
        "libmariadb.dll",
        "libmysql.dll",
        "license.txt",
    ] {
        ensure!(
            payload.join(file).is_file(),
            "Official portable archive is missing {file}"
        );
    }
    let installed = Installed {
        version: r.version,
        archive_sha256: r.hash,
        exe_sha256: exe_digest(&payload.join("heidisql.exe"))?,
    };
    if dest.exists() {
        // A crash can leave a fully verified version staged before the receipt was
        // committed. Compare all vendor files before promoting an existing tree.
        verify_existing(&payload, &dest)?;
    } else {
        fs::rename(&payload, &dest)?;
    }
    atomic(&receipt(s), &serde_json::to_vec_pretty(&installed)?)?;
    Ok(format!(
        "Installed HeidiSQL Portable {}.",
        installed.version
    ))
}
fn verify_existing(reference: &Path, dest: &Path) -> Result<()> {
    for entry in fs::read_dir(reference)? {
        let entry = entry?;
        let candidate = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            verify_existing(&entry.path(), &candidate)?;
        } else {
            ensure!(
                exe_digest(&entry.path())? == exe_digest(&candidate)?,
                "Existing HeidiSQL package differs from the verified archive at {}",
                candidate.display()
            );
        }
    }
    Ok(())
}
fn session_name(engine: &str) -> String {
    format!("Portstack-{engine}")
}
fn library(engine: &str, folder: &Path) -> Result<String> {
    if engine == "postgres" {
        if folder.join("libpq.dll").is_file() {
            return Ok("libpq.dll".into());
        }
        return fs::read_dir(folder)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let major = name
                    .strip_prefix("libpq-")?
                    .strip_suffix(".dll")?
                    .parse::<u32>()
                    .ok()?;
                Some((major, name))
            })
            .max_by_key(|(major, _)| *major)
            .map(|(_, name)| name)
            .context("No PostgreSQL client library in the portable archive");
    }
    Ok(if engine == "mysql" {
        "libmysql.dll"
    } else {
        "libmariadb.dll"
    }
    .into())
}
fn profile(old: &str, engine: &str, port: u16, dir: &Path, driver: &str) -> Result<String> {
    ensure!(is_db(engine), "Choose postgres, mysql or mariadb");
    let session = format!("Servers\\{}\\", session_name(engine));
    let mut values = BTreeMap::new();
    let pg = engine == "postgres";
    for (name, kind, value) in [
        ("Host", 1, "127.0.0.1".into()),
        // HeidiSQL v12 reads the port using TRegistry.ReadString.
        ("Port", 1, port.to_string()),
        (
            "User",
            1,
            if pg { "postgres".into() } else { "root".into() },
        ),
        ("NetType", 3, if pg { "8".into() } else { "0".into() }),
        (
            "Databases",
            1,
            if pg { "postgres".into() } else { String::new() },
        ),
        ("LoginPrompt", 3, "1".into()),
        ("WindowsAuth", 3, "0".into()),
        ("Password", 1, String::new()),
    ] {
        values.insert(format!("{session}{name}"), (kind, value));
    }
    values.insert(format!("{session}Library"), (1, driver.into()));
    for (key, subdir) in [
        ("CustomSnippetsDirectory", "snippets"),
        ("SessionLogsDirectory", "logs"),
    ] {
        let path = dir.join(subdir);
        fs::create_dir_all(&path)?;
        values.insert(key.to_string(), (1, format!("{}\\", path.display())));
    }
    values.insert("AllowMultipleInstances".into(), (3, "1".into()));
    values.insert("Updatecheck".into(), (3, "0".into()));
    let mut result = String::new();
    for line in old.trim_start_matches('\u{feff}').lines() {
        let managed = line
            .split_once("<|||>")
            .is_some_and(|(k, _)| values.keys().any(|name| name.eq_ignore_ascii_case(k)));
        if !managed {
            result.push_str(line);
            result.push_str("\r\n");
        }
    }
    for (k, (kind, value)) in values {
        result.push_str(&format!("{k}<|||>{kind}<|||>{value}\r\n"));
    }
    Ok(result)
}
fn running(file: &Path) -> Result<bool> {
    let Some(saved) = read_optional::<Instance>(file)? else {
        return Ok(false);
    };
    Ok(process_identity(saved.pid)?
        .is_some_and(|(exe, created)| created == saved.created && exe == saved.exe))
}
pub fn active_engines(s: &Stack) -> Result<Vec<String>> {
    let mut active = vec![];
    for engine in ["postgres", "mysql", "mariadb"] {
        if running(&s.root.join(format!("run/heidisql-{engine}.json")))? {
            active.push(engine.into())
        }
    }
    Ok(active)
}
fn launch(s: &Stack, engine: &str) -> Result<String> {
    ensure!(is_db(engine), "Choose postgres, mysql or mariadb");
    let _guard = s.named_lock("heidisql", false)?;
    let installed = current(s)?.context("Install HeidiSQL Portable first")?;
    let record = s.root.join(format!("run/heidisql-{engine}.json"));
    if running(&record)? {
        return Ok(format!("HeidiSQL is already open for {engine}."));
    }
    let folder = directory(s, &installed.version)?;
    let exe = folder.join("heidisql.exe");
    ensure!(
        exe_digest(&exe)? == installed.exe_sha256 && folder.join("portable.lock").is_file(),
        "HeidiSQL's portable executable or mode marker has changed. Restore the verified package first."
    );
    s.start(engine)?;
    let data = s.root.join("data/heidisql").join(engine);
    fs::create_dir_all(&data)?;
    let path = data.join("portable_settings.txt");
    let old = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let port = s.service_port(engine)?.context("Missing database port")?;
    atomic(
        &path,
        profile(&old, engine, port, &data, &library(engine, &folder)?)?.as_bytes(),
    )?;
    let mut child = Command::new(&exe)
        .arg(format!("--psettings={}", path.display()))
        .arg(format!("--description={}", session_name(engine)))
        .current_dir(&folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let saved = (|| -> Result<()> {
        let (exe, created) =
            process_identity(child.id())?.context("HeidiSQL exited before startup completed")?;
        atomic(
            &record,
            &serde_json::to_vec(&Instance {
                pid: child.id(),
                created,
                exe,
            })?,
        )
    })();
    if let Err(e) = saved {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok(format!(
        "Opened HeidiSQL for {engine} at 127.0.0.1:{port}. Use Copy password to sign in."
    ))
}
pub fn command(s: &Stack, args: &[&str]) -> Result<String> {
    match args {
        ["status"] => Ok(current(s)?
            .map(|i| format!("HeidiSQL Portable {} installed.", i.version))
            .unwrap_or_else(|| "HeidiSQL Portable is available to install.".into())),
        ["check"] => {
            let r = latest()?;
            let status = match current(s)? {
                Some(i) if catalog::numbers(&i.version)? < catalog::numbers(&r.version)? => {
                    format!("Update available: {} → {}", i.version, r.version)
                }
                Some(i) => format!("HeidiSQL Portable {} is current.", i.version),
                None => format!("HeidiSQL Portable {} is available.", r.version),
            };
            Ok(status)
        }
        ["install"] => install(s, false),
        ["update"] => install(s, true),
        ["launch", engine] => launch(s, engine),
        _ => bail!("Use heidi status, check, install, update or launch ENGINE"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_the_digest_and_origin_of_the_portable_asset() -> Result<()> {
        let asset = json!({"tag_name":"v12.22","draft":false,"prerelease":false,"assets":[{
            "name":"HeidiSQL_12.22_64_Portable.zip","state":"uploaded",
            "browser_download_url":format!("{REPOSITORY}/releases/download/v12.22/HeidiSQL_12.22_64_Portable.zip"),
            "digest":format!("sha256:{}","1".repeat(64))}]});
        assert_eq!(release(&asset)?.version, "12.22");
        let mut unverified = asset.clone();
        unverified["assets"][0]["digest"] = Value::Null;
        assert!(release(&unverified).is_err());
        let mut other = asset;
        other["assets"][0]["browser_download_url"] = json!("https://example.invalid/download.zip");
        assert!(release(&other).is_err());
        Ok(())
    }
    #[test]
    fn profile_tracks_the_service_and_preserves_other_preferences() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for (engine, user, driver) in [
            ("postgres", "postgres", 8),
            ("mysql", "root", 0),
            ("mariadb", "root", 0),
        ] {
            let session = format!("Servers\\{}\\", session_name(engine));
            let original = format!(
                "FontSize<|||>3<|||>12\r\n{session}Port<|||>3<|||>1000\r\n{session}Password<|||>1<|||>old_secret\r\n"
            );
            let refreshed = profile(&original, engine, 5478, tmp.path(), "fixture.dll")?;
            for entry in [
                format!("{session}User<|||>1<|||>{user}"),
                format!("{session}NetType<|||>3<|||>{driver}"),
                format!("{session}Host<|||>1<|||>127.0.0.1"),
                format!("{session}Port<|||>1<|||>5478"),
                format!("{session}LoginPrompt<|||>3<|||>1"),
            ] {
                assert!(refreshed.lines().any(|line| line == entry));
            }
            assert!(refreshed.contains("FontSize<|||>3<|||>12"));
            assert!(!refreshed.contains("old_secret") && !refreshed.contains("1000"));
            assert_eq!(
                profile(&refreshed, engine, 5478, tmp.path(), "fixture.dll")?,
                refreshed
            );
        }
        Ok(())
    }
}
