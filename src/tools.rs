use crate::{Stack, catalog};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use winreg::{
    RegKey, RegValue,
    enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ},
};
const COMMANDS: &[&str] = &[
    "portstack",
    "node",
    "npm",
    "npx",
    "python",
    "pip",
    "php",
    "composer",
    "psql",
    "pg_dump",
    "mysql",
    "mysqldump",
    "mariadb",
    "mariadb-dump",
    "nginx",
    "httpd",
];
const MARKER: &str = ".portstack-commands";
pub(crate) fn app_dir() -> Result<PathBuf> {
    Ok(env::current_exe()?
        .parent()
        .context("Missing executable directory")?
        .to_owned())
}
pub fn forward_shim() -> Result<Option<i32>> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("Missing executable directory")?;
    if dir.file_name() != Some(OsStr::new("commands")) || !dir.join(MARKER).is_file() {
        return Ok(None);
    }
    let name = exe
        .file_stem()
        .and_then(OsStr::to_str)
        .context("Invalid command")?
        .to_ascii_lowercase();
    ensure!(
        COMMANDS.contains(&name.as_str()),
        "Unknown Portstack command"
    );
    let mut c = Command::new(
        dir.parent()
            .context("Missing Portstack folder")?
            .join("portstack.exe"),
    );
    if name != "portstack" {
        c.args(["tool", &name]);
    }
    Ok(Some(
        c.args(env::args_os().skip(1)).status()?.code().unwrap_or(1),
    ))
}
fn prepare_shims(app: &Path) -> Result<PathBuf> {
    let dir = app.join("commands");
    fs::create_dir_all(&dir)?;
    if !dir.join(MARKER).exists() {
        ensure!(
            fs::read_dir(&dir)?.next().is_none(),
            "The commands directory already contains unrelated files"
        );
        fs::write(dir.join(MARKER), "Portstack executable forwarders\n")?;
    }
    let exe = app.join("portstack.exe");
    for name in COMMANDS {
        let target = dir.join(format!("{name}.exe"));
        if target.is_file() {
            continue;
        }
        if fs::hard_link(&exe, &target).is_err() {
            let mut f = tempfile::NamedTempFile::new_in(&dir)?;
            io::copy(&mut fs::File::open(&exe)?, &mut f)?;
            f.persist_noclobber(target)?;
        }
    }
    Ok(dir)
}
fn edit_path(old: &str, dir: &str, add: bool) -> String {
    let normal = |s: &str| {
        s.trim()
            .trim_matches('"')
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    };
    let key = normal(dir);
    let present = old.split(';').any(|s| normal(s) == key);
    if add && !present {
        if old.is_empty() {
            dir.to_owned()
        } else {
            format!("{old};{dir}")
        }
    } else if !add && present {
        old.split(';')
            .filter(|s| normal(s) != key)
            .collect::<Vec<_>>()
            .join(";")
    } else {
        old.into()
    }
}
pub fn path_action(action: &str) -> Result<String> {
    path_at(&app_dir()?, action)
}
pub(crate) fn path_at(app: &Path, action: &str) -> Result<String> {
    let reg = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        "Environment",
        if action == "status" {
            KEY_READ
        } else {
            KEY_READ | KEY_WRITE
        },
    )?;
    let (message, changed) = path_entry(&reg, app, action)?;
    if changed {
        notify_environment();
    }
    Ok(message)
}
fn path_entry(reg: &RegKey, app: &Path, action: &str) -> Result<(String, bool)> {
    change_path(reg, app, action, None)
}
pub(crate) fn relocate_path(old: &Path, new: &Path) -> Result<String> {
    let reg = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
    let (message, changed) = change_path(&reg, old, "move", Some(new))?;
    if changed {
        notify_environment();
    }
    Ok(message)
}
fn change_path(
    reg: &RegKey,
    app: &Path,
    action: &str,
    replacement: Option<&Path>,
) -> Result<(String, bool)> {
    let dir = app.join("commands");
    let raw = match reg.get_raw_value("Path") {
        Ok(x) => x,
        Err(e) if e.kind() == io::ErrorKind::NotFound => RegValue {
            bytes: vec![],
            vtype: REG_EXPAND_SZ,
        },
        Err(e) => return Err(e.into()),
    };
    ensure!(
        matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ),
        "User PATH has an unsupported registry type"
    );
    let words: Vec<_> = raw
        .bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&c| c != 0)
        .collect();
    let old = String::from_utf16(&words)?;
    let dir = dir.to_str().context("Unsupported path encoding")?;
    ensure!(
        !dir.contains(';'),
        "Windows PATH entries cannot contain semicolons"
    );
    if action == "status" {
        return Ok((
            if edit_path(&old, dir, false) != old {
                "added"
            } else {
                "absent"
            }
            .into(),
            false,
        ));
    }
    ensure!(
        matches!(action, "add" | "remove" | "move"),
        "Use path add, remove or status"
    );
    if action == "add" {
        prepare_shims(app)?;
    }
    let new = if let Some(replacement) = replacement {
        if edit_path(&old, dir, false) == old {
            return Ok(("The old installation had no user PATH entry.".into(), false));
        }
        let target = prepare_shims(replacement)?;
        let target = target.to_str().context("Unsupported path encoding")?;
        ensure!(
            !target.contains(';'),
            "Windows PATH entries cannot contain semicolons"
        );
        let mut seen = false;
        old.split(';')
            .filter_map(|s| {
                if !s.is_empty()
                    && (edit_path(s, dir, false).is_empty()
                        || edit_path(s, target, false).is_empty())
                {
                    if seen {
                        return None;
                    }
                    seen = true;
                    return Some(target);
                }
                Some(s)
            })
            .collect::<Vec<_>>()
            .join(";")
    } else {
        edit_path(&old, dir, action == "add")
    };
    if new != old {
        let bytes = new
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        reg.set_raw_value(
            "Path",
            &RegValue {
                bytes,
                vtype: raw.vtype,
            },
        )?;
    }
    if action == "move" {
        return Ok((
            "Repaired the portable command entry in user PATH.".into(),
            new != old,
        ));
    }
    Ok((
        format!(
            "{} {dir} {} your user PATH. Open a new terminal.",
            if action == "add" { "Added" } else { "Removed" },
            if action == "add" { "to" } else { "from" }
        ),
        new != old,
    ))
}
fn notify_environment() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let label: Vec<_> = "Environment\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            label.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            200,
            std::ptr::null_mut(),
        );
    }
}
impl Stack {
    pub fn environment(&self) -> Result<Vec<(&'static str, OsString)>> {
        let mut paths = vec![app_dir()?];
        let state = self.state()?;
        for id in catalog::IDS {
            if state.active.contains_key(id) {
                let p = self.package(id)?;
                paths.push(
                    p.join(catalog::executable(id))
                        .parent()
                        .unwrap()
                        .to_path_buf(),
                );
                if id == "python" {
                    paths.push(p.join("Scripts"));
                }
            }
        }
        let npm = self.root.join("data/npm");
        fs::create_dir_all(&npm)?;
        paths.push(npm.clone());
        paths.push(self.root.join("packages/composer"));
        paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
        Ok(vec![
            ("PATH", env::join_paths(paths)?),
            ("PORTSTACK_ROOT", self.root.clone().into_os_string()),
            ("NPM_CONFIG_PREFIX", npm.into_os_string()),
            (
                "COMPOSER_HOME",
                self.root.join("data/composer").into_os_string(),
            ),
            (
                "COMPOSER_CACHE_DIR",
                self.root.join("data/composer-cache").into_os_string(),
            ),
            (
                "NPM_CONFIG_CACHE",
                self.root.join("data/npm-cache").into_os_string(),
            ),
            (
                "PIP_CACHE_DIR",
                self.root.join("data/pip-cache").into_os_string(),
            ),
            (
                "PYTHONUSERBASE",
                self.root.join("data/python-user").into_os_string(),
            ),
            ("PROMPT", "(portstack) $P$G".into()),
        ])
    }
    pub fn run_tool(&self, name: &str, args: impl IntoIterator<Item = OsString>) -> Result<i32> {
        let (id, program) = match name {
            "node" | "npm" | "npx" => ("node", "node.exe"),
            "python" | "pip" => ("python", "python.exe"),
            "php" | "composer" => ("php", "php.exe"),
            "psql" => ("postgres", "bin/psql.exe"),
            "pg_dump" => ("postgres", "bin/pg_dump.exe"),
            "mysql" => ("mysql", "bin/mysql.exe"),
            "mysqldump" => ("mysql", "bin/mysqldump.exe"),
            "mariadb" => ("mariadb", "bin/mariadb.exe"),
            "mariadb-dump" => ("mariadb", "bin/mariadb-dump.exe"),
            "nginx" => ("nginx", "nginx.exe"),
            "httpd" => ("apache", "bin/httpd.exe"),
            _ => bail!("Unknown portable command {name}"),
        };
        let pkg = self.package(id)?;
        let mut c = Command::new(pkg.join(program));
        if name == "composer" {
            let phar = self.root.join("packages/composer/composer.phar");
            ensure!(phar.is_file(), "Install Composer first");
            c.arg(phar);
        }
        if matches!(name, "npm" | "npx") {
            c.arg(pkg.join(format!("node_modules/npm/bin/{name}-cli.js")));
        }
        if name == "pip" {
            c.args(["-m", "pip"]);
        }
        Ok(c.envs(self.environment()?)
            .args(args)
            .status()?
            .code()
            .unwrap_or(1))
    }
    pub fn shell(&self, new_window: bool) -> Result<()> {
        self.launch_shell(
            &self.root.join("www"),
            self.environment()?,
            None,
            new_window,
        )
    }
    pub(crate) fn launch_shell(
        &self,
        directory: &Path,
        environment: Vec<(&'static str, OsString)>,
        project: Option<&str>,
        new_window: bool,
    ) -> Result<()> {
        use std::os::windows::process::CommandExt;
        if new_window {
            let _guard = self.named_lock("windows-terminal", true)?;
            let portable = crate::winterm::executable(self)?;
            let system = env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join("Microsoft/WindowsApps/wt.exe"))
                .filter(|p| p.exists());
            if let Some(host) = portable.as_ref().or(system.as_ref()) {
                let mut launch = Command::new(host);
                launch
                    .args([
                        "-w",
                        "new",
                        "new-tab",
                        "--title",
                        project.unwrap_or("Portstack"),
                        "-d",
                    ])
                    .arg(directory)
                    .arg(app_dir()?.join("portstack.exe"))
                    .arg("shell-at")
                    .arg(&self.root);
                if let Some(name) = project {
                    launch.arg(name);
                }
                launch
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                match launch.spawn() {
                    Ok(_) => return Ok(()),
                    Err(e) if portable.is_some() => {
                        return Err(e).context("Unable to open Windows Terminal Portable");
                    }
                    Err(_) => {}
                }
            }
        }
        let mut c = Command::new(catalog::sys("cmd.exe"));
        c.args(["/D", "/K"])
            .current_dir(directory)
            .envs(environment);
        if new_window {
            let child = c.creation_flags(0x10).spawn()?;
            self.record_terminal(child.id())?;
        } else {
            let mut child = c.spawn()?;
            self.record_terminal(child.id())?;
            child.wait()?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_round_trip_in_an_isolated_key() -> Result<()> {
        let key = format!(r"Software\Portstack-QA-{}", std::process::id());
        let hk = RegKey::predef(HKEY_CURRENT_USER);
        let (reg, _) = hk.create_subkey(&key)?;
        let original = r"%OTHER_TOOLS%\bin;C:\User Tools;";
        let bytes = original
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let initial = RegValue {
            bytes,
            vtype: REG_EXPAND_SZ,
        };
        reg.set_raw_value("Path", &initial)?;
        let app = tempfile::tempdir()?;
        fs::write(app.path().join("portstack.exe"), b"test image")?;
        assert!(path_entry(&reg, app.path(), "add")?.1);
        assert!(!path_entry(&reg, app.path(), "add")?.1);
        assert!(app.path().join("commands/npx.exe").is_file());
        assert_eq!(path_entry(&reg, app.path(), "status")?.0, "added");
        let moved = tempfile::tempdir()?;
        fs::write(moved.path().join("portstack.exe"), b"moved image")?;
        assert!(change_path(&reg, app.path(), "move", Some(moved.path()))?.1);
        assert_eq!(path_entry(&reg, app.path(), "status")?.0, "absent");
        assert_eq!(path_entry(&reg, moved.path(), "status")?.0, "added");
        assert!(moved.path().join("commands/composer.exe").is_file());
        assert!(!change_path(&reg, app.path(), "move", Some(moved.path()))?.1);
        assert!(path_entry(&reg, moved.path(), "remove")?.1);
        let restored = reg.get_raw_value("Path")?;
        assert_eq!(restored.bytes, initial.bytes);
        assert_eq!(restored.vtype, initial.vtype);
        drop(reg);
        hk.delete_subkey(key)?;
        Ok(())
    }
    #[test]
    fn path_edits_preserve_other_values() {
        let p = r"G:\Portstack\commands";
        let old = r"%USERPROFILE%\bin;C:\A B";
        let new = edit_path(old, p, true);
        assert_eq!(edit_path(&new, p, true), new);
        assert_eq!(edit_path(&new, r"g:/portstack/commands/", false), old);
        assert_eq!(edit_path("", p, true), p);
    }
}
pub fn open_url(url: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let op: Vec<_> = "open\0".encode_utf16().collect();
    let url: Vec<_> = url.encode_utf16().chain(Some(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    };
    ensure!(
        (result as usize) > 32,
        "Windows could not open the default browser"
    );
    Ok(())
}
