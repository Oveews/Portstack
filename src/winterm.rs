use crate::{Stack, atomic, catalog, read_optional};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const EXE: &str = "WindowsTerminal.exe";

#[derive(Serialize, Deserialize)]
struct Active {
    version: String,
    installation: u64,
}
impl Active {
    fn folder(&self, stack: &Stack) -> Result<PathBuf> {
        catalog::numbers(&self.version)?;
        Ok(stack
            .root
            .join("packages/windows-terminal")
            .join(format!("{}-{:016x}", self.version, self.installation)))
    }
}

fn active(stack: &Stack) -> Result<Option<Active>> {
    read_optional(&stack.root.join("config/windows-terminal.json"))
}

pub(crate) fn executable(stack: &Stack) -> Result<Option<PathBuf>> {
    let Some(active) = active(stack)? else {
        return Ok(None);
    };
    let dir = active.folder(stack)?;
    ensure!(
        dir.join(EXE).is_file() && dir.join(".portable").is_file(),
        "Windows Terminal Portable is incomplete. Run portstack terminal install to repair it."
    );
    Ok(Some(dir.join(EXE)))
}

fn release(meta: &Value) -> Result<catalog::Release> {
    let version = meta["tag_name"]
        .as_str()
        .and_then(|s| s.strip_prefix('v'))
        .context("Missing Windows Terminal release version")?;
    catalog::numbers(version)?;
    ensure!(
        meta["prerelease"] == false && meta["draft"] == false,
        "Expected a stable Windows Terminal release"
    );
    let name = format!("Microsoft.WindowsTerminal_{version}_x64.zip");
    let asset = meta["assets"]
        .as_array()
        .context("Missing Windows Terminal assets")?
        .iter()
        .find(|a| a["name"] == name)
        .context("Missing portable Windows x64 ZIP")?;
    let url = format!("https://github.com/microsoft/terminal/releases/download/v{version}/{name}");
    ensure!(
        asset["browser_download_url"] == url,
        "Unexpected Windows Terminal archive URL"
    );
    let hash = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .context("Missing Windows Terminal asset SHA-256")?;
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid Windows Terminal SHA-256"
    );
    Ok(catalog::Release {
        version: version.into(),
        url,
        hash: hash.into(),
        folder: format!("terminal-{version}"),
    })
}

fn copy_settings(from: &Path, to: &Path) -> Result<()> {
    let info = fs::symlink_metadata(from)?;
    ensure!(
        info.file_attributes() & 0x400 == 0,
        "Linked Windows Terminal settings need manual migration: {}",
        from.display()
    );
    if info.is_dir() {
        fs::create_dir(to)?;
        for item in fs::read_dir(from)? {
            let item = item?;
            copy_settings(&item.path(), &to.join(item.file_name()))?;
        }
    } else {
        ensure!(info.is_file(), "Unexpected Windows Terminal settings entry");
        fs::copy(from, to)?;
    }
    Ok(())
}

pub fn command(stack: &Stack, args: &[&str]) -> Result<String> {
    let [action @ ("status" | "check" | "install" | "update")] = args else {
        bail!("Use terminal status|check|install|update")
    };
    let _guard = stack.named_lock("windows-terminal", true)?;
    let current = active(stack)?;
    let installed = current
        .as_ref()
        .map(|a| a.version.as_str())
        .unwrap_or("none");
    if *action == "status" {
        executable(stack)?;
        return Ok(format!(
            "Windows Terminal Portable installed version: {installed}"
        ));
    }
    ensure!(
        *action != "update" || current.is_some(),
        "Install Windows Terminal Portable first"
    );
    let meta = catalog::get("https://api.github.com/repos/microsoft/terminal/releases/latest")?;
    let latest = release(&serde_json::from_slice(&meta)?)?;
    if *action == "check" {
        return Ok(format!(
            "Windows Terminal Portable installed: {installed}. Latest stable: {}.",
            latest.version
        ));
    }
    let mut current_exe_guard = None;
    let mut settings = None;
    if let Some(previous) = &current {
        let dir = previous.folder(stack)?;
        let exe = dir.join(EXE);
        ensure!(
            catalog::numbers(&latest.version)? >= catalog::numbers(&previous.version)?,
            "Upstream version is older than the installed Windows Terminal"
        );
        if latest.version == previous.version && executable(stack).is_ok() {
            return Ok(format!("Windows Terminal Portable {installed} is current"));
        }
        if exe.exists() {
            current_exe_guard = Some(
                fs::OpenOptions::new()
                    .write(true)
                    .share_mode(0)
                    .open(exe)
                    .context("Close Windows Terminal Portable before updating it")?,
            );
        }
        if dir.join("settings").try_exists()? {
            settings = Some(dir.join("settings"));
        }
    }
    let parent = stack.root.join("packages/windows-terminal");
    fs::create_dir_all(&parent)?;
    let stage = tempfile::tempdir_in(&parent)?;
    catalog::unpack(&latest, stage.path())?;
    let payload = stage.path().join("payload");
    ensure!(
        payload.join(EXE).is_file(),
        "Missing WindowsTerminal.exe in x64 archive"
    );
    fs::write(payload.join(".portable"), [])?;
    if let Some(settings) = settings {
        copy_settings(&settings, &payload.join("settings"))?;
    }
    let next = Active {
        version: latest.version,
        installation: rand::random(),
    };
    fs::rename(payload, next.folder(stack)?)?;
    atomic(
        &stack.root.join("config/windows-terminal.json"),
        &serde_json::to_vec(&next)?,
    )?;
    drop(current_exe_guard);
    Ok(format!(
        "Installed Windows Terminal Portable {}",
        next.version
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_x64_asset_requires_matching_upstream_url_and_digest() {
        let url = "https://github.com/microsoft/terminal/releases/download/v1.2.3.4/Microsoft.WindowsTerminal_1.2.3.4_x64.zip";
        let mut meta = serde_json::json!({"tag_name":"v1.2.3.4","prerelease":false,"draft":false,
            "assets":[{"name":"Microsoft.WindowsTerminal_1.2.3.4_x64.zip","browser_download_url":url,"digest":format!("sha256:{}", "a".repeat(64))}]});
        assert!(release(&meta).is_ok());
        meta["assets"][0]["digest"] = Value::Null;
        assert!(release(&meta).is_err());
    }
}
