#![windows_subsystem = "windows"]
#[path = "desktop/workspace.rs"]
mod workspace;
use naui::{
    Align, Button, ButtonRole, GridCell as CellAt, Label, List, ListItem, Orientation, Padding,
    Settings, Sizing, Stack as Panel, TextArea, TextColor, TextInput, TextStyle, Track, Ui,
};
use portstack::{
    Stack,
    catalog::{IDS, port},
    service::is_db,
};
use std::{cell::Cell, rc::Rc, time::Duration};
const NAMES: [&str; 8] = [
    "Node.js LTS",
    "Python",
    "PHP",
    "MariaDB",
    "PostgreSQL",
    "MySQL",
    "Apache HTTP Server",
    "nginx",
];
const DETAIL: [&str; 8] = [
    "JavaScript runtime with npm and npx",
    "Python interpreter and pip",
    "PHP development server",
    "Relational database",
    "Relational database",
    "Relational database",
    "HTTP server and PHP proxy",
    "HTTP server and PHP proxy",
];
#[derive(Clone)]
struct View {
    stack: Stack,
    selected: Rc<Cell<usize>>,
    busy: Rc<Cell<bool>>,
    title: Label,
    category: Label,
    status: Label,
    detail: Label,
    install: Button,
    check: Button,
    service: Button,
    logs: Button,
    db: Panel,
    db_actions: Vec<Button>,
    output: TextArea,
    name: TextInput,
}
impl View {
    fn id(&self) -> &'static str {
        IDS[self.selected.get()]
    }
    fn refresh(&self) {
        let i = self.selected.get();
        let id = IDS[i];
        self.title.set_text(NAMES[i]);
        self.category.set_text(DETAIL[i]);
        let state = match self.stack.state() {
            Ok(s) => s,
            Err(e) => {
                self.output.set_text(&format!("{e:#}"));
                return;
            }
        };
        let live = match self.stack.live(id) {
            Ok(r) => r.is_some(),
            Err(e) => {
                self.output.set_text(&format!("{e:#}"));
                return;
            }
        };
        let version = state.active.get(id);
        let free = !self.busy.get();
        self.status.set_text(&match version {
            None => "Available to install".into(),
            Some(v) => format!(
                "{}   ·   {v}",
                if live {
                    "Running"
                } else if port(id).is_some() {
                    "Stopped"
                } else {
                    "Installed"
                }
            ),
        });
        self.status
            .set_color(if live || version.is_some() && port(id).is_none() {
                TextColor::Success
            } else {
                TextColor::Secondary
            });
        self.detail.set_text(&if let Some(p) = port(id) {
            format!("Local endpoint   127.0.0.1:{p}")
        } else {
            "Available in the workspace terminal after installation.".into()
        });
        self.install.set_text(if version.is_some() {
            "Update package"
        } else {
            "Install package"
        });
        self.install.set_enabled(free && !live);
        self.check.set_enabled(free);
        self.service.set_text(if live {
            "Stop service"
        } else {
            "Start service"
        });
        self.service.set_visible(port(id).is_some());
        self.service.set_enabled(free && version.is_some());
        self.logs.set_visible(port(id).is_some());
        self.logs.set_enabled(free && version.is_some());
        self.db.set_visible(is_db(id));
        for b in &self.db_actions {
            b.set_enabled(free && live)
        }
    }
    fn launch(
        &self,
        tx: &naui::Sender<String>,
        message: &str,
        job: impl FnOnce(Stack) -> anyhow::Result<String> + Send + 'static,
    ) {
        if self.busy.replace(true) {
            return;
        }
        self.output.set_text(message);
        self.refresh();
        let stack = self.stack.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let message = job(stack).unwrap_or_else(|e| format!("{e:#}"));
            let _ = tx.send(message);
        });
    }
}
fn vpanel(ui: &Ui, spacing: f64) -> naui::Result<Panel> {
    let p = ui.stack(Orientation::Vertical)?;
    p.set_align(Align::Fill);
    p.set_spacing(spacing);
    Ok(p)
}
fn row(ui: &Ui) -> naui::Result<Panel> {
    let p = ui.stack(Orientation::Horizontal)?;
    p.set_spacing(8.);
    Ok(p)
}
fn label(ui: &Ui, text: &str, style: TextStyle) -> naui::Result<Label> {
    let l = ui.label(text)?;
    l.set_style(style);
    Ok(l)
}
fn build(ui: &Ui, stack: Stack) -> naui::Result<()> {
    let win = ui.window("Portstack", 1080., 820.)?;
    win.set_min_size(850., 620.);
    let root = ui.grid()?;
    root.set_padding(Padding::all(24.));
    root.set_spacing(26., 20.);
    root.set_column_track(0, Track::Fixed(186.));
    root.set_column_track(1, Track::FILL);
    root.set_row_track(1, Track::FILL);
    let banner = vpanel(ui, 2.)?;
    banner.append(&label(ui, "Portstack", TextStyle::Title)?);
    let location = label(ui, &stack.root.display().to_string(), TextStyle::Caption)?;
    location.set_color(TextColor::Secondary);
    location.set_selectable(true);
    location.set_wrap(true);
    banner.append(&location);
    root.attach(&banner, CellAt::new(0, 0));
    let controls = row(ui)?;
    let term = ui.button("Full terminal")?;
    let home = ui.button("Services")?;
    controls.append(&home);
    let auto = ui.checkbox("Auto-update installed packages")?;
    auto.set_checked(stack.state().map(|s| s.automatic).unwrap_or(false));
    auto.set_tooltip(Some(
        "On launch and every hour while Portstack is open. Running services are skipped.",
    ));
    controls.append(&term);

    root.attach(&controls, CellAt::new(1, 0));
    let nav = vpanel(ui, 8.)?;
    nav.append(&label(ui, "Workspace", TextStyle::Heading)?);
    let list: List = ui.list()?;
    list.set_items(
        &["Services", "Project sites", "Terminal", "Environment"]
            .into_iter()
            .chain(NAMES)
            .map(ListItem::new)
            .collect::<Vec<_>>(),
    );
    list.set_selected(0);
    list.set_accessible_label(Some("Workspace navigation"));
    nav.append(&list);
    let sidebar = ui.scroll()?;
    sidebar.set_child(&nav);
    root.attach(&sidebar, CellAt::new(0, 1));
    let right = vpanel(ui, 13.)?;
    let title = label(ui, NAMES[0], TextStyle::LargeTitle)?;
    let category = ui.label(DETAIL[0])?;
    category.set_color(TextColor::Secondary);
    let heading = vpanel(ui, 3.)?;
    heading.append(&title);
    heading.append(&category);
    right.append(&heading);
    let info = vpanel(ui, 4.)?;
    let status = label(ui, "", TextStyle::Heading)?;
    let detail = ui.label("")?;
    info.append(&status);
    info.append(&detail);
    right.append(&info);
    let actions = ui.flow()?;
    actions.set_spacing(8., 8.);
    let install = ui.button("Install package")?;
    install.set_role(ButtonRole::Primary);
    let check = ui.button("Check release")?;
    let service = ui.button("Start service")?;
    let logs = ui.button("View log")?;
    for b in [&install, &check, &service, &logs] {
        actions.append(b)
    }
    right.append(&actions);
    let db = vpanel(ui, 8.)?;
    db.append(&ui.separator(Orientation::Horizontal)?);
    db.append(&label(ui, "Database tools", TextStyle::Heading)?);
    let name = ui.text_input("")?;
    name.set_placeholder("Database name");
    name.set_accessible_label(Some("Database name"));
    db.append(&name);
    let db_row = row(ui)?;
    let db_actions = vec![
        ui.button("List databases")?,
        ui.button("Create database")?,
        ui.button("Back up database")?,
    ];
    for b in &db_actions {
        db_row.append(b)
    }
    db.append(&db_row);
    right.append(&db);
    let shell = vpanel(ui, 12.)?;
    let activity = vpanel(ui, 6.)?;
    activity.append(&ui.separator(Orientation::Horizontal)?);
    activity.append(&label(ui, "Activity", TextStyle::Heading)?);
    let output = ui.text_area("")?;
    output.set_placeholder("Package actions and service output appear here.");
    output.set_read_only(true);
    output.set_accessible_label(Some("Activity"));
    output.set_sizing(Sizing::new().min_height(112.).max_height(230.));
    activity.append(&output);
    let scroll = ui.scroll()?;
    scroll.set_child(&shell);
    root.attach(&scroll, CellAt::new(1, 1));
    let v = View {
        stack,
        selected: Rc::new(Cell::new(0)),
        busy: Rc::new(Cell::new(false)),
        title,
        category,
        status,
        detail,
        install,
        check,
        service,
        logs,
        db,
        db_actions,
        output,
        name,
    };
    let tx = ui.tasks().channel({
        let v = v.clone();
        move |msg: String| {
            v.busy.set(false);
            v.output.set_text(&msg);
            v.refresh()
        }
    });
    let selected = Rc::new(Cell::new(0usize));
    let jobs = workspace::Jobs {
        view: v.clone(),
        tx: tx.clone(),
    };
    let dashboard = workspace::dashboard(ui, &jobs)?;
    let sites = workspace::sites(ui, &jobs)?;
    let terminal = workspace::terminal(ui, &jobs, selected.clone())?;
    let environment = workspace::environment(ui, &jobs, &auto)?;
    let pages = vec![dashboard, sites, terminal, environment, right];
    for (i, p) in pages.iter().enumerate() {
        p.set_visible(i == 0);
        shell.append(p)
    }
    shell.append(&activity);
    let tools = row(ui)?;
    let open = ui.button("Open Adminer")?;
    let copy = ui.button("Copy password")?;
    tools.append(&open);
    tools.append(&copy);
    v.db.append(&tools);
    workspace::manage(
        ui,
        &jobs,
        &open,
        &copy,
        Rc::new({
            let v = v.clone();
            move || v.id()
        }),
    );
    list.on_select({
        let v = v.clone();
        let selected = selected.clone();
        move |sel| {
            if let Some(&i) = sel.first() {
                selected.set(i);
                for (j, p) in pages.iter().enumerate() {
                    p.set_visible(j == i.min(4))
                }
                if i >= 4 {
                    v.selected.set(i - 4);
                    v.refresh()
                }
            }
        }
    });
    home.on_click({
        let list = list.clone();
        move || list.select(0)
    });
    term.on_click({
        let v = v.clone();
        move || {
            if let Err(e) = v.stack.shell(true) {
                v.output.set_text(&format!("{e:#}"))
            }
        }
    });
    v.install.on_click({
        let v = v.clone();
        let tx = tx.clone();
        move || {
            let id = v.id();
            v.launch(&tx, &format!("Fetching and verifying {id}…"), move |s| {
                s.install(id, false)
            })
        }
    });
    v.check.on_click({
        let v = v.clone();
        let tx = tx.clone();
        move || {
            let id = v.id();
            v.launch(&tx, &format!("Checking {id}…"), move |s| {
                let c = s.check(id)?;
                Ok(format!(
                    "Latest {id} release   {}\nInstalled   {}\n\n{}",
                    c["latest"].as_str().unwrap_or(""),
                    c["installed"].as_str().unwrap_or("None"),
                    c["source"].as_str().unwrap_or("")
                ))
            })
        }
    });
    v.service.on_click({
        let v = v.clone();
        let tx = tx.clone();
        move || {
            let id = v.id();
            let running = v.stack.live(id).ok().flatten().is_some();
            v.launch(
                &tx,
                &format!("{} {id}…", if running { "Stopping" } else { "Starting" }),
                move |s| if running { s.stop(id) } else { s.start(id) },
            )
        }
    });
    v.logs.on_click({
        let v = v.clone();
        move || {
            v.output.set_text(
                &v.stack
                    .log_tail(v.id())
                    .unwrap_or_else(|e| format!("{e:#}")),
            )
        }
    });
    for (b, action) in v.db_actions.iter().zip(["list", "create", "backup"]) {
        let v = v.clone();
        let tx = tx.clone();
        b.on_click(move || {
            let id = v.id();
            let name = v.name.text();
            v.launch(&tx, &format!("{id} · {action}…"), move |s| {
                s.db(action, id, Some(&name))
            })
        })
    }
    auto.on_toggle({
        let v = v.clone();
        let tx = tx.clone();
        let auto = auto.clone();
        move |on| {
            if let Err(e) = v.stack.automatic(on) {
                v.output.set_text(&format!("{e:#}"));
                auto.set_checked(v.stack.state().is_ok_and(|s| s.automatic));
                return;
            }
            if on {
                v.launch(&tx, "Checking installed packages…", |s| {
                    let m = s.maintain()?;
                    Ok(if m.is_empty() {
                        "No installed packages to update.".into()
                    } else {
                        m.join("\n")
                    })
                })
            }
        }
    });
    let maintain = {
        let v = v.clone();
        let tx = tx.clone();
        move || {
            if !v.busy.get() && v.stack.state().is_ok_and(|s| s.automatic) {
                v.launch(&tx, "Checking installed packages…", |s| {
                    let m = s.maintain()?;
                    Ok(if m.is_empty() {
                        "No installed packages to update.".into()
                    } else {
                        m.join("\n")
                    })
                })
            }
        }
    };
    maintain();
    ui.tasks().every(Duration::from_secs(3600), maintain);
    ui.tasks().every(Duration::from_secs(3), {
        let v = v.clone();
        move || v.refresh()
    });
    v.refresh();
    win.set_child(&root);
    win.show();
    Ok(())
}
fn main() {
    let result = (|| -> anyhow::Result<()> {
        let s = Stack::open()?;
        naui::run(Settings::new("Portstack"), move |ui| build(&ui, s))?;
        Ok(())
    })();
    if let Err(e) = result {
        let msg = format!("Portstack could not open.\n\n{e:#}\0")
            .encode_utf16()
            .collect::<Vec<_>>();
        let title = "Portstack\0".encode_utf16().collect::<Vec<_>>();
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                msg.as_ptr(),
                title.as_ptr(),
                0x10,
            );
        }
        std::process::exit(1);
    }
}
