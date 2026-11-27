use super::*;
use crate::workspace::Jobs;
use anyhow::{Context, Result, ensure};
use naui::{ComboBox, FilePickerMode, Flow};
use portstack::{extras, projects};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

fn help(ui: &Ui, parent: &Panel, text: &str) -> naui::Result<()> {
    let description = ui.label(text)?;
    description.set_wrap(true);
    description.set_color(TextColor::Secondary);
    parent.append(&description);
    Ok(())
}

fn buttons(ui: &Ui, parent: &Panel) -> naui::Result<Flow> {
    let actions = ui.flow()?;
    actions.set_spacing(8., 8.);
    parent.append(&actions);
    Ok(actions)
}

fn section(ui: &Ui, parent: &Panel, title: &str) -> naui::Result<()> {
    parent.append(&ui.separator(Orientation::Horizontal)?);
    parent.append(&label(ui, title, TextStyle::Heading)?);
    Ok(())
}

fn field(ui: &Ui, parent: &Panel, name: &str, hint: &str) -> naui::Result<TextInput> {
    parent.append(&ui.label(name)?);
    let entry = ui.text_input("")?;
    entry.set_accessible_label(Some(name));
    entry.set_placeholder(hint);
    parent.append(&entry);
    Ok(entry)
}

fn path_field(
    ui: &Ui,
    parent: &Panel,
    name: &str,
    hint: &str,
    mode: FilePickerMode,
) -> naui::Result<TextInput> {
    let value = field(ui, parent, name, hint)?;
    let browse = ui.file_picker(if mode == FilePickerMode::Folder {
        "Choose folder…"
    } else {
        "Choose file…"
    })?;
    browse.set_mode(mode);
    browse.set_accessible_label(Some(&format!("Browse for {name}")));
    let entry = value.clone();
    browse.on_select(move |items| {
        if let Some(path) = items.first().and_then(|item| item.path()) {
            entry.set_text(&path.display().to_string());
        }
    });
    parent.append(&browse);
    Ok(value)
}

fn choice(ui: &Ui, parent: &Panel, name: &str, options: &[&str]) -> naui::Result<ComboBox> {
    parent.append(&ui.label(name)?);
    let menu = ui.combo_box()?;
    menu.set_accessible_label(Some(name));
    menu.set_items(options);
    if !options.is_empty() {
        menu.set_selected(0);
    }
    parent.append(&menu);
    Ok(menu)
}

// Capture controls on the UI thread. Filesystem, network and process work runs in the normal job queue.
fn action<T: Send + 'static>(
    ui: &Ui,
    bar: &Flow,
    jobs: &Jobs,
    title: &str,
    progress: &'static str,
    input: impl Fn() -> T + 'static,
    work: impl Fn(Stack, T) -> Result<String> + Send + Sync + 'static,
) -> naui::Result<Button> {
    let button = ui.button(title)?;
    let jobs = jobs.clone();
    jobs.view.gate(&button);
    let work = Arc::new(work);
    button.on_click(move || {
        let args = input();
        let work = work.clone();
        jobs.view.launch(&jobs.tx, progress, move |s| work(s, args));
    });
    bar.append(&button);
    Ok(button)
}

fn pretty(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|parsed| serde_json::to_string_pretty(&parsed).ok())
        .unwrap_or_else(|| raw.to_owned())
}

fn start_plan(raw: &str) -> Result<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(raw)?;
    let hash = v["profile_digest"]
        .as_str()
        .context("Missing profile digest")?
        .to_owned();
    let p = &v["profile"];
    let mut lines = vec![
        format!(
            "{}   ·   {}",
            v["name"].as_str().unwrap_or(""),
            v["url"].as_str().unwrap_or("")
        ),
        format!("Checkout   {}", v["checkout"].as_str().unwrap_or("")),
        format!(
            "Document root   {}",
            p["document_root"].as_str().unwrap_or(".")
        ),
    ];
    if let Some(pins) = p["runtimes"].as_object() {
        for (id, version) in pins {
            let state = if v["missing_pins"].get(id).is_some() {
                "will install"
            } else {
                "installed"
            };
            lines.push(format!(
                "{id} {}   ·   {state}",
                version.as_str().unwrap_or("")
            ));
        }
    }
    if let Some(services) = v["services_running"].as_object() {
        for (id, live) in services {
            lines.push(format!(
                "{id}   ·   {}",
                if live.as_bool() == Some(true) {
                    "running"
                } else {
                    "will start"
                }
            ));
        }
    }
    if let Some(processes) = p["processes"].as_array() {
        for proc in processes {
            lines.push(format!(
                "{}   {}",
                proc["name"].as_str().unwrap_or("Process"),
                proc["command"]
            ));
        }
    }
    lines.push(format!(
        "Web gateway   {}",
        v["gateway"].as_str().unwrap_or("nginx")
    ));
    Ok((hash, lines.join("\n")))
}

pub fn projects(ui: &Ui, jobs: &Jobs) -> naui::Result<Panel> {
    let panel = vpanel(ui, 10.)?;
    panel.append(&label(ui, "Projects", TextStyle::LargeTitle)?);
    let selector_panel = vpanel(ui, 6.)?;
    let selected = choice(ui, &selector_panel, "Project profile", &[])?;
    selector_panel.set_visible(false);
    panel.append(&selector_panel);
    let guidance = ui.label("Import a checkout or initialize a project to create a profile.")?;
    guidance.set_wrap(true);
    panel.append(&guidance);
    let controls = vpanel(ui, 10.)?;
    controls.set_visible(false);
    panel.append(&controls);
    let preview = ui.text_area("")?;
    preview.set_read_only(true);
    preview.set_accessible_label(Some("Project start plan"));
    preview.set_sizing(Sizing::fill_width().min_height(96.).max_height(180.));
    preview.set_visible(false);
    controls.append(&preview);
    let actions = buttons(ui, &controls)?;
    let names: Rc<RefCell<Vec<String>>> = Default::default();
    let approved: Rc<RefCell<Option<(String, String)>>> = Default::default();
    let start = ui.button("Start project")?;
    start.set_role(ButtonRole::Primary);
    start.set_enabled(false);
    jobs.view.gate(&start);
    start.on_click({
        let approved = approved.clone();
        let j = jobs.clone();
        move || {
            let Some((name, hash)) = approved.borrow().clone() else {
                return;
            };
            j.view.launch(&j.tx, "Starting the project…", move |s| {
                projects::command(&s, &["start", &name, &hash])?;
                match projects::command(&s, &["open", &name]) {
                    Ok(url) => Ok(format!("Started {name}. {url}")),
                    Err(e) => Ok(format!("Started {name}. Could not open its URL · {e:#}")),
                }
            });
        }
    });
    let last_preview: Rc<RefCell<Option<String>>> = Default::default();
    let display_preview = {
        let menu = selected.clone();
        let rows = names.clone();
        let preview = preview.clone();
        let approved = approved.clone();
        let start = start.clone();
        let view = jobs.view.clone();
        ui.tasks()
            .channel(move |(name, result): (String, Result<String>)| {
                if menu
                    .selected()
                    .and_then(|i| rows.borrow().get(i).cloned())
                    .as_deref()
                    != Some(&name)
                {
                    return;
                }
                match result.and_then(|raw| start_plan(&raw)) {
                    Ok((hash, text)) => {
                        *approved.borrow_mut() = Some((name, hash));
                        preview.set_text(&text);
                        start.set_enabled(!view.busy.get());
                    }
                    Err(e) => {
                        approved.borrow_mut().take();
                        start.set_enabled(false);
                        preview.set_text(&format!("Could not read the start plan · {e:#}"));
                    }
                }
            })
    };
    let read_preview = Rc::new({
        let stack = jobs.view.stack.clone();
        let menu = selected.clone();
        let names = names.clone();
        let start = start.clone();
        let approved = approved.clone();
        move |force: bool| {
            let name = menu.selected().and_then(|i| names.borrow().get(i).cloned());
            if !force && *last_preview.borrow() == name {
                return;
            }
            *last_preview.borrow_mut() = name.clone();
            approved.borrow_mut().take();
            start.set_enabled(false);
            preview.set_visible(name.is_some());
            let Some(name) = name else { return };
            preview.set_text("Reading the start plan…");
            let stack = stack.clone();
            let display = display_preview.clone();
            std::thread::spawn(move || {
                let result = projects::command(&stack, &["preview", &name]);
                let _ = display.send((name, result));
            });
        }
    });
    selected.on_select({
        let read = read_preview.clone();
        move |_| read(false)
    });
    let preview_button = ui.button("Preview plan")?;
    preview_button.on_click({
        let read = read_preview.clone();
        move || read(true)
    });
    preview_button.set_enabled(false);
    actions.append(&preview_button);
    actions.append(&start);
    let mut profile_buttons = vec![preview_button];
    let inspect = buttons(ui, &controls)?;
    section(ui, &controls, "Local HTTPS")?;
    help(
        ui,
        &controls,
        "Enable HTTPS while the project is stopped. Trust adds its localhost certificate to the current Windows account on this PC.",
    )?;
    let tls = buttons(ui, &controls)?;
    for (title, op, progress) in [
        ("Open project URL", "open", "Opening the project URL…"),
        ("Stop project", "stop", "Stopping the project…"),
        ("Project status", "status", "Checking project status…"),
        ("View project logs", "log", "Reading project logs…"),
        (
            "Project terminal",
            "terminal",
            "Opening the project terminal…",
        ),
        ("Enable HTTPS", "https", "Enabling project HTTPS…"),
        (
            "Trust local certificate",
            "trust",
            "Trusting the local certificate…",
        ),
    ] {
        let names = names.clone();
        let selection = selected.clone();
        let button = action(
            ui,
            match op {
                "open" | "stop" => &actions,
                "https" | "trust" => &tls,
                _ => &inspect,
            },
            jobs,
            title,
            progress,
            move || {
                selection
                    .selected()
                    .and_then(|i| names.borrow().get(i).cloned())
            },
            move |s, name| {
                let name = name.context("Choose a project profile")?;
                let output = projects::command(&s, &[op, &name])?;
                Ok(pretty(&output))
            },
        )?;
        button.set_enabled(false);
        profile_buttons.push(button);
    }
    section(ui, &panel, "Add a project")?;
    let path = path_field(
        ui,
        &panel,
        "Checkout folder",
        "Full path to your checkout",
        FilePickerMode::Folder,
    )?;
    let import = buttons(ui, &panel)?;
    let name = field(ui, &panel, "New project name", "e.g. storefront")?;
    let init = buttons(ui, &panel)?;
    let preferred: Arc<Mutex<Option<String>>> = Default::default();
    for (bar, input, title, op, progress) in [
        (
            import,
            path,
            "Import checkout",
            "import",
            "Importing checkout…",
        ),
        (
            init,
            name,
            "Initialize project",
            "init",
            "Initializing project…",
        ),
    ] {
        let target = preferred.clone();
        action(
            ui,
            &bar,
            jobs,
            title,
            progress,
            move || input.text(),
            move |s, arg| {
                let raw = projects::command(&s, &[op, arg.trim()])?;
                let row = serde_json::from_str::<serde_json::Value>(&raw)?;
                let name = row["name"].as_str().context("Missing project name")?;
                *target.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_owned());
                Ok(format!("{name}\n{}", row["profile"].as_str().unwrap_or("")))
            },
        )?;
    }
    let stack = jobs.view.stack.clone();
    let view = jobs.view.clone();
    let pending = Rc::new(Cell::new(false));
    let reading = pending.clone();
    let enable = Rc::new({
        let view = view.clone();
        let names = names.clone();
        let selected = selected.clone();
        move || {
            let ready = !view.busy.get()
                && selected
                    .selected()
                    .is_some_and(|i| i < names.borrow().len());
            for b in &profile_buttons {
                b.set_enabled(ready);
            }
            start.set_enabled(ready && approved.borrow().is_some());
        }
    });
    let on_list = enable.clone();
    let update = ui.tasks().channel(move |res: Result<Vec<String>>| {
        reading.set(false);
        if view.page.get() != PROJECTS { return; }
        match res {
            Ok(rows) => {
                let mut wanted = preferred.lock().unwrap_or_else(|e| e.into_inner());
                let is_listed = wanted.as_ref().is_some_and(|n| rows.contains(n));
                let target = if is_listed { wanted.take() } else { None };
                if *names.borrow() != rows || target.is_some() {
                    let keep = target.or_else(|| selected.selected().and_then(|i| names.borrow().get(i).cloned()));
                    selected.set_items(&rows);
                    if !rows.is_empty() {
                        selected.set_selected(keep.and_then(|n| rows.iter().position(|s| s == &n)).unwrap_or(0));
                    }
                    *names.borrow_mut() = rows;
                }
                let text = if names.borrow().is_empty() {
                    "Import a checkout or initialize a project to create a profile."
                } else {
                    "Preview the commands, packages and services first. Start project runs this checkout’s commands and opens its URL."
                };
                if guidance.text() != text { guidance.set_text(text); }
                let has_projects = !names.borrow().is_empty();
                controls.set_visible(has_projects);
                selector_panel.set_visible(has_projects);
                read_preview(false);
                on_list();
            }
            Err(e) => { guidance.set_text(&format!("Could not read profiles · {e:#}")); }
        }
    });
    jobs.view.bind_refresh(PROJECTS, move || {
        enable();
        if pending.replace(true) {
            return;
        }
        let update = update.clone();
        let stack = stack.clone();
        std::thread::spawn(move || {
            let result =
                projects::command(&stack, &["list"]).and_then(|s| Ok(serde_json::from_str(&s)?));
            let _ = update.send(result);
        });
    });
    Ok(panel)
}

pub fn backups(ui: &Ui, jobs: &Jobs) -> naui::Result<Panel> {
    const ENGINES: [&str; 3] = ["mariadb", "postgres", "mysql"];
    let panel = vpanel(ui, 10.)?;
    panel.append(&label(ui, "Database backups", TextStyle::LargeTitle)?);
    let default_folder = ui.label("")?;
    default_folder.set_wrap(true);
    default_folder.set_selectable(true);
    panel.append(&default_folder);
    let stack = jobs.view.stack.clone();
    jobs.view.bind_refresh(BACKUPS, move || {
        let text = stack
            .backup_dir()
            .map(|p| format!("Default destination   {}", p.display()))
            .unwrap_or_else(|e| format!("Could not read the backup destination · {e:#}"));
        if default_folder.text() != text {
            default_folder.set_text(&text);
        }
    });
    let db = choice(
        ui,
        &panel,
        "Database engine",
        &["MariaDB", "PostgreSQL", "MySQL"],
    )?;
    let source = field(ui, &panel, "Source database", "Database to back up")?;
    let folder = path_field(
        ui,
        &panel,
        "Backup destination",
        "Optional folder on this or another drive",
        FilePickerMode::Folder,
    )?;
    let save = buttons(ui, &panel)?;
    let selection = db.clone();
    let directory = folder.clone();
    action(
        ui,
        &save,
        jobs,
        "Back up database",
        "Backing up database…",
        move || (selection.selected(), source.text(), directory.text()),
        move |s, (i, name, path)| {
            let engine = ENGINES[i.context("Choose a database engine")?];
            let dest = path.trim();
            let receipt = s.backup_database(
                engine,
                name.trim(),
                (!dest.is_empty()).then(|| Path::new(dest)),
            )?;
            Ok(format!(
                "Backup saved to {}\nMetadata saved to {}",
                receipt.dump.display(),
                receipt.metadata.display()
            ))
        },
    )?;
    action(
        ui,
        &save,
        jobs,
        "Save default destination",
        "Saving the default backup destination…",
        move || folder.text(),
        |s, p| {
            ensure!(!p.trim().is_empty(), "Choose a backup folder");
            s.set_backup_dir(Some(Path::new(p.trim())))
        },
    )?;
    let reset = ui.button("Use portable default")?;
    jobs.action(&reset, "Restoring the default backup destination…", |s| {
        s.set_backup_dir(None)
    });
    save.append(&reset);
    let inventory = ui.button("List backups")?;
    jobs.action(&inventory, "Reading backup inventory…", |s| {
        let rows = s.backup_inventory()?;
        let rows = rows.as_array().context("Invalid backup inventory")?;
        if rows.is_empty() {
            return Ok("No backups in the configured locations.".into());
        }
        Ok(rows
            .iter()
            .map(|r| {
                let verification = r["verification"].as_str().unwrap_or("");
                if let Some(folder) = r["directory"].as_str() {
                    return format!("{folder}\n{verification}");
                }
                let dump = r["dump"].as_str().unwrap_or("");
                if r["engine"].is_null() {
                    return format!("{dump}\n{verification}");
                }
                format!(
                    "{} · {} · {} bytes\n{}\n{}",
                    r["engine"].as_str().unwrap_or(""),
                    r["source_database"].as_str().unwrap_or(""),
                    r["bytes"].as_u64().unwrap_or_default(),
                    dump,
                    verification
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"))
    });
    save.append(&inventory);
    section(ui, &panel, "Restore as a new database")?;
    let restore_engine = choice(
        ui,
        &panel,
        "Restore engine",
        &["MariaDB", "PostgreSQL", "MySQL"],
    )?;
    help(
        ui,
        &panel,
        "Choose a Portstack backup and a new database name. The matching metadata file belongs alongside the backup.",
    )?;
    let dump = path_field(
        ui,
        &panel,
        "Backup file",
        "PostgreSQL .dump or MariaDB / MySQL .sql",
        FilePickerMode::File,
    )?;
    let new_name = field(
        ui,
        &panel,
        "New database name",
        "Name for the restored copy",
    )?;
    let restore = buttons(ui, &panel)?;
    let verify_path = dump.clone();
    action(
        ui,
        &restore,
        jobs,
        "Verify backup",
        "Verifying the backup…",
        move || verify_path.text(),
        |s, p| {
            let receipt = s.verify_backup(Path::new(p.trim()))?;
            Ok(format!("Verified {}", receipt.dump.display()))
        },
    )?;
    action(
        ui,
        &restore,
        jobs,
        "Restore as new",
        "Restoring the database…",
        move || (restore_engine.selected(), dump.text(), new_name.text()),
        |s, (i, p, name)| {
            s.restore_database(
                ENGINES[i.context("Choose a database engine")?],
                Path::new(p.trim()),
                name.trim(),
            )
        },
    )?;
    Ok(panel)
}

pub fn portability(ui: &Ui, jobs: &Jobs, panel: &Panel) -> naui::Result<()> {
    section(ui, panel, "Move or repair workspace")?;
    help(
        ui,
        panel,
        "Prepare the workspace before copying it to another drive. After moving, run diagnostics and repair references to the previous location.",
    )?;
    let source = path_field(
        ui,
        panel,
        "Previous installation folder",
        "Leave blank to use the prepared move record",
        FilePickerMode::Folder,
    )?;
    let bar = buttons(ui, panel)?;
    let inspect = ui.button("Run diagnostics")?;
    jobs.action(&inspect, "Checking the portable workspace…", |s| {
        Ok(serde_json::to_string_pretty(&s.diagnostics()?)?)
    });
    bar.append(&inspect);
    let prepare = ui.button("Prepare for move")?;
    jobs.action(&prepare, "Preparing the workspace for a move…", |s| {
        s.prepare_move()
    });
    bar.append(&prepare);
    action(
        ui,
        &bar,
        jobs,
        "Repair after move",
        "Repairing workspace references…",
        move || source.text(),
        |s, p| {
            let previous = p.trim();
            s.repair_portable((!previous.is_empty()).then(|| Path::new(previous)))
        },
    )?;
    section(ui, panel, "Service ports")?;
    let service = choice(
        ui,
        panel,
        "Service to configure",
        &["PHP", "MariaDB", "PostgreSQL", "MySQL", "Apache", "nginx"],
    )?;
    let port = field(ui, panel, "Local port", "e.g. 8083")?;
    let bar = buttons(ui, panel)?;
    let show = ui.button("Show current ports")?;
    jobs.action(&show, "Checking service ports…", |s| {
        Ok(s.service_ports()?
            .into_iter()
            .map(|(server, port)| format!("{server}   {port}"))
            .collect::<Vec<_>>()
            .join("\n"))
    });
    bar.append(&show);
    action(
        ui,
        &bar,
        jobs,
        "Set service port",
        "Saving the service port…",
        move || (service.selected(), port.text()),
        |s, (i, p)| {
            let id = ["php", "mariadb", "postgres", "mysql", "apache", "nginx"]
                [i.context("Choose a service")?];
            s.set_service_port(
                id,
                p.trim().parse().context("Enter a port from 1 to 65535")?,
            )
        },
    )?;
    Ok(())
}

pub fn updates(ui: &Ui, jobs: &Jobs) -> naui::Result<Panel> {
    let panel = vpanel(ui, 12.)?;
    panel.append(&label(ui, "Updates and tools", TextStyle::LargeTitle)?);
    section(ui, &panel, "Portstack application")?;
    help(
        ui,
        &panel,
        concat!("Installed version ", env!("CARGO_PKG_VERSION")),
    )?;
    help(
        ui,
        &panel,
        "Apply and rollback stage the release. Close Portstack and disconnect agent clients using this installation so the updater can finish. Reopen Portstack after it completes.",
    )?;
    let bar = buttons(ui, &panel)?;
    for (title, op, progress) in [
        (
            "Check for app updates",
            "check",
            "Checking for Portstack updates…",
        ),
        (
            "Apply app update",
            "apply",
            "Applying the Portstack update…",
        ),
        (
            "Roll back app update",
            "rollback",
            "Rolling back Portstack…",
        ),
    ] {
        let b = ui.button(title)?;
        jobs.action(&b, progress, move |s| extras::command(&s, &["update", op]));
        bar.append(&b);
    }
    section(ui, &panel, "Composer")?;
    help(
        ui,
        &panel,
        "Use Composer with Portstack’s portable PHP installation.",
    )?;
    let bar = buttons(ui, &panel)?;
    for (title, op, progress) in [
        ("Check Composer", "status", "Checking Composer…"),
        ("Install Composer", "install", "Installing Composer…"),
    ] {
        let b = ui.button(title)?;
        jobs.action(&b, progress, move |s| {
            extras::command(&s, &["composer", op])
        });
        bar.append(&b);
    }
    optional_tool(
        ui,
        &panel,
        jobs,
        "HeidiSQL",
        "Manage MariaDB, MySQL and PostgreSQL in a portable desktop client. Open it from the Database manager on Services or an engine’s package page.",
        portstack::heidi::command,
    )?;
    optional_tool(
        ui,
        &panel,
        jobs,
        "Windows Terminal",
        "Use portable Windows Terminal for workspace and project shells.",
        portstack::winterm::command,
    )?;
    Ok(panel)
}

fn optional_tool(
    ui: &Ui,
    panel: &Panel,
    jobs: &Jobs,
    name: &'static str,
    description: &str,
    command: fn(&Stack, &[&str]) -> Result<String>,
) -> naui::Result<()> {
    section(ui, panel, name)?;
    help(ui, panel, description)?;
    let bar = buttons(ui, panel)?;
    for (title, op) in [
        (format!("Check {name} installation"), "status"),
        (format!("Check {name} updates"), "check"),
        (format!("Install {name}"), "install"),
        (format!("Update {name}"), "update"),
    ] {
        let button = ui.button(&title)?;
        jobs.action(&button, format!("{title}…"), move |s| command(&s, &[op]));
        bar.append(&button);
    }
    Ok(())
}
