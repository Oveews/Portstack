use crate::{Stack, catalog::IDS};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
const TOOLS: [(&str, &str); 12] = [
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
        "Write a logical SQL dump to the portable backups folder.",
    ),
];
fn schema(name: &str) -> Value {
    let mut props = json!({});
    let mut required = Vec::new();
    if !matches!(name, "stack_status" | "list_sites") {
        let ids = if name.starts_with("db_") {
            vec!["postgres", "mariadb", "mysql"]
        } else if matches!(
            name,
            "start_service" | "restart_service" | "stop_service" | "service_log"
        ) {
            vec!["php", "mariadb", "postgres", "mysql", "apache", "nginx"]
        } else {
            IDS.to_vec()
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
fn request(s: &Stack, v: Value, phase: &mut u8) -> Option<Value> {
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
            json!({"tools":TOOLS.iter().map(|(n,d)|json!({"name":n,"description":d,"inputSchema":schema(n)})).collect::<Vec<_>>() })
        }
        "tools/call" => {
            let name = v["params"]["name"].as_str().unwrap_or("");
            if !TOOLS.iter().any(|(n, _)| *n == name) {
                return Some(err(id, -32602, "Unknown tool"));
            }
            let empty = json!({});
            match call(s, name, v["params"].get("arguments").unwrap_or(&empty)) {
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
pub fn serve(s: &Stack) -> Result<()> {
    let mut phase = 0;
    let mut out = io::stdout().lock();
    for l in io::stdin().lock().lines() {
        let l = l?;
        if l.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str(&l) {
            Ok(v) => request(s, v, &mut phase),
            Err(_) => Some(err(&Value::Null, -32700, "Parse error")),
        };
        if let Some(r) = response {
            serde_json::to_writer(&mut out, &r)?;
            writeln!(out)?;
            out.flush()?;
        }
    }
    Ok(())
}
