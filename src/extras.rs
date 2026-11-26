use crate::{Stack, atomic, catalog, operation};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::os::windows::process::CommandExt;
use std::{
    env, fs,
    process::{Command, Stdio},
    time::Duration,
};
pub fn command(s: &Stack, args: &[&str]) -> Result<String> {
    match args {
        ["composer", "install"] => {
            let _g = s.named_lock("composer", true)?;
            if s.package("php").is_err() {
                s.install("php", false)?;
            }
            let meta: Value =
                serde_json::from_slice(&catalog::get("https://getcomposer.org/versions")?)?;
            let v = meta["stable"][0]["version"]
                .as_str()
                .context("Missing Composer release")?;
            catalog::numbers(v)?;
            let url = format!("https://getcomposer.org/download/{v}/composer.phar");
            let sum = String::from_utf8(catalog::get(&format!("{url}.sha256sum"))?)?;
            let data = catalog::get(&url)?;
            ensure!(
                sum.split_whitespace().next() == Some(&format!("{:x}", Sha256::digest(&data))),
                "Composer checksum mismatch"
            );
            let dir = s.root.join("packages/composer");
            fs::create_dir_all(&dir)?;
            atomic(&dir.join("composer.phar"), &data)?;
            atomic(
                &dir.join("composer.cmd"),
                b"@echo off\r\nphp \"%~dp0composer.phar\" %*\r\n",
            )?;
            Ok(format!("Installed Composer {v}"))
        }
        ["composer", "status"] => {
            let f = s.root.join("packages/composer/composer.phar");
            if !f.is_file() {
                return Ok("Composer is available to install.".into());
            }
            let result = operation::output(
                Command::new(s.package("php")?.join("php.exe"))
                    .arg(f)
                    .args(["--no-ansi", "--version"])
                    .envs(s.environment()?),
                Duration::from_secs(20),
                65536,
            )?;
            ensure!(result.status.success(), "Composer failed to start");
            Ok(String::from_utf8_lossy(&result.stdout).trim().into())
        }
        ["update", act @ ("check" | "apply" | "rollback")] => {
            let app = env::current_exe()?
                .parent()
                .context("Missing installation")?
                .to_owned();
            let temp = tempfile::tempdir()?;
            let script = temp.path().join("update.ps1");
            fs::write(&script, include_str!("../assets/update.ps1"))?;
            let result = operation::output(
                Command::new(catalog::sys("WindowsPowerShell/v1.0/powershell.exe"))
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                    ])
                    .arg(script)
                    .arg("-Action")
                    .arg(act)
                    .arg("-App")
                    .arg(&app)
                    .arg("-Current")
                    .arg(env!("CARGO_PKG_VERSION"))
                    .arg("-Signer")
                    .arg(format!(
                        "{:x}",
                        Sha256::digest(include_bytes!("../assets/release-signer.cer"))
                    )),
                Duration::from_secs(600),
                1024 * 1024,
            )?;
            ensure!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr).trim()
            );
            let message = String::from_utf8_lossy(&result.stdout);
            if message.trim() == "STAGED" {
                let script = app.join(".portstack-updates/worker.ps1");
                Command::new(catalog::sys("WindowsPowerShell/v1.0/powershell.exe"))
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                    ])
                    .arg(script)
                    .args(["-Action", "commit", "-App"])
                    .arg(app)
                    .creation_flags(0x08000000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                Ok("Update staged. Close Portstack and disconnect its MCP clients to finish. See Updates and tools for the result.".into())
            } else {
                Ok(message.trim().into())
            }
        }
        _ => bail!("Use composer install|status or app check|apply|rollback"),
    }
}
