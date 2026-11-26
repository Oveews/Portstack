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
    fn action(
        &self,
        b: &Button,
        progress: &'static str,
        f: impl Fn(Stack) -> anyhow::Result<String> + Send + Sync + 'static,
    ) {
        let j = self.clone();
        let f = std::sync::Arc::new(f);
        b.on_click(move || {
            let f = f.clone();
            j.view.launch(&j.tx, progress, move |s| f(s))
        })
    }
}
pub fn manage(
    ui: &Ui,
    jobs: &Jobs,
    open: &Button,
    copy: &Button,
    id: Rc<dyn Fn() -> &'static str>,
) {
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
    let clipboard = ui.clipboard();
    let v = jobs.view.clone();
    copy.on_click(move || match v.stack.db_password(id()) {
        Ok(secret) => {
            let out = v.output.clone();
            clipboard.set_text(&secret, move |r| {
                out.set_text(if r.is_ok() {
                    "Database password copied."
                } else {
                    "Clipboard unavailable."
                })
            })
        }
        Err(e) => v.output.set_text(&format!("{e:#}")),
    });
}
pub fn dashboard(ui: &Ui, j: &Jobs) -> naui::Result<Panel> {
    let p = vpanel(ui, 12.)?;
    p.append(&label(ui, "Services", TextStyle::LargeTitle)?);
    let bulk = row(ui)?;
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
        bulk.append(&b)
    }
    p.append(&bulk);
    let grid = ui.grid()?;
    grid.set_spacing(10., 6.);
    grid.set_column_track(0, Track::FILL);
    let mut rows = Vec::new();
    for (i, (id, name)) in SERVICES.into_iter().enumerate() {
        let display = label(ui, name, TextStyle::Heading)?;
        let status = label(ui, "", TextStyle::Caption)?;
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
        grid.attach(&start, CellAt::new(2, i));
        grid.attach(&stop, CellAt::new(3, i));
        grid.attach(&restart, CellAt::new(4, i));
        rows.push((id, status, start, stop, restart));
    }
    p.append(&grid);
    let v = j.view.clone();
    let refresh = move || {
        let Ok(state) = v.stack.state() else { return };
        for (id, info, start, stop, restart) in &rows {
            let installed = state.active.contains_key(*id);
            let live = v.stack.live(id).ok().flatten().is_some();
            let free = !v.busy.get();
            info.set_text(&format!(
                "{}  ·  {}",
                if !installed {
                    "Available"
                } else if live {
                    "Running"
                } else {
                    "Stopped"
                },
                port(id).unwrap()
            ));
            info.set_color(if live {
                TextColor::Success
            } else {
                TextColor::Secondary
            });
            start.set_enabled(installed && !live && free);
            stop.set_enabled(live && free);
            restart.set_enabled(live && free);
        }
    };
    refresh();
    ui.tasks().every(Duration::from_secs(1), refresh);
    p.append(&ui.separator(Orientation::Horizontal)?);
    p.append(&label(ui, "Database manager", TextStyle::Heading)?);
    let db = row(ui)?;
    let engine = ui.combo_box()?;
    engine.set_items(&["MariaDB", "PostgreSQL", "MySQL"]);
    engine.set_selected(0);
    engine.set_accessible_label(Some("Database engine"));
    let open = ui.button("Open Adminer")?;
    let copy = ui.button("Copy password")?;
    manage(
        ui,
        j,
        &open,
        &copy,
        Rc::new({
            let e = engine.clone();
            move || DATABASES[e.selected().unwrap_or(0)]
        }),
    );
    db.append(&engine);
    db.append(&open);
    db.append(&copy);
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
    let j2 = j.clone();
    add.on_click(move || {
        let n = name.text();
        j2.view
            .launch(&j2.tx, "Creating project…", move |s| s.add_site(&n))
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
        let j = j.clone();
        let names = names.clone();
        let sel = selector.clone();
        b.on_click(move || {
            if let Some(host) = sel.selected().and_then(|i| names.borrow().get(i).cloned()) {
                j.view.launch(&j.tx, "Opening project…", move |s| {
                    s.start(id)?;
                    let url = format!("http://{host}:{}", port(id).unwrap());
                    tools::open_url(&url)?;
                    Ok(url)
                })
            }
        })
    }
    let stack = j.view.stack.clone();
    let refresh = move || match stack.sites() {
        Ok(sites) => {
            let hosts = sites.iter().map(|s| s.hostname.clone()).collect::<Vec<_>>();
            if *names.borrow() != hosts {
                selector.set_items(&hosts);
                if !hosts.is_empty() {
                    selector.set_selected(0)
                }
                *names.borrow_mut() = hosts;
            }
            let selected = selector.selected().and_then(|i| sites.get(i));
            root.set_text(
                &selected
                    .map(|s| s.document_root.display().to_string())
                    .unwrap_or_else(|| "No projects in www yet.".into()),
            );
            nginx.set_enabled(selected.is_some());
            apache.set_enabled(selected.is_some());
        }
        Err(e) => root.set_text(&e.to_string()),
    };
    refresh();
    ui.tasks().every(Duration::from_secs(2), refresh);
    Ok(p)
}
pub fn environment(ui: &Ui, j: &Jobs, auto: &naui::Checkbox) -> naui::Result<Panel> {
    let p = vpanel(ui, 12.)?;
    p.append(&label(ui, "Environment", TextStyle::LargeTitle)?);
    p.append(auto);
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
    let refresh = move || match tools::path_action("status") {
        Ok(s) => {
            let added = s == "added";
            add.set_enabled(!added);
            remove.set_enabled(added);
            status.set_text(if added{"Portable commands are on your user PATH."}else{"Make Portstack, Node, npm, npx, Python, PHP and database clients available in new terminals."});
        }
        Err(e) => status.set_text(&e.to_string()),
    };
    refresh();
    ui.tasks().every(Duration::from_secs(3), refresh);
    Ok(p)
}
pub fn terminal(ui: &Ui, j: &Jobs, selected: Rc<Cell<usize>>) -> naui::Result<Panel> {
    let p = vpanel(ui, 8.)?;
    p.append(&label(ui, "Workspace terminal", TextStyle::LargeTitle)?);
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
    let external = ui.button("Open full terminal")?;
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
        if selected.get() != 2 {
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
