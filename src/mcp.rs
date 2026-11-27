use crate::operation::{Cancel, with_cancel};
use crate::{Stack, catalog::IDS};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
const TOOLS: [(&str, &str); 18] = [
    ("list_projects", "List imported project profiles."),
    (
        "project_status",
        "Show a project profile, pins, service health, and last failure.",
    ),
    (
        "preview_project",
        "Preview commands, missing runtimes and required services. Returns the profile digest for start_project.",
    ),
    (
        "start_project",
        "Start a trusted project after reviewing its preview and supplying its profile digest.",
    ),
    (
        "stop_project",
        "Stop project processes and its gateway, keeping shared services running.",
    ),
    ("project_log", "Read the last 16 KiB of project output."),
    ("restart_service", "Restart one managed local service."),
    (
        "list_sites",
        "List project folders, document roots and .localhost hostnames.",
    ),
    (
        "stack_status",
        "Show package versions, service states, local ports and portable root.",
    ),
    (
        "check_update",
        "Check the published release for one package.",
    ),
    (
        "install_package",
        "Download, verify and activate one portable package.",
    ),
    (
        "update_package",
        "Update an installed package. Running services must first be stopped.",
    ),
    (
        "start_service",
        "Start a local service. First database start initializes its cluster.",
    ),
    (
        "stop_service",
        "Stop the service owned by this portable stack.",
    ),
    (
        "service_log",
        "Read up to 16 KiB of the latest service log.",
    ),
    (
        "db_list",
        "List databases on a running local database engine.",
    ),
    (
        "db_create",
        "Create an empty database on a running local database engine.",
    ),
    (
        "db_backup",
        "Create a verified database backup in the configured backup directory.",
    ),
];
fn schema(name: &str) -> Value {
    let mut props = json!({});
    let mut required = Vec::new();
    if project_tool(name) && name != "list_projects" {
        props["project"] = json!({"type":"string"});
        required.push("project");
        if name == "start_project" {
            props["profile_digest"] = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
            required.push("profile_digest");
        }
    } else if !matches!(name, "stack_status" | "list_sites" | "list_projects") {
        let ids = if name.starts_with("db_") {
            vec!["postgres", "mariadb", "mysql"]
        } else if matches!(
            name,
            "start_service" | "restart_service" | "stop_service" | "service_log"
        ) {
            vec!["php", "mariadb", "postgres", "mysql", "apache", "nginx"]
        } else {
            let mut packages = IDS.to_vec();
            packages.extend(["heidisql", "windows-terminal"]);
            packages
        };
        props["package"] = json!({"type":"string","enum":ids});
        required.push("package");
    }
    if matches!(name, "db_create" | "db_backup") {
        props["database"] = json!({"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_]{0,62}$"});
        required.push("database");
    }
    json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
}
fn call(s: &Stack, name: &str, args: &Value) -> Result<String> {
    let spec = schema(name);
    let obj = args.as_object().context("Arguments must be an object")?;
    for k in obj.keys() {
        ensure!(!spec["properties"][k].is_null(), "Unexpected argument {k}")
    }
    for k in spec["required"].as_array().unwrap() {
        let key = k.as_str().unwrap();
        ensure!(args[key].is_string(), "Missing string argument {key}")
    }
    let id = args["package"].as_str().unwrap_or("");
    if let Some(ids) = spec["properties"]["package"]["enum"].as_array() {
        ensure!(ids.iter().any(|v| v == id), "Unsupported package {id}")
    }
    match name {
        "check_update" | "install_package" | "update_package"
            if matches!(id, "heidisql" | "windows-terminal") =>
        {
            let op = match name {
                "check_update" => "check",
                "install_package" => "install",
                _ => "update",
            };
            if id == "heidisql" {
                crate::heidi::command(s, &[op])
            } else {
                crate::winterm::command(s, &[op])
            }
        }
        "list_projects" => crate::projects::command(s, &["list"]),
        "project_status" | "preview_project" | "start_project" | "stop_project" | "project_log" => {
            let project = args["project"].as_str().context("Missing project")?;
            if name == "start_project" {
                crate::projects::command(
                    s,
                    &[
                        "start",
                        project,
                        args["profile_digest"]
                            .as_str()
                            .context("Preview this project first")?,
                    ],
                )
            } else {
                let action = match name {
                    "project_status" => "status",
                    "preview_project" => "preview",
                    "stop_project" => "stop",
                    _ => "log",
                };
                crate::projects::command(s, &[action, project])
            }
        }
        "list_sites" => Ok(serde_json::to_string(&s.sites()?)?),
        "restart_service" => s.restart(id),
        "stack_status" => Ok(s.status()?.to_string()),
        "check_update" => Ok(s.check(id)?.to_string()),
        "install_package" => s.install(id, false),
        "update_package" => s.install(id, true),
        "start_service" => s.start(id),
        "stop_service" => s.stop(id),
        "service_log" => s.log_tail(id),
        "db_list" => s.db("list", id, None),
        "db_create" => s.db("create", id, args["database"].as_str()),
        "db_backup" => s.db("backup", id, args["database"].as_str()),
        _ => bail!("Unknown tool"),
    }
}
fn err(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn project_tool(name: &str) -> bool {
    matches!(
        name,
        "list_projects"
            | "project_status"
            | "preview_project"
            | "start_project"
            | "stop_project"
            | "project_log"
    )
}
#[derive(Default)]
struct Scope {
    readonly: bool,
    project: Option<String>,
}
impl Scope {
    fn allows(&self, name: &str) -> bool {
        (self.project.is_none() || project_tool(name))
            && (!self.readonly
                || matches!(
                    name,
                    "list_projects"
                        | "project_status"
                        | "preview_project"
                        | "project_log"
                        | "stack_status"
                        | "list_sites"
                        | "check_update"
                        | "service_log"
                        | "db_list"
                ))
    }
}
fn request(s: &Stack, v: Value, phase: &mut u8, scope: &Scope) -> Option<Value> {
    let id = &v["id"];
    let method = v["method"].as_str();
    if v["jsonrpc"] != "2.0" || method.is_none() {
        return Some(err(id, -32600, "Invalid JSON-RPC request"));
    }
    if v.get("id").is_none() {
        if method == Some("notifications/initialized") && *phase == 1 {
            *phase = 2
        }
        return None;
    }
    let result = match method.unwrap() {
        "initialize" if *phase == 0 => {
            let Some(ver) = v["params"]["protocolVersion"].as_str() else {
                return Some(err(id, -32602, "Missing protocolVersion"));
            };
            *phase = 1;
            let version = match ver {
                "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25" => ver,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"portstack","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if *phase != 2 => return Some(err(id, -32002, "Initialize the session first")),
        "tools/list" => {
            json!({"tools":TOOLS.iter().filter(|(n,_)|scope.allows(n)).map(|(n,d)|json!({"name":n,"description":d,"inputSchema":schema(n)})).collect::<Vec<_>>() })
        }
        "tools/call" => {
            let name = v["params"]["name"].as_str().unwrap_or("");
            if !scope.allows(name) || !TOOLS.iter().any(|(n, _)| *n == name) {
                return Some(err(id, -32602, "Unknown tool"));
            }
            let empty = json!({});
            let args = v["params"].get("arguments").unwrap_or(&empty);
            let result = match (&scope.project, name) {
                (Some(n), "list_projects") => Ok(json!([n]).to_string()),
                (Some(n), _) if args["project"].as_str() != Some(n.as_str()) => {
                    Err(anyhow::anyhow!("Outside this connection's project scope"))
                }
                _ => call(s, name, args),
            };
            match result {
                Ok(t) => json!({"content":[{"type":"text","text":t}],"isError":false}),
                Err(e) => {
                    json!({"content":[{"type":"text","text":format!("{e:#}")}],"isError":true})
                }
            }
        }
        _ => return Some(err(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
pub fn serve(s: &Stack, opts: &[&str]) -> Result<()> {
    let mut scope = Scope::default();
    let mut options = opts.iter();
    while let Some(opt) = options.next() {
        match *opt {
            "--read-only" => scope.readonly = true,
            "--project" => {
                let n = *options.next().context("Missing project name")?;
                crate::projects::command(s, &["status", n])?;
                scope.project = Some(n.into());
            }
            _ => bail!("Unknown MCP option {opt}"),
        }
    }

    session(s, io::stdin().lock(), io::stdout(), &scope, |v| {
        request(s, v, &mut 2, &scope)
    })
}

const MAX_FRAME: usize = 64 * 1024;
const MAX_CALLS: usize = 4;
enum Frame {
    Eof,
    Oversize,
    Message(Vec<u8>),
}
fn frame(reader: &mut impl BufRead) -> io::Result<Frame> {
    let mut bytes = Vec::new();
    let mut excess = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() && bytes.is_empty() && !excess {
            return Ok(Frame::Eof);
        }
        let newline = chunk.iter().position(|&b| b == b'\n');
        let length = newline.unwrap_or(chunk.len());
        let complete = newline.is_some() || chunk.is_empty();
        if !excess && length <= MAX_FRAME - bytes.len() {
            bytes.extend_from_slice(&chunk[..length]);
        } else {
            excess = true;
        }
        reader.consume(length + usize::from(newline.is_some()));
        if complete {
            return Ok(if excess {
                Frame::Oversize
            } else {
                Frame::Message(bytes)
            });
        }
    }
}

fn send(out: &Mutex<impl Write>, value: &Value) -> Result<()> {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::to_writer(&mut *out, value)?;
    writeln!(&mut *out)?;
    out.flush()?;
    Ok(())
}

fn session(
    s: &Stack,
    mut reader: impl BufRead,
    writer: impl Write + Send,
    scope: &Scope,
    dispatch: impl Fn(Value) -> Option<Value> + Sync,
) -> Result<()> {
    let mut phase = 0;
    let writer = Mutex::new(writer);
    let active = Mutex::new(HashMap::<String, Cancel>::new());
    thread::scope(|workers| {
        let outcome = (|| -> Result<()> {
            loop {
                let v: Value = match frame(&mut reader)? {
                    Frame::Eof => return Ok(()),
                    Frame::Oversize => {
                        send(
                            &writer,
                            &err(&Value::Null, -32600, "Request exceeds 64 KiB"),
                        )?;
                        continue;
                    }
                    Frame::Message(b) if b.iter().all(u8::is_ascii_whitespace) => continue,
                    Frame::Message(b) => match serde_json::from_slice(&b) {
                        Ok(v) => v,
                        Err(_) => {
                            send(&writer, &err(&Value::Null, -32700, "Parse error"))?;
                            continue;
                        }
                    },
                };
                let (method, id) = (v["method"].as_str(), &v["id"]);
                if v["jsonrpc"] == "2.0"
                    && method == Some("notifications/cancelled")
                    && v.get("id").is_none()
                {
                    let key = v["params"]["requestId"].to_string();
                    if let Some(t) = active.lock().unwrap().get(&key) {
                        t.store(true, Ordering::Release);
                    }
                    continue;
                }
                if v["jsonrpc"] == "2.0"
                    && phase == 2
                    && method == Some("tools/call")
                    && v.get("id").is_some()
                {
                    if !(id.is_string() || id.is_i64() || id.is_u64()) {
                        send(&writer, &err(&Value::Null, -32600, "Invalid request ID"))?;
                        continue;
                    }
                    let key = id.to_string();
                    let mut pending = active.lock().unwrap();
                    if pending.len() >= MAX_CALLS || pending.contains_key(&key) {
                        drop(pending);
                        send(
                            &writer,
                            &err(id, -32000, "Too many active calls or duplicate request ID"),
                        )?;
                        continue;
                    }
                    let token = Arc::new(AtomicBool::new(false));
                    pending.insert(key.clone(), token.clone());
                    drop(pending);
                    let (active, writer, dispatch) = (&active, &writer, &dispatch);
                    workers.spawn(move || {
                        let response = with_cancel(Some(token.clone()), || dispatch(v));
                        if let Some(r) = response {
                            if !token.load(Ordering::Acquire) {
                                let _ = send(writer, &r);
                            }
                        }
                        active.lock().unwrap().remove(&key);
                    });
                    continue;
                }
                if let Some(r) = request(s, v, &mut phase, scope) {
                    send(&writer, &r)?;
                }
            }
        })();
        for token in active.lock().unwrap().values() {
            token.store(true, Ordering::Release);
        }
        outcome
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_call_can_be_pinged_and_cancelled() -> Result<()> {
        use std::{
            net::{TcpListener, TcpStream},
            time::Duration,
        };
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let mut client = TcpStream::connect(listener.local_addr()?)?;
        client.set_read_timeout(Some(Duration::from_secs(4)))?;
        let (server, _) = listener.accept()?;
        let mut replies = io::BufReader::new(client.try_clone()?);
        let (started, ready) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        let tmp = tempfile::tempdir()?;
        thread::scope(|scope| -> Result<()> {
            let service = scope.spawn(move || {
                session(
                    &Stack {
                        root: tmp.path().into(),
                    },
                    io::BufReader::new(server.try_clone()?),
                    server,
                    &Scope::default(),
                    |v| {
                        started.send(()).unwrap();
                        while crate::operation::check_cancelled().is_ok() {
                            thread::sleep(Duration::from_millis(5));
                        }
                        done.send(()).unwrap();
                        Some(err(&v["id"], -32000, "cancelled"))
                    },
                )
            });
            let mut write = |value: Value| -> Result<()> {
                serde_json::to_writer(&mut client, &value)?;
                writeln!(client)?;
                Ok(())
            };
            let mut read = || -> Result<Value> {
                let mut line = String::new();
                replies.read_line(&mut line)?;
                Ok(serde_json::from_str(&line)?)
            };
            write(
                json!({"id":1,"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            )?;
            assert_eq!(read()?["id"], 1);
            write(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
            write(json!({"jsonrpc":"2.0","id":2,"method":"tools/call"}))?;
            ready.recv_timeout(Duration::from_secs(2))?;
            write(json!({"jsonrpc":"2.0","id":3,"method":"ping"}))?;
            assert_eq!(read()?["id"], 3);
            write(
                json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":2}}),
            )?;
            finished.recv_timeout(Duration::from_secs(2))?;
            client.shutdown(std::net::Shutdown::Write)?;
            service.join().unwrap()
        })
    }
    #[test]
    fn long_frame_is_discarded_and_following_frame_survives() {
        let mut bytes = vec![b' '; MAX_FRAME + 1];
        bytes.extend_from_slice(b"\n{}\n");
        let mut reader = io::BufReader::with_capacity(127, bytes.as_slice());
        assert!(matches!(frame(&mut reader).unwrap(), Frame::Oversize));
        assert!(matches!(frame(&mut reader).unwrap(),Frame::Message(v) if v==b"{}"));
        assert!(matches!(frame(&mut reader).unwrap(), Frame::Eof));
    }
}
