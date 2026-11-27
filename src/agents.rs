use crate::Stack;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const SKILLS: [(&str, &str); 3] = [
    (
        "portstack-projects",
        include_str!("../skills/portstack-projects/SKILL.md"),
    ),
    (
        "portstack-services",
        include_str!("../skills/portstack-services/SKILL.md"),
    ),
    (
        "portstack-databases",
        include_str!("../skills/portstack-databases/SKILL.md"),
    ),
];

fn powershell() -> Result<Command> {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 1024];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(
        n > 0 && n < buf.len(),
        "Windows system directory unavailable"
    );
    let path =
        PathBuf::from(String::from_utf16(&buf[..n])?).join("WindowsPowerShell/v1.0/powershell.exe");
    let mut cmd = Command::new(path);
    cmd.creation_flags(0x08000000)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive"]);
    Ok(cmd)
}

fn codex() -> Result<Command> {
    let path = env::var_os("PATH").unwrap_or_default();
    let from_path = env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("codex.exe"))
        .find(|exe| exe.is_file());
    let exe = if let Some(exe) = from_path {
        exe
    } else {
        let output = crate::operation::output(powershell()?.args(["-Command",
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); (Get-AppxPackage -Name OpenAI.Codex | Select-Object -First 1).InstallLocation"
        ]), Duration::from_secs(20), 64 * 1024)?;
        let location = String::from_utf8(output.stdout)?;
        ensure!(
            !location.trim().is_empty(),
            "Codex CLI was not found. Install Codex or copy the configuration into your MCP client."
        );
        let path = PathBuf::from(location.trim()).join("app/resources/codex.exe");
        ensure!(
            path.is_file(),
            "Cannot find the Codex executable at {}",
            path.display()
        );
        path
    };
    let mut cmd = Command::new(exe);
    cmd.creation_flags(0x08000000);
    Ok(cmd)
}

// Each request waits for its own response before sending the next one. Drop also
// reaps the probe on handshake errors, an early exit or a timeout.
struct Client {
    child: Child,
    replies: mpsc::Receiver<String>,
}
impl Client {
    fn open(cmd: &mut Command) -> Result<Self> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().context("Missing response stream")?;
        let (tx, replies) = mpsc::sync_channel(16);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, replies })
    }
    fn send(&mut self, msg: Value) -> Result<()> {
        let stdin = self.child.stdin.as_mut().context("Connection closed")?;
        serde_json::to_writer(&mut *stdin, &msg)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }
    fn request(&mut self, msg: Value) -> Result<Value> {
        let id = msg["id"].clone();
        self.send(msg)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let line = self
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .context("Client setup timed out or the process closed")?;
            let response: Value = serde_json::from_str(&line)?;
            if response.get("id") != Some(&id) {
                continue;
            }
            if let Some(error) = response.get("error") {
                bail!(
                    "{}",
                    error["message"].as_str().unwrap_or("Client request failed")
                )
            }
            return response
                .get("result")
                .cloned()
                .context("Missing response result");
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        // Allow a normal protocol shutdown before terminating an unresponsive client.
        for _ in 0..30 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn test(exe: &Path, stack: &Stack) -> Result<String> {
    let mut cmd = Command::new(exe);
    cmd.arg("mcp")
        .env("PORTSTACK_ROOT", &stack.root)
        .creation_flags(0x08000000);
    let mut c = Client::open(&mut cmd)?;
    let init = c.request(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"portstack-desktop","version":env!("CARGO_PKG_VERSION")}}}))?;
    ensure!(
        init["serverInfo"]["name"] == "portstack",
        "Unexpected MCP server identity"
    );
    c.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
    let tools = c.request(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}))?;
    let tools = tools["tools"].as_array().context("Missing MCP tools")?;
    ensure!(
        tools.iter().any(|t| t["name"] == "stack_status"),
        "Missing stack_status tool"
    );
    let result = c.request(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"stack_status","arguments":{}}}))?;
    let status: Value = serde_json::from_str(
        result["content"][0]["text"]
            .as_str()
            .context("Missing stack status")?,
    )?;
    ensure!(
        status["root"] == json!(stack.root),
        "The server opened a different workspace"
    );
    Ok(format!(
        "Portstack {} answered over stdio with {} tools. Workspace: {}",
        init["serverInfo"]["version"].as_str().unwrap_or("?"),
        tools.len(),
        stack.root.display()
    ))
}

fn skill_dir() -> Result<PathBuf> {
    let base = env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".codex")))
        .context("Missing Codex home directory")?;
    ensure!(base.is_absolute(), "Codex home must be absolute");
    Ok(base.join("skills"))
}
fn previous_skill(name: &str, text: &str) -> bool {
    use sha2::{Digest, Sha256};
    let digest = format!(
        "{:x}",
        Sha256::digest(text.replace("\r\n", "\n").as_bytes())
    );
    matches!(
        (name, digest.as_str()),
        (
            "portstack-services",
            "16e9143ea5e0b1c7ad3dd18077226ea3178dda91cd5c3b777c336204647b5fd5"
        ) | (
            "portstack-databases",
            "d012fc7bd7116c543a90a3003b5525b066cdc8c05ed418fb76d2a1b527ca18f7"
                | "8b304d86aa824c0bb69e76073edf374974d97f0077bdf9c8479a9899deb6ab02"
        )
    )
}
fn skills_to_install() -> Result<Vec<(PathBuf, &'static str)>> {
    let dir = skill_dir()?;
    let mut missing = Vec::new();
    for (name, body) in SKILLS {
        let file = dir.join(name).join("SKILL.md");
        match fs::read_to_string(&file) {
            Ok(old) if old.replace("\r\n", "\n") == body.replace("\r\n", "\n") => {}
            Ok(old) if previous_skill(name, &old) => missing.push((file, body)),
            Ok(_) => bail!(
                "Existing skill differs at {}. Move or rename it before registration.",
                file.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push((file, body)),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(missing)
}

pub(crate) fn registration() -> Result<Option<Value>> {
    let output = crate::operation::output(
        codex()?.args(["mcp", "get", "portstack", "--json"]),
        Duration::from_secs(20),
        1024 * 1024,
    )?;
    if output.status.success() {
        return Ok(Some(serde_json::from_slice(&output.stdout)?));
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("No MCP server named") {
        return Ok(None);
    }
    bail!(
        "Codex could not read the Portstack registration: {}",
        error.trim()
    )
}
fn portstack_args(v: &Value) -> bool {
    v == &json!(["mcp"]) || v == &json!(["mcp", "--read-only"])
}
fn matches_registration(entry: &Value, exe: &Path, stack: &Stack) -> bool {
    let transport = &entry["transport"];
    let same = |a: Option<&str>, b: &Path| {
        a.is_some_and(|s| {
            let p = Path::new(s);
            p == b || matches!((p.canonicalize(),b.canonicalize()),(Ok(a),Ok(b)) if a == b)
        })
    };
    let root = transport["env"]["PORTSTACK_ROOT"]
        .as_str()
        .or_else(|| exe.parent()?.to_str());
    entry["enabled"] == true
        && same(transport["command"].as_str(), exe)
        && portstack_args(&transport["args"])
        && same(root, &stack.root)
}

fn register(exe: &Path, stack: &Stack, readonly: bool) -> Result<String> {
    let skills = skills_to_install()?;
    let current = registration()?;
    if let Some(entry) = &current {
        let transport = &entry["transport"];
        let file = transport["command"]
            .as_str()
            .and_then(|s| Path::new(s).file_name());
        ensure!(
            file.is_some_and(|s| s.eq_ignore_ascii_case("portstack.exe"))
                && portstack_args(&transport["args"]),
            "Another server is registered as portstack. Resolve that name in Codex settings first."
        );
    }
    test(exe, stack)?;
    let mut edits = Vec::new();
    for (field, value) in [
        ("command", json!(exe)),
        (
            "args",
            if readonly {
                json!(["mcp", "--read-only"])
            } else {
                json!(["mcp"])
            },
        ),
        ("env.PORTSTACK_ROOT", json!(stack.root)),
        ("enabled", json!(true)),
    ] {
        edits.push(json!({"keyPath":format!("mcp_servers.portstack.{field}"),"value":value,"mergeStrategy":"replace"}));
    }
    if current
        .as_ref()
        .is_none_or(|v| v["tool_timeout_sec"].is_null())
    {
        edits.push(json!({"keyPath":"mcp_servers.portstack.tool_timeout_sec","value":3600,"mergeStrategy":"replace"}));
    }
    write_edits(edits)?;
    for (path, body) in skills {
        fs::create_dir_all(path.parent().context("Missing skill directory")?)?;
        let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        f.write_all(body.as_bytes())?;
        if path.is_file() {
            let name = path
                .parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .unwrap_or("");
            ensure!(
                previous_skill(name, &fs::read_to_string(&path)?),
                "Existing skill was edited during setup"
            );
            f.persist(&path)?;
        } else {
            f.persist_noclobber(&path)?;
        }
    }
    let saved = registration()?.context("Codex did not save the server")?;
    ensure!(
        matches_registration(&saved, exe, stack),
        "Codex settings override this registration"
    );
    Ok("Registered this installation in Codex and installed the bundled skills. Open a new chat to use Portstack.".into())
}

pub(crate) fn relocate_registration(
    previous_app: &Path,
    previous_workspace: &Path,
    current_app: &Path,
    stack: &Stack,
) -> Result<String> {
    let Some(entry) = registration()? else {
        return Ok("No Codex registration.".into());
    };
    let t = &entry["transport"];
    let old = previous_app.join("portstack.exe");
    let oldroot = t["env"]["PORTSTACK_ROOT"]
        .as_str()
        .map(Path::new)
        .unwrap_or(previous_app);
    if !portstack_args(&t["args"])
        || t["command"].as_str().map(Path::new) != Some(&old)
        || oldroot != previous_workspace
    {
        return Ok(
            "Codex registration belongs to a different installation or is already current.".into(),
        );
    }
    let edits=[("command",json!(current_app.join("portstack.exe"))),("env.PORTSTACK_ROOT",json!(stack.root))].into_iter().map(|(key,v)|json!({"keyPath":format!("mcp_servers.portstack.{key}"),"value":v,"mergeStrategy":"replace"})).collect();
    write_edits(edits)?;
    Ok("Repaired Codex registration.".into())
}
fn write_edits(edits: Vec<Value>) -> Result<()> {
    let mut cmd = codex()?;
    cmd.args(["app-server", "--listen", "stdio://"]);
    let mut c = Client::open(&mut cmd)?;
    c.request(json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"portstack","version":env!("CARGO_PKG_VERSION")},"capabilities":{}}}))?;
    c.send(json!({"method":"initialized","params":{}}))?;
    c.request(json!({"id":2,"method":"config/batchWrite","params":{"edits":edits,"reloadUserConfig":true}}))?;
    Ok(())
}
fn permissions(action: &str, app: &Path, stack: &Stack) -> Result<String> {
    let mut roots = vec![app.to_path_buf()];
    if !stack.root.starts_with(app) {
        if app.starts_with(&stack.root) {
            roots.clear()
        }
        roots.push(stack.root.clone());
    }
    let encoded = STANDARD.encode(
        include_str!("../assets/permissions.ps1")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let mut messages = Vec::new();
    for root in roots {
        let out = crate::operation::output(
            powershell()?
                .env("PORTSTACK_ACL_TARGET", &root)
                .env("PORTSTACK_ACL_ACTION", action)
                .args(["-OutputFormat", "Text", "-EncodedCommand", &encoded]),
            Duration::from_secs(3600),
            1024 * 1024,
        )?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        messages.push(String::from_utf8(out.stdout)?.trim().to_string());
    }
    Ok(messages.join("\n"))
}
pub fn command(stack: &Stack, action: &str) -> Result<String> {
    let path = env::current_exe()?;
    let app = path.parent().context("Missing installation directory")?;
    let exe = app.join("portstack.exe");
    match action {
        "json" => Ok(serde_json::to_string_pretty(
            &json!({"mcpServers":{"portstack":{"command":exe,"args":["mcp"],"env":{"PORTSTACK_ROOT":stack.root}}}}),
        )?),
        "toml" => Ok(format!(
            "[mcp_servers.portstack]\ncommand = {}\nargs = [\"mcp\"]\ntool_timeout_sec = 3600\n\n[mcp_servers.portstack.env]\nPORTSTACK_ROOT = {}",
            json!(exe),
            json!(stack.root)
        )),
        "skills" => Ok(app.join("skills").display().to_string()),
        "test" => test(&exe, stack),
        "status" => {
            let message = match registration()? {
                Some(e)
                    if matches_registration(&e, &exe, stack)
                        && e["transport"]["args"] == json!(["mcp", "--read-only"]) =>
                {
                    "Codex is registered in read-only mode."
                }
                Some(e) if matches_registration(&e, &exe, stack) => {
                    "Codex is registered to this installation."
                }
                Some(_) => {
                    "Codex has a disabled or different Portstack registration. Register to use this installation."
                }
                None => "Portstack is not registered in Codex.",
            };
            let skills = match skills_to_install() {
                Ok(missing) => format!("{} of 3 bundled skills installed.", 3 - missing.len()),
                Err(e) => e.to_string(),
            };
            Ok(format!("{message} {skills}"))
        }
        "register" => register(&exe, stack, false),
        "register-readonly" => register(&exe, stack, true),
        "permissions" | "protect" | "restore" => permissions(action, app, stack),
        _ => {
            bail!("Use status, test, register, json, toml, skills, permissions, protect or restore")
        }
    }
}
