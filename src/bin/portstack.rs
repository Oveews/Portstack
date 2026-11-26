use anyhow::{Result, bail};
use portstack::{Stack, catalog::IDS};
const HELP: &str = r#"Portstack · portable Windows development stack
  portstack status                     Show active versions, services and ports
  portstack add PACKAGE                Install or update a runtime
  portstack check [PACKAGE]            Compare active and published versions
  portstack update PACKAGE             Update an installed runtime
  portstack start|stop|log PACKAGE     Control a service or read its latest log
  portstack shell                      Open a terminal with the portable tools
  portstack auto on|off                Set the desktop automatic-update policy
  portstack maintain                   Apply the automatic-update policy once
  portstack db list|console ENGINE      List databases or open its SQL console
  portstack db create ENGINE NAME      Create an empty database
  portstack db backup ENGINE NAME      Write a SQL dump under backups
  portstack mcp                        Start the stdio MCP server

Packages: node, python, php, mariadb, postgres, mysql, apache, nginx
Root: executable directory, or the absolute path in PORTSTACK_ROOT."#;
fn execute() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let a = args.iter().map(String::as_str).collect::<Vec<_>>();
    if matches!(a.as_slice(), [] | ["help" | "--help" | "-h"]) {
        println!("{HELP}");
        return Ok(());
    }
    let s = Stack::open()?;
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
        ["start", p] => println!("{}", s.start(p)?),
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
        ["mcp"] => portstack::mcp::serve(&s)?,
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
