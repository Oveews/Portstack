use crate::operation;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::time::Duration;
use std::{
    fs::File,
    io::{self, Cursor, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use zip::ZipArchive;

pub const IDS: [&str; 8] = [
    "node", "python", "php", "mariadb", "postgres", "mysql", "apache", "nginx",
];
pub fn validate(id: &str) -> Result<()> {
    ensure!(IDS.contains(&id), "Unknown package {id}");
    Ok(())
}
pub fn port(id: &str) -> Option<u16> {
    match id {
        "mariadb" => Some(3307),
        "mysql" => Some(3306),
        "postgres" => Some(5432),
        "apache" => Some(8081),
        "nginx" => Some(8080),
        "php" => Some(8000),
        _ => None,
    }
}
pub fn executable(id: &str) -> &'static str {
    match id {
        "node" => "node.exe",
        "python" => "python.exe",
        "php" => "php.exe",
        "mariadb" => "bin/mariadbd.exe",
        "postgres" => "bin/postgres.exe",
        "mysql" => "bin/mysqld.exe",
        "apache" => "bin/httpd.exe",
        "nginx" => "nginx.exe",
        _ => unreachable!(),
    }
}
pub fn sys(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
        .join("System32")
        .join(name)
}
fn curl() -> Command {
    let mut c = Command::new(sys("curl.exe"));
    c.creation_flags(0x08000000).args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "20",
        "--retry",
        "2",
        "--user-agent",
        "Portstack/0.1",
    ]);
    c
}
pub(crate) fn get(url: &str) -> Result<Vec<u8>> {
    let out = operation::output(
        curl().args(["--max-time", "45", url]),
        Duration::from_secs(150),
        16 << 20,
    )?;
    ensure!(
        out.status.success(),
        "Fetching {url}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(out.stdout)
}
fn json(url: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&get(url)?)?)
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .with_context(|| format!("Missing release field {k}"))
}
pub fn numbers(ver: &str) -> Result<Vec<u32>> {
    ensure!(!ver.is_empty() && ver.len() < 64, "Invalid version");
    ver.split(['.', '-'])
        .map(|p| {
            ensure!(
                !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()),
                "Invalid version {ver}"
            );
            Ok(p.parse()?)
        })
        .collect()
}
#[derive(Debug, Serialize)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub hash: String,
    pub folder: String,
}
fn scoop(id: &str) -> Result<Release> {
    let slug = if id == "postgres" { "postgresql" } else { id };
    scoop_at(id, slug, "master")
}
fn scoop_at(id: &str, slug: &str, reference: &str) -> Result<Release> {
    let v = json(&format!(
        "https://raw.githubusercontent.com/ScoopInstaller/Main/{reference}/bucket/{slug}.json"
    ))?;
    let arch = &v["architecture"]["64bit"];
    let url = arch["url"]
        .as_str()
        .or(v["url"].as_str())
        .context("Missing x64 ZIP")?;
    let apache_url;
    let url = if id == "apache" && url.starts_with("https://fossies.org/windows/www/") {
        let file = url
            .rsplit('/')
            .next()
            .context("Missing Apache archive name")?;
        let vs = file
            .strip_suffix(".zip")
            .and_then(|s| s.rsplit('-').next())
            .context("Unknown Apache toolset")?;
        ensure!(
            vs.starts_with("VS") && vs[2..].bytes().all(|b| b.is_ascii_digit()),
            "Invalid Apache toolset"
        );
        apache_url = format!("https://www.apachelounge.com/download/{vs}/binaries/{file}");
        &apache_url
    } else {
        url
    };
    let hash = arch["hash"]
        .as_str()
        .or(v["hash"].as_str())
        .context("Missing checksum")?;
    let folder = arch["extract_dir"]
        .as_str()
        .or(v["extract_dir"].as_str())
        .unwrap_or("");
    ensure!(
        url.starts_with("https://") && url.ends_with(".zip"),
        "Unsupported package format for {id}"
    );
    Ok(Release {
        version: field(&v, "version")?.into(),
        url: url.into(),
        hash: hash.into(),
        folder: folder.into(),
    })
}
fn node() -> Result<Release> {
    let v = json("https://nodejs.org/dist/index.json")?;
    let rec = v
        .as_array()
        .context("Invalid Node index")?
        .iter()
        .find(|r| {
            r["lts"].is_string()
                && !r["version"].as_str().unwrap_or("").contains('-')
                && r["files"]
                    .as_array()
                    .is_some_and(|f| f.iter().any(|e| e == "win-x64-zip"))
        })
        .context("No x64 LTS build")?;
    let tag = field(rec, "version")?;
    let version = tag.strip_prefix('v').context("Invalid Node tag")?;
    node_release(version)
}
fn node_release(version: &str) -> Result<Release> {
    numbers(version)?;
    let tag = format!("v{version}");
    let base = format!("https://nodejs.org/dist/{tag}");
    let folder = format!("node-{tag}-win-x64");
    let file = format!("{folder}.zip");
    let sums = String::from_utf8(get(&format!("{base}/SHASUMS256.txt"))?)?;
    let hash = sums
        .lines()
        .find_map(|line| {
            let mut cols = line.split_whitespace();
            let h = cols.next()?;
            (cols.next()? == file).then_some(h)
        })
        .context("Missing Node ZIP checksum")?;
    Ok(Release {
        version: version.into(),
        url: format!("{base}/{file}"),
        hash: hash.into(),
        folder,
    })
}
fn python() -> Result<Release> {
    let v = json("https://api.nuget.org/v3-flatcontainer/python/index.json")?;
    let version = v["versions"]
        .as_array()
        .context("Invalid CPython index")?
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.contains('-'))
        .filter_map(|s| Some((numbers(s).ok()?, s)))
        .max()
        .context("No stable Python")?
        .1;
    python_release(version)
}
fn python_release(version: &str) -> Result<Release> {
    use base64::Engine;
    let xml = String::from_utf8(get(&format!(
        "https://www.nuget.org/api/v2/Packages(Id='python',Version='{version}')"
    ))?)?;
    let encoded = xml
        .split_once("<d:PackageHash>")
        .and_then(|(_, r)| r.split_once("</d:PackageHash>"))
        .context("Missing NuGet SHA512")?
        .0;
    ensure!(xml.contains(">SHA512<"), "Unsupported NuGet hash");
    let hash = base64::engine::general_purpose::STANDARD
        .decode(encoded)?
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Release {
        version: version.into(),
        url: format!(
            "https://api.nuget.org/v3-flatcontainer/python/{version}/python.{version}.nupkg"
        ),
        hash,
        folder: "tools".into(),
    })
}
fn mysql() -> Result<Release> {
    let mut z = ZipArchive::new(Cursor::new(get(
        "https://community.chocolatey.org/api/v2/package/mysql",
    )?))?;
    let mut script = String::new();
    z.by_name("tools/chocolateyInstall.ps1")?
        .take(131072)
        .read_to_string(&mut script)?;
    let literal = |key: &str| -> Result<&str> {
        script
            .lines()
            .find_map(|line| {
                let (k, val) = line.trim().split_once('=')?;
                if k.trim() != key {
                    return None;
                }
                val.trim()
                    .strip_suffix(';')
                    .unwrap_or(val.trim())
                    .trim()
                    .strip_prefix('\'')?
                    .strip_suffix('\'')
            })
            .ok_or_else(|| anyhow!("Missing literal {key} in MySQL catalog"))
    };
    let url = literal("$url")?;
    ensure!(
        url.starts_with("https://cdn.mysql.com/Downloads/MySQL-")
            && literal("$checksumType")? == "sha256",
        "Unsupported MySQL release"
    );
    let folder = url
        .rsplit('/')
        .next()
        .unwrap_or("")
        .strip_suffix(".zip")
        .context("Missing MySQL ZIP")?;
    let version = folder
        .strip_prefix("mysql-")
        .and_then(|s| s.strip_suffix("-winx64"))
        .context("Expected MySQL x64 ZIP")?;
    Ok(Release {
        version: version.into(),
        folder: folder.into(),
        url: url.into(),
        hash: literal("$checksum")?.into(),
    })
}
pub(crate) fn pinned(id: &str, version: &str) -> Result<Release> {
    numbers(version)?;
    match id {
        "node" => node_release(version),
        "python" => python_release(version),
        "php" => {
            let current = scoop("php")?;
            if current.version == version {
                return Ok(current);
            }
            let matches = json(&format!(
                "https://api.github.com/search/commits?q=repo:ScoopInstaller/Main+php%3A+{version}&per_page=15"
            ))?;
            for item in matches["items"]
                .as_array()
                .context("Missing Scoop version history")?
            {
                let sha = field(item, "sha")?;
                if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let r = scoop_at("php", "php", sha)?;
                if r.version == version {
                    return Ok(r);
                }
            }
            bail!("No verified PHP archive found for {version}")
        }
        _ => bail!("Use a Node, Python or PHP runtime pin"),
    }
}
pub fn latest(id: &str) -> Result<Release> {
    validate(id)?;
    let r = match id {
        "node" => node()?,
        "python" => python()?,
        "mysql" => mysql()?,
        _ => scoop(id)?,
    };
    numbers(&r.version)?;
    ensure!(
        (r.hash.len() == 64 || r.hash.len() == 128)
            && r.hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid release digest for {id}"
    );
    Ok(r)
}
pub fn unpack(r: &Release, stage: &Path) -> Result<()> {
    let archive = stage.join("archive.zip");
    let out = operation::output(
        curl()
            .args(["--max-time", "1800", "--output"])
            .arg(&archive)
            .arg(&r.url),
        Duration::from_secs(1800),
        1 << 20,
    )?;
    ensure!(
        out.status.success(),
        "Download failed for {}: {}",
        r.url,
        String::from_utf8_lossy(&out.stderr)
    );
    let mut f = File::open(&archive)?;
    let hash = if r.hash.len() == 64 {
        let mut h = Sha256::new();
        copy_checked(&mut f, &mut h)?;
        format!("{:x}", h.finalize())
    } else {
        let mut h = Sha512::new();
        copy_checked(&mut f, &mut h)?;
        format!("{:x}", h.finalize())
    };
    ensure!(
        hash.eq_ignore_ascii_case(&r.hash),
        "Checksum mismatch for {}",
        r.url
    );
    let root = stage.join("payload");
    std::fs::create_dir(&root)?;
    let mut zip = ZipArchive::new(File::open(&archive)?)?;
    for i in 0..zip.len() {
        operation::check_cancelled()?;
        let mut e = zip.by_index(i)?;
        let name = e.enclosed_name().context("Unsafe archive path")?;
        let rel = if r.folder.is_empty() {
            name.as_path()
        } else {
            match name.strip_prefix(&r.folder) {
                Ok(p) => p,
                Err(_) => continue,
            }
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        for c in rel.components() {
            let std::path::Component::Normal(p) = c else {
                bail!("Invalid archive path")
            };
            ensure!(!p.to_string_lossy().contains(':'), "Invalid file name");
        }
        ensure!(!e.is_symlink(), "Archive contains a symbolic link");
        let target = root.join(rel);
        if e.is_dir() {
            std::fs::create_dir_all(target)?
        } else {
            std::fs::create_dir_all(target.parent().unwrap())?;
            copy_checked(&mut e, &mut File::create_new(target)?)?;
        }
    }
    Ok(())
}
fn copy_checked(reader: &mut impl Read, writer: &mut impl io::Write) -> Result<()> {
    let mut buffer = [0u8; 32768];
    loop {
        operation::check_cancelled()?;
        let length = reader.read(&mut buffer)?;
        if length == 0 {
            return Ok(());
        }
        writer.write_all(&buffer[..length])?;
    }
}
