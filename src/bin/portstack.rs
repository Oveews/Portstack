use anyhow::{Context, Result, bail};
use portstack::{Stack, catalog::IDS};
const HELP: &str = r#"Portstack · portable Windows development stack
  portstack status                     Show active versions, services and ports
  portstack add PACKAGE                Install or update a runtime
  portstack check [PACKAGE]            Compare active and published versions
  portstack update PACKAGE             Update an installed runtime
  portstack start|stop|restart PACKAGE|all     Control a service or read its latest log
  portstack db manage ENGINE           Launch Adminer for the local engine
  portstack db heidi ENGINE            Open the local engine in HeidiSQL Portable
  portstack heidi status|check|install|update    Manage HeidiSQL Portable
  portstack terminal status|check|install|update|open    Manage or open Windows Terminal Portable
  portstack site list|apply            Discover project hosts or refresh web servers
  portstack site add NAME              Create www/NAME and apply its .localhost host
  portstack path add|remove|status     Manage portable tool commands in user PATH
  portstack log PACKAGE                Read latest service log
  portstack shell                      Open a terminal with the portable tools
  portstack auto on|off                Set the desktop automatic-update policy
  portstack maintain                   Apply the automatic-update policy once
  portstack db list|console ENGINE      List databases or open its SQL console
  portstack db create ENGINE NAME      Create an empty database
  portstack db backup ENGINE NAME      Write a backup and its verification manifest
  portstack project import PATH|init NAME|list  Register a checkout or create a profile
  portstack project preview|start|stop|status|log|open|terminal|https|trust NAME
  portstack mcp [--read-only] [--project NAME]  Start an optionally scoped stdio MCP server
  portstack app check|apply|rollback      Manage signed Portstack releases
  portstack composer install|status       Manage portable Composer
  portstack backup directory [PATH|--reset]   Configure the backup destination
  portstack backup list|verify PATH       Browse or verify backups
  portstack db restore ENGINE DUMP --as NEW_NAME   Restore as a new database
  portstack doctor | ports | port set SERVICE NUMBER   Inspect or change service ports
  portstack move prepare|repair          Check readiness for moving or repair local integration
  portstack agents status|test|register|register-readonly   Inspect, test or register the server and skills for Codex
  portstack agents json|toml|skills       Show client configuration or bundled skill location
  portstack agents permissions|protect|restore   Inspect, restrict or restore Windows folder access

Packages: node, python, php, mariadb, postgres, mysql, apache, nginx
Root: executable directory, or the absolute path in PORTSTACK_ROOT."#;
fn execute() -> Result<()> {
    if let Some(code) = portstack::tools::forward_shim()? {
        std::process::exit(code)
    }
    let mut raw = std::env::args_os().skip(1);
    if raw.next().as_deref() == Some(std::ffi::OsStr::new("tool")) {
        let name = raw.next().context("A command is required")?;
        std::process::exit(
            Stack::open()?.run_tool(name.to_str().context("Invalid command")?, raw)?,
        );
    }
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let a = args.iter().map(String::as_str).collect::<Vec<_>>();
    if matches!(a.as_slice(), [] | ["help" | "--help" | "-h"]) {
        println!("{HELP}");
        return Ok(());
    }
    if let ["shell-at", path] = a.as_slice() {
        let p = std::path::PathBuf::from(path);
        anyhow::ensure!(p.is_absolute(), "Absolute workspace path required");
        return Stack { root: p }.shell(false);
    }
    if let ["shell-at", path, project] = a.as_slice() {
        let root = std::path::PathBuf::from(path);
        anyhow::ensure!(root.is_absolute(), "Absolute workspace path required");
        return portstack::projects::terminal(&Stack { root }, project, false);
    }
    let s = Stack::open()?;
    if let Some(msg) = portstack::transfer::dispatch(&s, &a)? {
        println!("{msg}");
        return Ok(());
    }
    match a.as_slice() {
        ["status"] => println!("{}", serde_json::to_string_pretty(&s.status()?)?),
        ["add" | "install", p] => println!("{}", s.install(p, false)?),
        ["update", p] => println!("{}", s.install(p, true)?),
        ["check", p] => println!("{}", s.check(p)?),
        ["check"] => {
            let mut failed = false;
            for id in IDS {
                match s.check(id) {
                    Ok(v) => println!("{v}"),
                    Err(e) => {
                        eprintln!("{id}: {e:#}");
                        failed = true
                    }
                }
            }
            if failed {
                bail!("Some release checks failed")
            }
        }
        [action @ ("start" | "stop" | "restart"), "all"] => println!("{}", s.group(action)?),
        ["restart", p] => println!("{}", s.restart(p)?),
        ["path", action] => println!("{}", portstack::tools::path_action(action)?),
        ["site", "list"] => println!("{}", serde_json::to_string_pretty(&s.sites()?)?),
        ["site", "add", name] => println!("{}", s.add_site(name)?),
        ["site", "apply"] => println!("{}", s.apply_sites()?),
        ["db", "manage", id] => {
            let url = s.adminer_url(id)?;
            portstack::tools::open_url(&url)?;
            println!("{url}");
        }
        ["start", p] => println!("{}", s.start(p)?),
        ["db", "heidi", engine] => {
            println!("{}", portstack::heidi::command(&s, &["launch", engine])?)
        }
        ["heidi", args @ ..] => println!("{}", portstack::heidi::command(&s, args)?),
        ["terminal", "open"] => s.shell(true)?,
        ["terminal", args @ ..] => println!("{}", portstack::winterm::command(&s, args)?),
        ["stop", p] => println!("{}", s.stop(p)?),
        ["log", p] => println!("{}", s.log_tail(p)?),
        ["shell"] => s.shell(false)?,
        ["auto", p @ ("on" | "off")] => {
            s.automatic(*p == "on")?;
            println!("Automatic updates {p}")
        }
        ["maintain"] => println!("{}", s.maintain()?.join("\n")),
        ["db", action @ ("list" | "console"), p] => println!("{}", s.db(action, p, None)?),
        ["db", action @ ("create" | "backup"), p, name] => {
            println!("{}", s.db(action, p, Some(name))?)
        }
        ["mcp", opts @ ..] => portstack::mcp::serve(&s, opts)?,
        ["project-host", name, digest, nonce] => {
            portstack::projects::supervise(&s, name, digest, nonce)?
        }
        ["project", args @ ..] => println!("{}", portstack::projects::command(&s, args)?),
        ["app", args @ ..] => {
            let mut a = vec!["update"];
            a.extend_from_slice(args);
            println!("{}", portstack::extras::command(&s, &a)?)
        }
        ["composer", args @ ..] => {
            let mut a = vec!["composer"];
            a.extend_from_slice(args);
            println!("{}", portstack::extras::command(&s, &a)?)
        }
        ["agents", action] => println!("{}", portstack::agents::command(&s, action)?),
        _ => bail!("Unrecognized arguments. Run portstack help."),
    }
    Ok(())
}
fn main() {
    if let Err(e) = execute() {
        eprintln!("{e:#}");
        std::process::exit(1)
    }
}
