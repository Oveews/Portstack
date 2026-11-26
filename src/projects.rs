use crate::{Stack, atomic, catalog, operation, read_optional};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    net::TcpListener,
    os::windows::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Process {
    name: String,
    command: Vec<String>,
    #[serde(default)]
    port: Option<u16>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    schema: u8,
    name: String,
    document_root: PathBuf,
    http_port: u16,
    https_port: u16,
    #[serde(default)]
    web: Option<String>,
    #[serde(default)]
    runtimes: BTreeMap<String, String>,
    #[serde(default)]
    services: Vec<String>,
    #[serde(default)]
    processes: Vec<Process>,
}
#[derive(Serialize, Deserialize, Default)]
struct Registry {
    #[serde(default)]
    projects: BTreeMap<String, PathBuf>,
}
fn registry(s: &Stack) -> PathBuf {
    s.root.join("config/projects.json")
}
fn entries(s: &Stack) -> Result<Registry> {
    Ok(read_optional(&registry(s))?.unwrap_or_default())
}
fn valid(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=63).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[b.len() - 1].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}
fn folder(s: &Stack, name: &str) -> Result<PathBuf> {
    ensure!(valid(name), "Invalid project name");
    let path = entries(s)?
        .projects
        .remove(name)
        .context("Import this project first")?;
    Ok(if path.is_absolute() {
        path
    } else {
        s.root.join(path)
    })
}
fn state_dir(s: &Stack, name: &str) -> Result<PathBuf> {
    ensure!(valid(name), "Invalid name");
    let p = s.root.join("run/projects").join(name);
    fs::create_dir_all(&p)?;
    Ok(p)
}
fn pretty(path: &Path) -> Result<PathBuf> {
    Ok(dunce::canonicalize(path)?)
}
fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn manifest(dir: &Path) -> Result<(Profile, String)> {
    let mut bytes = Vec::new();
    File::open(dir.join("portstack.toml"))
        .context("Cannot read portstack.toml")?
        .take(128 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 128 * 1024, "Profile exceeds 128 KiB");
    let p: Profile = toml::from_str(std::str::from_utf8(&bytes)?)?;
    ensure!(
        p.schema == 1 && valid(&p.name),
        "Expected schema 1 and a lowercase project name"
    );
    ensure!(
        p.document_root
            .components()
            .all(|v| matches!(v, Component::CurDir | Component::Normal(_)))
            && pretty(&dir.join(&p.document_root))?.starts_with(pretty(dir)?),
        "Document root must be inside the checkout"
    );
    ensure!(dir.join(&p.document_root).is_dir(), "Missing document root");
    for (id, ver) in &p.runtimes {
        ensure!(
            matches!(id.as_str(), "node" | "python" | "php"),
            "Unsupported project runtime {id}"
        );
        catalog::numbers(ver)?;
    }
    ensure!(
        p.services.iter().all(|v| catalog::port(v).is_some()),
        "Unknown shared service"
    );
    let mut names = BTreeSet::new();
    let mut ports = BTreeSet::from([p.http_port, p.https_port]);
    ensure!(
        p.http_port != p.https_port && p.http_port > 0 && p.https_port > 0,
        "Use distinct nonzero HTTP and HTTPS ports"
    );
    for process in &p.processes {
        ensure!(
            valid(&process.name) && names.insert(&process.name) && !process.command.is_empty(),
            "Invalid or duplicate process name or missing command"
        );
        let program = &process.command[0];
        let runtime = runtime_for(program)?;
        ensure!(
            p.runtimes.contains_key(runtime),
            "Pin {runtime} for {program}"
        );
        if let Some(port) = process.port {
            ensure!(
                port > 0 && ports.insert(port),
                "Duplicate or invalid process port {port}"
            );
        }
    }
    if let Some(web) = &p.web {
        ensure!(
            p.processes
                .iter()
                .any(|x| &x.name == web && x.port.is_some()),
            "web must select a process with a port"
        );
    }
    Ok((p, digest(&bytes)))
}
fn runtime_for(cmd: &str) -> Result<&str> {
    match cmd {
        "node" | "npm" | "npx" => Ok("node"),
        "python" | "php" => Ok(cmd),
        "composer" => Ok("php"),
        _ => bail!("Project commands must start with node, npm, npx, python, php or composer"),
    }
}
fn load(s: &Stack, n: &str) -> Result<(PathBuf, Profile, String)> {
    let dir = folder(s, n)?;
    let (p, hash) = manifest(&dir)?;
    ensure!(p.name == n, "Profile renamed; import it again");
    Ok((dir, p, hash))
}
fn ports_for(name: &str) -> (u16, u16, u16) {
    let h = Sha256::digest(name.as_bytes());
    let base = 14000 + (u16::from_be_bytes([h[0], h[1]]) % 9000) * 3;
    (base, base + 1, base + 2)
}
fn generate(s: &Stack, dir: &Path, name: &str) -> Result<()> {
    ensure!(
        valid(name),
        "Use a lowercase hostname label as the project name"
    );
    let (http, https, backend) = ports_for(name);
    let active = s.state()?.active;
    let root = if dir.join("public").is_dir() {
        "public"
    } else {
        "."
    };
    let mut profile = Profile {
        schema: 1,
        name: name.into(),
        document_root: root.into(),
        http_port: http,
        https_port: https,
        web: None,
        runtimes: BTreeMap::new(),
        services: vec![],
        processes: vec![],
    };
    let package = dir.join("package.json");
    let (id, args) = if package.is_file() {
        let pkg: Value = serde_json::from_slice(&fs::read(package)?)?;
        let script = if pkg["scripts"]["dev"].is_string() {
            "dev"
        } else if pkg["scripts"]["start"].is_string() {
            "start"
        } else {
            ""
        };
        let mut cmd = vec!["npm", "run", script];
        if pkg["scripts"][script]
            .as_str()
            .is_some_and(|x| x.split_whitespace().any(|v| v == "vite"))
        {
            cmd.extend([
                "--",
                "--host",
                "127.0.0.1",
                "--port",
                "{port}",
                "--strictPort",
            ]);
        }
        ("node", if script.is_empty() { vec![] } else { cmd })
    } else if dir.join("composer.json").exists() || dir.join(root).join("index.php").exists() {
        ("php", vec!["php", "-S", "127.0.0.1:{port}", "-t", root])
    } else if dir.join("pyproject.toml").exists() || dir.join("requirements.txt").exists() {
        (
            "python",
            vec![
                "python",
                "-m",
                "http.server",
                "{port}",
                "--bind",
                "127.0.0.1",
                "--directory",
                root,
            ],
        )
    } else {
        ("", vec![])
    };
    if !id.is_empty() {
        let v = if let Some(v) = active.get(id) {
            v.clone()
        } else {
            catalog::latest(id)?.version
        };
        profile.runtimes.insert(id.into(), v);
    }
    if !args.is_empty() {
        profile.web = Some("web".into());
        profile.processes.push(Process {
            name: "web".into(),
            command: args.iter().map(ToString::to_string).collect(),
            port: Some(backend),
        });
    }
    let mut file = File::create_new(dir.join("portstack.toml"))?;
    file.write_all(toml::to_string_pretty(&profile)?.as_bytes())?;
    Ok(())
}
fn import(s: &Stack, dir: &Path, init: Option<&str>) -> Result<String> {
    ensure!(dir.is_absolute(), "Use the absolute checkout path");
    let dir = pretty(dir)?;
    ensure!(dir.is_dir(), "Choose a checkout directory");
    let _lock = s.lock()?;
    let mut reg = entries(s)?;
    let config = dir.join("portstack.toml");
    if !config.exists() {
        let name = init.map(str::to_owned).unwrap_or_else(|| {
            dir.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase()
        });
        generate(s, &dir, &name)?;
    }
    let (p, _) = manifest(&dir)?;
    let base = pretty(&s.root)?;
    let stored = dir.strip_prefix(&base).unwrap_or(&dir).to_owned();
    if let Some(old) = reg.projects.get(&p.name) {
        ensure!(
            old == &stored || !s.root.join(old).exists(),
            "Another checkout uses {}",
            p.name
        );
    }
    reg.projects.insert(p.name.clone(), stored);
    atomic(&registry(s), &serde_json::to_vec_pretty(&reg)?)?;
    Ok(json!({"name":p.name,"checkout":dir,"profile":config}).to_string())
}
fn pin_path(s: &Stack, id: &str, v: &str) -> PathBuf {
    s.root.join("packages").join(id).join(v)
}
fn install_pin(s: &Stack, id: &str, v: &str) -> Result<()> {
    let _guard = s.package_lock(id)?;
    let dest = pin_path(s, id, v);
    if dest.join(catalog::executable(id)).is_file() {
        return Ok(());
    }
    let r = catalog::pinned(id, v)?;
    ensure!(r.version == v, "Published version differs from the pin");
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    catalog::unpack(&r, stage.path())?;
    let payload = stage.path().join("payload");
    ensure!(
        payload.join(catalog::executable(id)).is_file(),
        "Missing {id} in archive"
    );
    fs::rename(payload, dest)?;
    Ok(())
}
fn environment(s: &Stack, p: &Profile) -> Result<Vec<(&'static str, OsString)>> {
    let mut envs = s.environment()?;
    let path = envs.iter_mut().find(|(k, _)| *k == "PATH").unwrap();
    let mut dirs = vec![];
    for (id, v) in &p.runtimes {
        let base = pin_path(s, id, v);
        dirs.push(base.clone());
        if id == "python" {
            dirs.push(base.join("Scripts"));
        }
    }
    dirs.extend(env::split_paths(&path.1));
    path.1 = env::join_paths(dirs)?;
    Ok(envs)
}
fn tls_dir(name: &str) -> Result<PathBuf> {
    ensure!(valid(name), "Invalid TLS name");
    Ok(
        PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LocalAppData")?)
            .join("Portstack/Certificates")
            .join(name),
    )
}
fn certificate(name: &str) -> Result<(PathBuf, PathBuf)> {
    let dir = tls_dir(name)?;
    fs::create_dir_all(&dir)?;
    let pem = dir.join("localhost.pem");
    let key = dir.join("localhost.key");
    if !pem.exists() || !key.exists() {
        let cert = rcgen::generate_simple_self_signed(vec![format!("{name}.localhost")])?;
        atomic(&key, cert.key_pair.serialize_pem().as_bytes())?;
        atomic(&pem, cert.cert.pem().as_bytes())?;
        atomic(&dir.join("localhost.cer"), cert.cert.der())?;
    }
    Ok((pem, key))
}
fn url(p: &Profile, tls: bool) -> String {
    format!(
        "{}://{}.localhost:{}",
        if tls { "https" } else { "http" },
        p.name,
        if tls { p.https_port } else { p.http_port }
    )
}
fn quote(p: &Path) -> Result<String> {
    let name = p
        .to_str()
        .context("Unsupported path encoding")?
        .replace('\\', "/");
    ensure!(
        !name.contains(['"', '$', '\n', '\r']),
        "Unsupported character in nginx path"
    );
    Ok(format!("\"{name}\""))
}
fn proxy_config(s: &Stack, p: &Profile, dir: &Path, run: &Path, tls: bool) -> Result<String> {
    let mut listen = format!("listen 127.0.0.1:{};", p.http_port);
    let mut reject = format!("listen 127.0.0.1:{} default_server;", p.http_port);
    if tls {
        let (cert, key) = certificate(&p.name)?;
        let ssl = format!(
            "ssl_certificate {}; ssl_certificate_key {};",
            quote(&cert)?,
            quote(&key)?
        );
        listen.push_str(&format!(" listen 127.0.0.1:{} ssl; {ssl}", p.https_port));
        reject.push_str(&format!(
            " listen 127.0.0.1:{} ssl default_server; {ssl}",
            p.https_port
        ));
    }
    let route = if let Some(proc) = p.processes.iter().find(|a| Some(&a.name) == p.web.as_ref()) {
        format!(
            "location / {{ proxy_pass http://127.0.0.1:{}; proxy_http_version 1.1; proxy_set_header Upgrade $http_upgrade; proxy_set_header Connection $connection_upgrade; proxy_set_header Host $http_host; proxy_set_header X-Forwarded-Proto $scheme; }}",
            proc.port.unwrap()
        )
    } else {
        format!(
            "root {}; index index.html; location ~* [.]php(?:/|$) {{ return 404; }} location / {{ try_files $uri $uri/ =404; }}",
            quote(&dir.join(&p.document_root))?
        )
    };
    Ok(format!(
        "daemon off;\nworker_processes 1;\npid {}; error_log {}; events {{ worker_connections 256; }} http {{ access_log off; include {}; map $http_upgrade $connection_upgrade {{ default upgrade; '' close; }} server {{ {reject} server_name _; return 404; }} server {{ {listen} server_name {}.localhost; location ~ (^|/)[.] {{ return 404; }} location ~* /portstack[.]toml$ {{ return 404; }} {route} }} }}",
        quote(&run.join("nginx.pid"))?,
        quote(&run.join("gateway.log"))?,
        quote(&s.package("nginx")?.join("conf/mime.types"))?,
        p.name
    ))
}
fn lockfile(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}
fn alive(run: &Path) -> Result<bool> {
    let f = lockfile(&run.join("active.lock"))?;
    match fs2::FileExt::try_lock_exclusive(&f) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == Some(33) => Ok(true),
        Err(e) => Err(e.into()),
    }
}
fn read_state(run: &Path) -> Result<Value> {
    Ok(read_optional(&run.join("status.json"))?.unwrap_or(Value::Null))
}
fn record(run: &Path, v: Value) -> Result<()> {
    atomic(&run.join("status.json"), &serde_json::to_vec(&v)?)
}
fn provision(s: &Stack, p: &Profile) -> Result<()> {
    for (id, v) in &p.runtimes {
        install_pin(s, id, v)?;
    }
    if s.package("nginx").is_err() {
        s.install("nginx", false)?;
    }
    for id in &p.services {
        if s.package(id).is_err() {
            s.install(id, false)?;
        }
        s.start(id)?;
    }
    Ok(())
}
fn spawn_process(s: &Stack, p: &Profile, dir: &Path, proc: &Process) -> Result<Command> {
    let args = &proc.command;
    let id = runtime_for(&args[0])?;
    let base = pin_path(s, id, &p.runtimes[id]);
    let mut c = Command::new(base.join(catalog::executable(id)));
    if matches!(args[0].as_str(), "npm" | "npx") {
        c.arg(base.join(format!("node_modules/npm/bin/{}-cli.js", args[0])));
    }
    if args[0] == "composer" {
        let phar = s.root.join("packages/composer/composer.phar");
        ensure!(phar.is_file(), "Install portable Composer first");
        c.arg(phar);
    }
    c.current_dir(dir)
        .envs(environment(s, p)?)
        .env("HOST", "127.0.0.1");
    let port = proc.port.map(|v| v.to_string()).unwrap_or_default();
    if proc.port.is_some() {
        c.env("PORT", &port);
    }
    c.args(args[1..].iter().map(|a| a.replace("{port}", &port)));
    Ok(c)
}
fn log_cmd(cmd: &mut Command, path: &Path) -> Result<()> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    cmd.stdin(Stdio::null()).stdout(f.try_clone()?).stderr(f);
    Ok(())
}
pub fn supervise(s: &Stack, name: &str, expected: &str, nonce: &str) -> Result<()> {
    let run = state_dir(s, name)?;
    let active = lockfile(&run.join("active.lock"))?;
    fs2::FileExt::try_lock_exclusive(&active).context("Project is already starting or running")?;
    let result = (|| -> Result<()> {
        let (dir, p, hash) = load(s, name)?;
        ensure!(hash == expected, "Profile changed; preview again");
        let tls = run.join("https.enabled").is_file();
        record(&run, json!({"state":"starting","nonce":nonce,"hash":hash}))?;
        let ports = p
            .processes
            .iter()
            .filter_map(|x| x.port)
            .chain(Some(p.http_port))
            .chain(tls.then_some(p.https_port))
            .collect::<Vec<_>>();
        for port in &ports {
            TcpListener::bind(("127.0.0.1", *port))
                .with_context(|| format!("Port {port} is already in use"))?;
        }
        let mut children = Vec::new();
        for proc in &p.processes {
            let mut c = spawn_process(s, &p, &dir, proc)?;
            log_cmd(&mut c, &run.join("project.log"))?;
            children.push((proc.name.clone(), operation::spawn_in_job(&mut c)?));
        }
        fs::create_dir_all(run.join("logs"))?;
        fs::create_dir_all(run.join("temp"))?;
        let conf = run.join("nginx.conf");
        atomic(&conf, proxy_config(s, &p, &dir, &run, tls)?.as_bytes())?;
        let mut proxy = Command::new(s.package("nginx")?.join("nginx.exe"));
        proxy
            .current_dir(&run)
            .arg("-p")
            .arg(&run)
            .arg("-c")
            .arg(&conf);
        log_cmd(&mut proxy, &run.join("project.log"))?;
        children.push(("gateway".into(), operation::spawn_in_job(&mut proxy)?));
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut ready = false;
        loop {
            if fs::read_to_string(run.join("stop")).is_ok_and(|v| v == nonce) {
                break;
            }
            for (name, (child, _job)) in &mut children {
                if let Some(code) = child.try_wait()? {
                    bail!("{name} exited ({code}); see project log")
                }
            }
            if !ready
                && ports.iter().all(|port| {
                    std::net::TcpStream::connect_timeout(
                        &([127, 0, 0, 1], *port).into(),
                        Duration::from_millis(60),
                    )
                    .is_ok()
                })
            {
                ready = true;
                record(
                    &run,
                    json!({"state":"running","nonce":nonce,"hash":hash,"url":url(&p,tls),"pid":std::process::id()}),
                )?;
            }
            ensure!(
                ready || Instant::now() < deadline,
                "Project did not listen on its configured ports within 30 seconds; see project log"
            );
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    })();
    record(
        &run,
        match &result {
            Ok(()) => json!({"state":"stopped","nonce":nonce}),
            Err(e) => json!({"state":"failed","nonce":nonce,"error":format!("{e:#}")}),
        },
    )?;
    result
}
fn start(s: &Stack, name: &str, expected: Option<&str>) -> Result<String> {
    let run = state_dir(s, name)?;
    let _g = s.named_lock(&format!("project-{name}"), true)?;
    let (_, p, hash) = load(s, name)?;
    ensure!(
        expected.is_none_or(|e| e == hash),
        "Profile changed. Preview it again before starting."
    );
    if alive(&run)? {
        let v = read_state(&run)?;
        ensure!(
            v["state"] == "running" && v["hash"] == hash,
            "Project is busy or its profile changed; stop it before starting again"
        );
        return Ok(v.to_string());
    }
    provision(s, &p)?;
    let nonce = format!("{:032x}", rand::random::<u128>());
    let exe = env::current_exe()?.with_file_name("portstack.exe");
    let mut c = Command::new(exe);
    c.args(["project-host", name, &hash, &nonce])
        .env("PORTSTACK_ROOT", &s.root)
        .creation_flags(0x08000000);
    log_cmd(&mut c, &run.join("project.log"))?;
    let mut child = c.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        let v = read_state(&run)?;
        if v["nonce"] == nonce && v["state"] == "running" {
            return Ok(v.to_string());
        }
        if let Some(code) = child.try_wait()? {
            bail!(
                "Project stopped ({code}): {}",
                v["error"].as_str().unwrap_or("see project log")
            )
        }
        if let Err(e) = operation::check_cancelled() {
            atomic(&run.join("stop"), nonce.as_bytes())?;
            return Err(e);
        }
        if Instant::now() > deadline {
            atomic(&run.join("stop"), nonce.as_bytes())?;
            bail!("Project startup timed out")
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn stop(s: &Stack, name: &str) -> Result<String> {
    let _g = s.named_lock(&format!("project-{name}"), true)?;
    let run = state_dir(s, name)?;
    if alive(&run)? {
        let v = read_state(&run)?;
        atomic(
            &run.join("stop"),
            v["nonce"]
                .as_str()
                .context("Missing project ownership record")?
                .as_bytes(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while alive(&run)? {
            ensure!(Instant::now() < deadline, "Project is still stopping");
            thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(format!(
        "{name} stopped. Shared services keep their current state."
    ))
}
pub fn running(s: &Stack) -> Result<Value> {
    let mut live = vec![];
    for n in entries(s)?.projects.keys() {
        if alive(&state_dir(s, n)?)? {
            live.push(n.clone())
        }
    }
    Ok(json!(live))
}
fn describe(s: &Stack, name: &str) -> Result<String> {
    let (dir, p, h) = load(s, name)?;
    let run = state_dir(s, name)?;
    let live = alive(&run)?;
    let mut state = read_state(&run)?;
    if !live && state["state"] != "failed" {
        state = json!({"state":"stopped"})
    }
    let missing = p
        .runtimes
        .iter()
        .filter(|(k, v)| !pin_path(s, k, v).join(catalog::executable(k)).is_file())
        .collect::<BTreeMap<_, _>>();
    let services = p
        .services
        .iter()
        .map(|id| Ok((id, s.live(id)?.is_some())))
        .collect::<Result<BTreeMap<_, _>>>()?;
    Ok(serde_json::to_string_pretty(
        &json!({"name":name,"checkout":dir,"profile_digest":h,"profile":p,"url":url(&p,run.join("https.enabled").exists()),"gateway":"nginx","missing_pins":missing,"services_running":services,"runtime":state}),
    )?)
}
pub fn command(s: &Stack, args: &[&str]) -> Result<String> {
    match args {
        ["list"] => Ok(serde_json::to_string(
            &entries(s)?.projects.keys().collect::<Vec<_>>(),
        )?),
        ["import", path] => import(s, Path::new(path), None),
        ["init", name] => {
            ensure!(valid(name), "Invalid project name");
            let path = s.root.join("www").join(name);
            fs::create_dir_all(&path)?;
            import(s, &path, Some(name))
        }
        ["preview" | "status", n] => describe(s, n),
        ["start", n] => start(s, n, None),
        ["start", n, digest] => start(s, n, Some(digest)),
        ["stop", n] => stop(s, n),
        ["open", n] => {
            let (_, p, _) = load(s, n)?;
            let run = state_dir(s, n)?;
            ensure!(alive(&run)?, "Start the project first");
            let v = url(&p, run.join("https.enabled").exists());
            crate::tools::open_url(&v)?;
            Ok(v)
        }
        ["terminal", n] => {
            let (dir, p, _) = load(s, n)?;
            for (id, v) in &p.runtimes {
                install_pin(s, id, v)?;
            }
            let terminal = Command::new(catalog::sys("cmd.exe"))
                .args(["/D", "/K"])
                .envs(environment(s, &p)?)
                .current_dir(dir)
                .creation_flags(0x10)
                .spawn()?;
            s.record_terminal(terminal.id())?;
            Ok(format!("Opened terminal for {n}"))
        }
        ["log", n] => {
            folder(s, n)?;
            let path = state_dir(s, n)?.join("project.log");
            if !path.exists() {
                return Ok("No project output yet.".into());
            }
            let mut f = File::open(path)?;
            let len = f.metadata()?.len();
            f.seek(SeekFrom::Start(len.saturating_sub(16384)))?;
            let mut buf = Vec::new();
            f.take(16384).read_to_end(&mut buf)?;
            Ok(String::from_utf8_lossy(&buf).into())
        }
        ["https", n] => {
            let (_, p, _) = load(s, n)?;
            let run = state_dir(s, n)?;
            ensure!(!alive(&run)?, "Stop the project before enabling HTTPS");
            certificate(n)?;
            atomic(&run.join("https.enabled"), b"1")?;
            Ok(format!(
                "HTTPS enabled at {}. Choose Trust certificate on this PC, then start the project.",
                url(&p, true)
            ))
        }
        ["trust", n] => {
            load(s, n)?;
            ensure!(
                state_dir(s, n)?.join("https.enabled").exists(),
                "Enable HTTPS first"
            );
            certificate(n)?;
            let r = operation::output(
                Command::new(catalog::sys("certutil.exe"))
                    .args(["-user", "-addstore", "Root"])
                    .arg(tls_dir(n)?.join("localhost.cer")),
                Duration::from_secs(90),
                65536,
            )?;
            ensure!(r.status.success(), "Windows declined certificate trust");
            Ok(format!(
                "Trusted the development certificate for {n}.localhost for this Windows account"
            ))
        }
        _ => bail!(
            "Use project list, import PATH, init NAME, preview, start, stop, status, log, terminal, open, https or trust NAME"
        ),
    }
}
