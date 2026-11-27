#![windows_subsystem = "windows"]
#[path = "desktop/development.rs"]
mod development;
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
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
const WORKSPACE: [&str; 8] = [
    "Services",
    "Projects",
    "Project sites",
    "Terminal",
    "Database backups",
    "Environment",
    "Updates and tools",
    "Agent connections",
];
const PROJECTS: usize = 1;
const SITES: usize = 2;
const TERMINAL: usize = 3;
const BACKUPS: usize = 4;
const ENVIRONMENT: usize = 5;
const AGENTS: usize = 7;
const PACKAGES: usize = WORKSPACE.len();
type Refresh = Rc<dyn Fn()>;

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
    page: Rc<Cell<usize>>,
    hooks: Rc<RefCell<Vec<(usize, Refresh)>>>,
    busy_buttons: Rc<RefCell<Vec<Button>>>,
    banner: Label,
    result_link: Button,
    recent: Rc<RefCell<VecDeque<(usize, String, String)>>>,
    history: TextArea,
    active_job: Rc<RefCell<Option<(usize, String)>>>,
    generation: Rc<Cell<u64>>,
    last_package: Rc<RefCell<Option<(usize, Option<String>, Option<u16>, bool, bool)>>>,
}
impl View {
    fn id(&self) -> &'static str {
        IDS[self.selected.get()]
    }
    fn bind_refresh(&self, page: usize, callback: impl Fn() + 'static) {
        self.hooks.borrow_mut().push((page, Rc::new(callback)));
    }
    fn gate(&self, button: &Button) {
        self.busy_buttons.borrow_mut().push(button.clone());
    }
    fn refresh_page(&self) {
        let page = self.page.get();
        if page >= PACKAGES {
            self.refresh_package();
        }
        for (index, callback) in self.hooks.borrow().iter() {
            if *index == page {
                callback();
            }
        }
    }
    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.generation.set(self.generation.get().wrapping_add(1));
        for button in self.busy_buttons.borrow().iter() {
            button.set_enabled(!busy);
        }
        self.refresh_page();
    }
    fn report(&self, page: usize, message: &str) {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let name = if page < PACKAGES {
            WORKSPACE[page]
        } else {
            NAMES[page - PACKAGES]
        };
        let heading = format!(
            "{:02}:{:02}:{:02} UTC · {name}",
            seconds / 3600 % 24,
            seconds / 60 % 60,
            seconds % 60
        );
        let mut recent = self.recent.borrow_mut();
        recent.push_front((page, heading, message.chars().take(16000).collect()));
        recent.truncate(16);
        let text = recent
            .iter()
            .map(|(_, title, text)| format!("{title}\n{text}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        self.history.set_text(&text);
        drop(recent);
        self.show_result();
    }
    fn show_result(&self) {
        let recent = self.recent.borrow();
        let message = recent.iter().find(|(p, _, _)| *p == self.page.get());
        self.output.set_visible(message.is_some());
        self.result_link.set_visible(message.is_some());
        if let Some((_, _, message)) = message {
            self.output.set_text(message);
        }
    }
    fn refresh_package(&self) {
        let i = self.selected.get();
        let id = IDS[i];
        let state = match self.stack.state() {
            Ok(s) => s,
            Err(e) => {
                self.output.set_visible(true);
                self.output.set_text(&format!("{e:#}"));
                self.last_package.borrow_mut().take();
                return;
            }
        };
        let version = state.active.get(id);
        let live = match if version.is_some() && port(id).is_some() {
            self.stack.live(id)
        } else {
            Ok(None)
        } {
            Ok(r) => r.is_some(),
            Err(e) => {
                self.output.set_visible(true);
                self.output.set_text(&format!("{e:#}"));
                self.last_package.borrow_mut().take();
                return;
            }
        };
        let free = !self.busy.get();
        let endpoint = match self.stack.service_port(id) {
            Ok(port) => port,
            Err(e) => {
                self.output.set_visible(true);
                self.output.set_text(&format!("{e:#}"));
                return;
            }
        };
        let snapshot = (i, version.cloned(), endpoint, live, free);
        if self.last_package.borrow().as_ref() == Some(&snapshot) {
            return;
        }
        *self.last_package.borrow_mut() = Some(snapshot);
        self.title.set_text(NAMES[i]);
        self.category.set_text(DETAIL[i]);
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
        self.detail.set_text(&if let Some(p) = endpoint {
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
        if self.busy.get() {
            return;
        }
        self.banner.set_text(message);
        self.banner.set_visible(true);
        *self.active_job.borrow_mut() =
            Some((self.page.get(), message.trim_end_matches('…').to_owned()));
        self.set_busy(true);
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
    let progress = ui.label("")?;
    progress.set_wrap(true);
    progress.set_accessible_label(Some("Current operation"));
    progress.set_visible(false);
    let header = row(ui)?;
    let result_link = ui.button("View action result")?;
    result_link.set_visible(false);
    header.append(&progress);
    header.append(&result_link);
    root.attach(&header, CellAt::new(1, 0));
    let auto = ui.checkbox("Auto-update installed packages")?;
    auto.set_checked(stack.state().map(|s| s.automatic).unwrap_or(false));
    let nav = vpanel(ui, 8.)?;
    let list: List = ui.list()?;
    let packages: List = ui.list()?;
    for (title, names, target) in [
        ("Workspace", WORKSPACE.as_slice(), &list),
        ("Packages", NAMES.as_slice(), &packages),
    ] {
        nav.append(&label(ui, title, TextStyle::Heading)?);
        target.set_items(&names.iter().map(|n| ListItem::new(*n)).collect::<Vec<_>>());
        target.set_accessible_label(Some(title));
        nav.append(target);
    }
    list.set_selected(0);
    let sidebar = ui.scroll()?;
    sidebar.set_sizing(Sizing::fill());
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
    let output = ui.text_area("")?;
    output.set_read_only(true);
    output.set_accessible_label(Some("Action result"));
    output.set_sizing(Sizing::fill_width().min_height(64.).max_height(165.));
    output.set_visible(false);
    let activity = ui.expander("Recent activity")?;
    let history = ui.text_area("")?;
    history.set_read_only(true);
    history.set_placeholder("Completed actions appear here.");
    history.set_accessible_label(Some("Recent activity history"));
    history.set_sizing(Sizing::fill_width().min_height(112.).max_height(230.));
    activity.set_child(&history);
    let scroll = ui.scroll()?;
    scroll.set_sizing(Sizing::fill());
    scroll.set_child(&shell);
    result_link.on_click({
        let scroll = scroll.clone();
        move || scroll.scroll_to_end()
    });
    root.attach(&scroll, CellAt::new(1, 1));
    let v = View {
        stack,
        selected: Rc::new(Cell::new(0)),
        busy: Rc::new(Cell::new(false)),
        page: Rc::new(Cell::new(0)),
        active_job: Default::default(),
        generation: Default::default(),
        last_package: Default::default(),
        hooks: Default::default(),
        busy_buttons: Default::default(),
        recent: Default::default(),
        banner: progress,
        result_link,
        history,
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
            if let Some((page, title)) = v.active_job.borrow_mut().take() {
                v.report(page, &format!("{title}\n{msg}"));
            }
            v.banner.set_visible(false);
            v.set_busy(false);
        }
    });
    let jobs = workspace::Jobs {
        view: v.clone(),
        tx: tx.clone(),
    };
    let dashboard = workspace::dashboard(ui, &jobs)?;
    let profiles = development::projects(ui, &jobs)?;
    let sites = workspace::sites(ui, &jobs)?;
    let terminal = workspace::terminal(ui, &jobs, v.page.clone())?;
    let backups = development::backups(ui, &jobs)?;
    let environment = workspace::environment(ui, &jobs, &auto)?;
    development::portability(ui, &jobs, &environment)?;
    let updates = development::updates(ui, &jobs)?;
    let agents = workspace::agents(ui, &jobs)?;
    let pages = vec![
        dashboard,
        profiles,
        sites,
        terminal,
        backups,
        environment,
        updates,
        agents,
        right,
    ];
    for (i, p) in pages.iter().enumerate() {
        p.set_visible(i == 0);
        shell.append(p)
    }
    shell.append(&v.output);
    shell.append(&activity);
    let tools = ui.flow()?;
    tools.set_spacing(8., 8.);
    v.db.append(&tools);
    workspace::manage(
        ui,
        &jobs,
        &tools,
        Rc::new({
            let v = v.clone();
            move || v.id()
        }),
        IDS.iter()
            .enumerate()
            .filter(|(_, id)| is_db(id))
            .map(|(i, _)| PACKAGES + i),
    )?;
    let switch = Rc::new({
        let v = v.clone();
        move |index: usize| {
            v.page.set(index);
            if index >= PACKAGES {
                v.selected.set(index - PACKAGES);
            }
            for (i, panel) in pages.iter().enumerate() {
                panel.set_visible(i == index.min(PACKAGES));
            }
            scroll.scroll_to(0., 0.);
            v.show_result();
            v.refresh_page();
        }
    });
    for (source, other, offset) in [
        (&list, packages.clone(), 0),
        (&packages, list.clone(), PACKAGES),
    ] {
        let switch = switch.clone();
        source.on_select(move |sel| {
            if let Some(&i) = sel.first() {
                other.clear_selection();
                switch(i + offset);
            }
        });
    }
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
            v.report(
                v.page.get(),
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
                v.report(v.page.get(), &format!("{e:#}"));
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
        move || v.refresh_page()
    });
    v.refresh_page();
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
