use super::*;
use portstack::{terminal::Terminal, tools};
use std::cell::RefCell;
const DATABASES: [&str; 3] = ["mariadb", "postgres", "mysql"];
const SERVICES: [(&str, &str); 6] = [
    ("php", "PHP"),
    ("mariadb", "MariaDB"),
    ("postgres", "PostgreSQL"),
    ("mysql", "MySQL"),
    ("apache", "Apache"),
    ("nginx", "nginx"),
];

#[derive(Clone)]
pub struct Jobs {
    pub view: View,
    pub tx: naui::Sender<String>,
}
impl Jobs {
    pub fn action(
        &self,
        b: &Button,
        progress: impl Into<String>,
        f: impl Fn(Stack) -> anyhow::Result<String> + Send + Sync + 'static,
    ) {
        self.view.gate(b);
        let j = self.clone();
        let progress = progress.into();
        let f = std::sync::Arc::new(f);
        b.on_click(move || {
            let f = f.clone();
            j.view.launch(&j.tx, &progress, move |s| f(s))
        })
    }
}
pub fn manage(
    ui: &Ui,
    jobs: &Jobs,
    actions: &naui::Flow,
    id: Rc<dyn Fn() -> &'static str>,
    pages: impl IntoIterator<Item = usize>,
) -> naui::Result<()> {
    let open = ui.button("Open Adminer")?;
    let heidi = ui.button("Open HeidiSQL")?;
    let copy = ui.button("Copy password")?;
    for button in [&open, &heidi, &copy] {
        jobs.view.gate(button);
        actions.append(button);
    }
    let j = jobs.clone();
    let get = id.clone();
    open.set_tooltip(Some(
        "Start PHP and the selected database, then open Adminer in your browser.",
    ));
    open.on_click(move || {
        let id = get();
        j.view.launch(&j.tx, "Opening Adminer…", move |s| {
            let url = s.adminer_url(id)?;
            tools::open_url(&url)?;
            Ok(format!(
                "Adminer opened for {id}. Use Copy password to sign in."
            ))
        })
    });
    let state = Rc::new(Cell::new(None));
    let refresh = Rc::new({
        let view = jobs.view.clone();
        let button = heidi.clone();
        let state = state.clone();
        move || {
            let installed = portstack::heidi::is_installed(&view.stack).ok();
            if state.get() != installed {
                state.set(installed);
                button.set_text(if installed == Some(false) {
                    "Install and open HeidiSQL"
                } else {
                    "Open HeidiSQL"
                });
            }
            button.set_tooltip(Some(match installed {
                Some(false) => "Download portable HeidiSQL, start the selected database, and open its login prompt.",
                Some(true) => "Start the selected database and open its login prompt in portable HeidiSQL.",
                None => "Check the HeidiSQL installation in Updates and tools.",
            }));
            button.set_enabled(installed.is_some() && !view.busy.get());
        }
    });
    for page in pages {
        let refresh = refresh.clone();
        jobs.view.bind_refresh(page, move || refresh());
    }
    let j = jobs.clone();
    let get = id.clone();
    heidi.on_click(move || {
        let engine = get();
        let install = state.get() == Some(false);
        let progress = if install {
            "Installing and opening HeidiSQL…"
        } else {
            "Opening HeidiSQL…"
        };
        j.view.launch(&j.tx, progress, move |s| {
            if install && !portstack::heidi::is_installed(&s)? {
                portstack::heidi::command(&s, &["install"])?;
            }
            portstack::heidi::command(&s, &["launch", engine])
        })
    });
    let clipboard = ui.clipboard();
    let v = jobs.view.clone();
    copy.on_click(move || match v.stack.db_password(id()) {
        Ok(secret) => {
            let v = v.clone();
            let page = v.page.get();
            clipboard.set_text(&secret, move |r| {
                v.report(
                    page,
                    if r.is_ok() {
                        "Database password copied."
                    } else {
                        "Clipboard unavailable."
                    },
                )
            })
        }
        Err(e) => v.report(v.page.get(), &format!("{e:#}")),
    });
    Ok(())
}
pub fn dashboard(ui: &Ui, j: &Jobs) -> naui::Result<Panel> {
    let p = vpanel(ui, 12.)?;
    p.append(&label(ui, "Services", TextStyle::LargeTitle)?);
    let bulk = row(ui)?;
    let mut bulk_actions = Vec::new();
    for (text, op) in [
        ("Start all", "start"),
        ("Stop all", "stop"),
        ("Restart running", "restart"),
    ] {
        let b = ui.button(text)?;
        if op == "start" {
            b.set_role(ButtonRole::Primary)
        }
        j.action(&b, "Updating services…", move |s| s.group(op));
        bulk.append(&b);
        bulk_actions.push(b)
    }
    p.append(&bulk);
    let grid = ui.grid()?;
    grid.set_spacing(10., 6.);
    grid.set_column_track(0, Track::FILL);
    let mut rows = Vec::new();
    for (i, (id, name)) in SERVICES.into_iter().enumerate() {
        let display = label(ui, name, TextStyle::Heading)?;
        let status = label(ui, "", TextStyle::Caption)?;
        let install = ui.button("Install")?;
        install.set_accessible_label(Some(&format!("Install {name}")));
        j.action(&install, "Installing package…", move |s| {
            s.install(id, false)
        });
        let start = ui.button("Start")?;
        let stop = ui.button("Stop")?;
        let restart = ui.button("Restart")?;
        for (b, op) in [(&start, "Start"), (&stop, "Stop"), (&restart, "Restart")] {
            b.set_accessible_label(Some(&format!("{op} {name}")));
            b.set_tooltip(Some(&format!("{op} {name}")));
        }
        j.action(&start, "Starting service…", move |s| s.start(id));
        j.action(&stop, "Stopping service…", move |s| s.stop(id));
        j.action(&restart, "Restarting service…", move |s| s.restart(id));
        grid.attach(&display, CellAt::new(0, i));
        grid.attach(&status, CellAt::new(1, i));
        let primary = row(ui)?;
        primary.append(&install);
        primary.append(&start);
        grid.attach(&primary, CellAt::new(2, i));
        grid.attach(&stop, CellAt::new(3, i));
        grid.attach(&restart, CellAt::new(4, i));
        rows.push((id, status, install, start, stop, restart));
    }
    p.append(&grid);
    let v = j.view.clone();
    let previous = RefCell::new(Vec::new());
    let generation = Cell::new(0);
    let refresh = move || {
        let state = match v.stack.state() {
            Ok(state) => state,
            Err(e) => {
                v.banner
                    .set_text(&format!("Could not read service status · {e}"));
                v.banner.set_visible(true);
                return;
            }
        };
        let ports = match v.stack.service_ports() {
            Ok(ports) => ports,
            Err(e) => {
                v.banner
                    .set_text(&format!("Could not read service ports · {e}"));
                v.banner.set_visible(true);
                return;
            }
        };
        let free = !v.busy.get();
        let mut snapshot = Vec::with_capacity(rows.len());
        for (id, ..) in &rows {
            let installed = state.active.contains_key(*id);
            let live = installed && v.stack.live(id).is_ok_and(|p| p.is_some());
            snapshot.push((installed, live, free, ports.get(*id).copied()));
        }
        if generation.replace(v.generation.get()) == v.generation.get()
            && *previous.borrow() == snapshot
        {
            return;
        }
        let stopped = snapshot
            .iter()
            .any(|(installed, live, ..)| *installed && !live);
        let running = snapshot.iter().any(|(_, live, ..)| *live);
        for (i, b) in bulk_actions.iter().enumerate() {
            b.set_enabled(free && if i == 0 { stopped } else { running });
        }
        for ((id, info, install, start, stop, restart), &(installed, live, _, endpoint)) in
            rows.iter().zip(&snapshot)
        {
            info.set_text(&format!(
                "{}  ·  {}",
                if !installed {
                    "Available"
                } else if live {
                    "Running"
                } else {
                    "Stopped"
                },
                endpoint.or_else(|| port(id)).unwrap()
            ));
            info.set_color(if live {
                TextColor::Success
            } else {
                TextColor::Secondary
            });
            install.set_visible(!installed);
            install.set_enabled(!installed && free);
            start.set_visible(installed);
            start.set_enabled(installed && !live && free);
            stop.set_enabled(live && free);
            restart.set_enabled(live && free);
        }
        *previous.borrow_mut() = snapshot;
    };
    j.view.bind_refresh(0, refresh);
    p.append(&ui.separator(Orientation::Horizontal)?);
    p.append(&label(ui, "Database manager", TextStyle::Heading)?);
    let db = ui.flow()?;
    db.set_spacing(8., 8.);
    let engine = ui.combo_box()?;
    engine.set_items(&["MariaDB", "PostgreSQL", "MySQL"]);
    engine.set_selected(0);
    engine.set_accessible_label(Some("Database engine"));
    db.append(&engine);
    manage(
        ui,
        j,
        &db,
        Rc::new({
            let e = engine.clone();
            move || DATABASES[e.selected().unwrap_or(0)]
        }),
        [0],
    )?;
    p.append(&db);
    Ok(p)
}
pub fn sites(ui: &Ui, j: &Jobs) -> naui::Result<Panel> {
    let p = vpanel(ui, 10.)?;
    p.append(&label(ui, "Project sites", TextStyle::LargeTitle)?);
    let hint = ui.label(
        "Folders in www become .localhost sites. A public folder becomes the site’s document root.",
    )?;
    hint.set_wrap(true);
    p.append(&hint);
    let impact = ui.label("Checking which web servers would restart…")?;
    impact.set_wrap(true);
    p.append(&impact);
    let preferred: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    let name = ui.text_input("")?;
    name.set_placeholder("Project name, e.g. shop");
    name.set_accessible_label(Some("Project name"));
    p.append(&name);
    let r = row(ui)?;
    let add = ui.button("Add project")?;
    let apply = ui.button("Apply folder changes")?;
    r.append(&add);
    r.append(&apply);
    p.append(&r);
    j.view.gate(&add);
    let pick_created = preferred.clone();
    let j2 = j.clone();
    add.on_click(move || {
        let n = name.text();
        let pick = pick_created.clone();
        j2.view.launch(&j2.tx, "Creating project…", move |s| {
            let result = s.add_site(&n)?;
            *pick.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(format!("{}.localhost", n.to_ascii_lowercase()));
            Ok(result)
        })
    });
    j.action(&apply, "Applying hostnames…", |s| s.apply_sites());
    let selector = ui.combo_box()?;
    selector.set_accessible_label(Some("Project hostname"));
    p.append(&selector);
    let root = ui.label("")?;
    root.set_selectable(true);
    root.set_wrap(true);
    p.append(&root);
    let r = row(ui)?;
    let nginx = ui.button("Open with nginx")?;
    let apache = ui.button("Open with Apache")?;
    r.append(&nginx);
    r.append(&apache);
    p.append(&r);
    let names = Rc::new(RefCell::new(Vec::<String>::new()));
    for (b, id) in [(&nginx, "nginx"), (&apache, "apache")] {
        j.view.gate(b);
        let j = j.clone();
        let names = names.clone();
        let sel = selector.clone();
        b.on_click(move || {
            if let Some(host) = sel.selected().and_then(|i| names.borrow().get(i).cloned()) {
                j.view.launch(&j.tx, "Opening project…", move |s| {
                    s.start(id)?;
                    let port = s
                        .service_port(id)?
                        .ok_or_else(|| anyhow::anyhow!("No configured port for {id}"))?;
                    let url = format!("http://{host}:{port}");
                    tools::open_url(&url)?;
                    Ok(url)
                })
            }
        })
    }
    let view = j.view.clone();
    let stack = view.stack.clone();
    let pending = Rc::new(Cell::new(false));
    let reading = pending.clone();
    let result_nginx = nginx.clone();
    let result_apache = apache.clone();
    let displayed = names.clone();
    let requested = preferred.clone();
    type SitesSnapshot = anyhow::Result<(Vec<portstack::sites::Site>, Vec<&'static str>)>;
    let updates = ui.tasks().channel(move |(before, snapshot): (Option<String>, SitesSnapshot)| {
        reading.set(false);
        if view.page.get() != SITES { return; }
        match snapshot {
        Ok((sites, running)) => {
            let impact_text = if running.is_empty() {
                "Adding or applying projects will update the site list. No managed web servers are running.".to_owned()
            } else {
                format!("Adding or applying projects will restart {}.", running.join(" and "))
            };
            if impact.text() != impact_text { impact.set_text(&impact_text); }
            let hosts = sites.iter().map(|s| s.hostname.clone()).collect::<Vec<_>>();
            let mut target = preferred.lock().unwrap_or_else(|e| e.into_inner());
            if target.as_ref().is_some_and(|host| Some(host) != before.as_ref() && !hosts.contains(host)) { return; }
            let created = target.take();
            drop(target);
            let changed = *names.borrow() != hosts;
            if changed || created.is_some() {
                let keep = created.or_else(|| {
                    selector
                        .selected()
                        .and_then(|i| names.borrow().get(i).cloned())
                });
                if changed {
                    selector.set_items(&hosts);
                }
                if !hosts.is_empty() {
                    let index = keep
                        .and_then(|h| hosts.iter().position(|s| s == &h))
                        .unwrap_or(0);
                    selector.set_selected(index)
                }
                *names.borrow_mut() = hosts;
            }
            let selected = selector.selected().and_then(|i| sites.get(i));
            let path = selected
                .map(|s| s.document_root.display().to_string())
                .unwrap_or_else(|| "No projects in www yet.".into());
            if root.text() != path {
                root.set_text(&path);
            }
            let enabled = selected.is_some() && !view.busy.get();
            result_nginx.set_enabled(enabled);
            result_apache.set_enabled(enabled);
        }
        Err(e) => {
            root.set_text(&format!("{e:#}"));
            result_nginx.set_enabled(false);
            result_apache.set_enabled(false);
        }
        }
    });
    j.view.bind_refresh(SITES, move || {
        let before = requested.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if before.is_some() || displayed.borrow().is_empty() {
            nginx.set_enabled(false);
            apache.set_enabled(false);
        }
        if pending.replace(true) {
            return;
        }
        let stack = stack.clone();
        let updates = updates.clone();
        std::thread::spawn(move || {
            let snapshot = (|| {
                let sites = stack.sites()?;
                let mut running = Vec::new();
                for (id, name) in [("apache", "Apache"), ("nginx", "nginx")] {
                    if stack.live(id)?.is_some() {
                        running.push(name);
                    }
                }
                Ok((sites, running))
            })();
            let _ = updates.send((before, snapshot));
        });
    });
    Ok(p)
}
pub fn environment(ui: &Ui, j: &Jobs, auto: &naui::Checkbox) -> naui::Result<Panel> {
    let p = vpanel(ui, 12.)?;
    p.append(&label(ui, "Environment", TextStyle::LargeTitle)?);
    p.append(auto);
    let cadence = ui.label("Checks on launch and hourly while Portstack is open. Running services keep their current version.")?;
    cadence.set_wrap(true);
    p.append(&cadence);
    p.append(&ui.separator(Orientation::Horizontal)?);
    p.append(&label(ui, "User PATH", TextStyle::Heading)?);
    let status = ui.label("")?;
    status.set_wrap(true);
    p.append(&status);
    let r = row(ui)?;
    let add = ui.button("Add to user PATH")?;
    let remove = ui.button("Remove from user PATH")?;
    r.append(&add);
    r.append(&remove);
    p.append(&r);
    j.action(&add, "Adding portable commands…", |_| {
        tools::path_action("add")
    });
    j.action(&remove, "Removing portable commands…", |_| {
        tools::path_action("remove")
    });
    let auto = auto.clone();
    let view = j.view.clone();
    let refresh = move || match tools::path_action("status") {
        Ok(s) => {
            let added = s == "added";
            let free = !view.busy.get();
            auto.set_enabled(free);
            add.set_enabled(!added && free);
            remove.set_enabled(added && free);
            let message = if added {
                "Portable commands are on your user PATH."
            } else {
                "Make Portstack, Node, npm, npx, Python, PHP and database clients available in new terminals."
            };
            if status.text() != message {
                status.set_text(message);
            }
        }
        Err(e) => status.set_text(&e.to_string()),
    };
    j.view.bind_refresh(ENVIRONMENT, refresh);
    Ok(p)
}
pub fn agents(ui: &Ui, jobs: &Jobs) -> naui::Result<Panel> {
    use portstack::agents::command;
    let p = vpanel(ui, 10.)?;
    p.append(&label(ui, "Agent connections", TextStyle::LargeTitle)?);
    let install = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_owned()))
        .unwrap_or_else(|| jobs.view.stack.root.clone());
    let executable = install.join("portstack.exe");
    let details = ui.label(&format!(
        "MCP over standard input and output\n\"{}\" mcp",
        executable.display()
    ))?;
    details.set_wrap(true);
    details.set_selectable(true);
    p.append(&details);
    let explain = ui.label("Register the server and its skills with Codex. Choose read-only access for inspection, or full access for agents that should manage the workspace.")?;
    explain.set_wrap(true);
    p.append(&explain);
    let actions = ui.flow()?;
    actions.set_spacing(8., 8.);
    for (title, progress, action) in [
        (
            "Check Codex registration",
            "Checking Codex registration…",
            "status",
        ),
        ("Test MCP connection", "Testing the MCP connection…", "test"),
        (
            "Register read-only",
            "Registering read-only access in Codex…",
            "register-readonly",
        ),
        (
            "Register with Codex",
            "Registering Portstack and skills with Codex…",
            "register",
        ),
    ] {
        let b = ui.button(title)?;
        jobs.action(&b, progress, move |s| command(&s, action));
        actions.append(&b);
    }
    p.append(&actions);
    let config = ui.flow()?;
    config.set_spacing(8., 8.);
    for (name, action) in [
        ("Copy JSON configuration", "json"),
        ("Copy TOML configuration", "toml"),
    ] {
        let button = ui.button(name)?;
        let clipboard = ui.clipboard();
        let view = jobs.view.clone();
        button.on_click(move || match command(&view.stack, action) {
            Ok(snippet) => {
                let v = view.clone();
                clipboard.set_text(&snippet, move |result| {
                    v.report(
                        AGENTS,
                        if result.is_ok() {
                            "Configuration copied."
                        } else {
                            "Clipboard unavailable."
                        },
                    )
                });
            }
            Err(e) => view.report(AGENTS, &format!("{e:#}")),
        });
        config.append(&button);
    }
    let skills = ui.button("Open bundled skills")?;
    jobs.action(&skills, "Opening bundled skills…", |s| {
        let path = command(&s, "skills")?;
        tools::open_url(&path)?;
        Ok(path)
    });
    config.append(&skills);
    p.append(&config);
    p.append(&ui.separator(Orientation::Horizontal)?);
    p.append(&label(ui, "Folder permissions", TextStyle::Heading)?);
    let scope = if install == jobs.view.stack.root {
        install.display().to_string()
    } else {
        format!(
            "the installation at {} and the workspace at {}",
            install.display(),
            jobs.view.stack.root.display()
        )
    };
    let hint = ui.label(&format!("After extracting or moving Portstack, check access to {scope}. Restrict folder access saves current permissions and limits access to your Windows account, Administrators and SYSTEM. Restore reapplies the permissions saved for this location."))?;
    hint.set_wrap(true);
    p.append(&hint);
    let permissions = ui.flow()?;
    permissions.set_spacing(8., 8.);
    for (title, action, progress) in [
        (
            "Check folder access",
            "permissions",
            "Checking folder permissions…",
        ),
        (
            "Restrict folder access",
            "protect",
            "Saving and restricting folder permissions…",
        ),
        (
            "Restore saved permissions",
            "restore",
            "Restoring folder permissions…",
        ),
    ] {
        let b = ui.button(title)?;
        jobs.action(&b, progress, move |s| command(&s, action));
        permissions.append(&b);
    }
    p.append(&permissions);
    Ok(p)
}
pub fn terminal(ui: &Ui, j: &Jobs, selected: Rc<Cell<usize>>) -> naui::Result<Panel> {
    let p = vpanel(ui, 8.)?;
    p.append(&label(ui, "Workspace terminal", TextStyle::LargeTitle)?);
    let host = ui.label("Open interactive terminal and Project terminal use portable Windows Terminal when installed. Manage it in Updates and tools.")?;
    host.set_wrap(true);
    host.set_color(TextColor::Secondary);
    p.append(&host);
    let screen = ui.text_area("")?;
    screen.set_read_only(true);
    screen.set_accessible_label(Some("Terminal screen"));
    screen.set_sizing(Sizing::fill_width().min_height(230.).max_height(340.));
    p.append(&screen);
    let line = ui.text_input("")?;
    line.set_placeholder("Enter a command");
    line.set_accessible_label(Some("Shell command"));
    p.append(&line);
    let bar = row(ui)?;
    let send = ui.button("Run")?;
    let cancel = ui.button("Ctrl+C")?;
    let fresh = ui.button("New session")?;
    let external = ui.button("Open interactive terminal")?;
    for b in [&send, &cancel, &fresh, &external] {
        bar.append(b)
    }
    p.append(&bar);
    let session = Rc::new(RefCell::new(None::<Terminal>));
    let initialized = Rc::new(Cell::new(false));
    let start = Rc::new({
        let session = session.clone();
        let stack = j.view.stack.clone();
        let screen = screen.clone();
        let init = initialized.clone();
        move || {
            init.set(true);
            match Terminal::open(&stack) {
                Ok(t) => *session.borrow_mut() = Some(t),
                Err(e) => screen.set_text(&format!("{e:#}")),
            }
        }
    });
    let submit = Rc::new({
        let session = session.clone();
        let line = line.clone();
        let screen = screen.clone();
        move || {
            if let Some(t) = session.borrow_mut().as_mut() {
                let command = line.text();
                match t.send(format!("{command}\r").as_bytes()) {
                    Ok(()) => line.set_text(""),
                    Err(e) => screen.set_text(&e.to_string()),
                }
            }
        }
    });
    send.on_click({
        let f = submit.clone();
        move || f()
    });
    line.on_submit(move |_| submit());
    cancel.on_click({
        let session = session.clone();
        move || {
            if let Some(t) = session.borrow_mut().as_mut() {
                let _ = t.send(&[3]);
            }
        }
    });
    fresh.on_click({
        let start = start.clone();
        let session = session.clone();
        move || {
            if session.borrow_mut().as_mut().is_none_or(|t| t.ended()) {
                start()
            }
        }
    });
    j.action(&external, "Opening terminal…", |s| {
        s.shell(true)?;
        Ok("Opened the workspace terminal.".into())
    });
    ui.tasks().every(Duration::from_millis(200), move || {
        if selected.get() != TERMINAL {
            return;
        }
        if !initialized.get() {
            start()
        }
        if let Some(t) = session.borrow_mut().as_mut() {
            let text = t.screen();
            if screen.text() != text {
                screen.set_text(&text)
            }
            fresh.set_enabled(t.ended());
        }
    });
    Ok(p)
}
