use crate::{Stack, atomic};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
#[derive(Serialize)]
pub struct Site {
    pub name: String,
    pub hostname: String,
    pub document_root: PathBuf,
}
fn label(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=63).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[b.len() - 1].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}
fn ordinary_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
}
impl Stack {
    pub(crate) fn empty_web_root(&self) -> Result<PathBuf> {
        let root = self.root.join("run/web-default");
        fs::create_dir_all(&root)?;
        Ok(root)
    }
    pub fn sites(&self) -> Result<Vec<Site>> {
        let mut sites = Vec::new();
        for entry in fs::read_dir(self.root.join("www"))? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !label(&name) || !ordinary_dir(&path) {
                continue;
            }
            let public = path.join("public");
            let document_root = if public.exists() {
                if !ordinary_dir(&public) {
                    continue;
                }
                public
            } else {
                path
            };
            sites.push(Site {
                hostname: format!("{name}.localhost"),
                name,
                document_root,
            });
        }
        sites.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(sites)
    }
    pub fn add_site(&self, name: &str) -> Result<String> {
        ensure!(
            label(name),
            "Use a project name of 1–63 letters, digits or hyphens, beginning and ending with a letter or digit"
        );
        let name = name.to_ascii_lowercase();
        let path = self.root.join("www").join(&name);
        if !path.exists() {
            fs::create_dir(&path)?
        }
        ensure!(
            self.sites()?.iter().any(|site| site.name == name),
            "Choose an ordinary project directory"
        );
        Ok(format!(
            "Project folder: {}\n{}",
            path.display(),
            self.apply_sites()?
        ))
    }
    pub fn apply_sites(&self) -> Result<String> {
        let mut lines = vec![format!(
            "{} project hostname(s) found.",
            self.sites()?.len()
        )];
        for id in ["nginx", "apache"] {
            if self.live(id)?.is_some() {
                lines.push(self.restart(id)?);
            }
        }
        Ok(lines.join("\n"))
    }
    pub(crate) fn web_config(&self, id: &str, base: &Path, port: u16) -> Result<String> {
        let path = |p: &Path| -> Result<String> {
            let s = p.display().to_string().replace('\\', "/");
            ensure!(
                !s.contains(['$', '"', '\n', '\r']),
                "Unsupported character in web server path"
            );
            Ok(s)
        };
        let base = path(base)?;
        let log = path(&self.root.join(format!("logs/{id}.log")))?;
        let sites = self.sites()?;
        let php_port = self.service_port("php")?.context("No PHP port")?;
        if id == "nginx" {
            let mut servers = format!(
                "server {{ listen 127.0.0.1:{port} default_server; server_name _; return 404; }}\n"
            );
            for s in &sites {
                servers.push_str(
                    &nginx_host(&s.hostname, &path(&s.document_root)?, port)
                        .replace("127.0.0.1:8000", &format!("127.0.0.1:{php_port}")),
                );
            }
            return Ok(format!(
                "worker_processes 1;\npid nginx.pid;\nerror_log \"{log}\";\nevents {{ worker_connections 512; }}\nhttp {{ server_names_hash_bucket_size 128; include \"{base}/conf/mime.types\"; access_log off; {servers} }}\n"
            ));
        }
        let pid = path(&self.root.join("run/apache.pid"))?;
        let site = path(&self.empty_web_root()?)?;
        let mut c = format!(
            "ServerRoot \"{base}\"\nServerName localhost\nListen 127.0.0.1:{port}\nPidFile \"{pid}\"\nErrorLog \"{log}\"\nLoadModule authz_core_module modules/mod_authz_core.so\nLoadModule dir_module modules/mod_dir.so\nLoadModule mime_module modules/mod_mime.so\nLoadModule proxy_module modules/mod_proxy.so\nLoadModule proxy_http_module modules/mod_proxy_http.so\nLoadModule rewrite_module modules/mod_rewrite.so\nTypesConfig conf/mime.types\nDocumentRoot \"{site}\"\n<Directory \"{site}\">\nRequire all granted\nOptions FollowSymLinks\nDirectoryIndex index.php index.html\n</Directory>\n"
        );
        c.push_str(&format!("<VirtualHost 127.0.0.1:{port}>\nServerName localhost\nRewriteEngine On\nRewriteRule ^ - [R=404,L]\n</VirtualHost>\n"));
        for s in &sites {
            c.push_str(
                &apache_host(&s.hostname, &path(&s.document_root)?, port)
                    .replace("127.0.0.1:8000", &format!("127.0.0.1:{php_port}")),
            )
        }
        Ok(c)
    }
    pub(crate) fn php_router(&self) -> Result<PathBuf> {
        let run = self.root.join("run");
        let router = run.join("router.php");
        atomic(&router, include_bytes!("../assets/router.php"))?;
        atomic(
            &run.join("adminer.php"),
            include_bytes!("../vendor/adminer/adminer.php"),
        )?;
        fs::create_dir_all(run.join("sessions"))?;
        Ok(router)
    }
}
fn nginx_host(host: &str, root: &str, port: u16) -> String {
    let proxy = "proxy_set_header Host $http_host; proxy_pass http://127.0.0.1:8000;";
    let fallback = "@project";
    let front = format!("location @project {{ {proxy} }}");
    format!(
        "server {{ listen 127.0.0.1:{port}; server_name {host}; root \"{root}\"; index index.php index.html; location ^~ /__portstack/ {{ return 404; }} location ~ /\\. {{ return 404; }} location / {{ try_files $uri $uri/ {fallback}; }} location ~* \\.php(?:/|$) {{ {proxy} }} {front} }}\n"
    )
}
fn apache_host(host: &str, root: &str, port: u16) -> String {
    let front = "RewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-f\nRewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-d\nRewriteRule ^/(.*)$ http://127.0.0.1:8000/$1 [P,L]\n";
    format!(
        "<VirtualHost 127.0.0.1:{port}>\nServerName {host}\nDocumentRoot \"{root}\"\n<Directory \"{root}\">\nRequire all granted\nOptions None\nDirectoryIndex index.php index.html\n</Directory>\nProxyPreserveHost On\nRewriteEngine On\nRewriteRule ^/__portstack(?:/|$) - [R=404,L,NC]\nRewriteRule (^|/)\\. - [R=404,L]\nProxyPassMatch \"(?i)^/(.*\\.php(?:/.*)?)$\" \"http://127.0.0.1:8000/$1\"\n{front}</VirtualHost>\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::windows::process::CommandExt,
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn launch(command: &mut Command, port: u16) -> Result<Server> {
        let mut child = Server(
            command
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            ensure!(
                child.0.try_wait()?.is_none(),
                "Test listener exited on {port}"
            );
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Ok(child);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        anyhow::bail!("Test listener failed to start on {port}")
    }
    fn port() -> Result<u16> {
        Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
    }
    fn request(port: u16, host: &str, path: &str) -> Result<String> {
        let mut socket = TcpStream::connect(("127.0.0.1", port))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(
            socket,
            "GET {path} HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        socket.read_to_string(&mut response)?;
        Ok(response)
    }
    #[test]
    #[ignore = "set PORTSTACK_TEST_INSTALL to a portable installation with PHP, nginx and Apache"]
    fn public_roots_and_unknown_hosts_on_three_real_listeners() -> Result<()> {
        let installed = Stack {
            root: std::env::var("PORTSTACK_TEST_INSTALL")?.into(),
        };
        let tmp = tempfile::tempdir()?;
        let s = Stack {
            root: tmp.path().to_owned(),
        };
        for dir in [
            "www/demo/public",
            "run/nginx/logs",
            "run/nginx/temp",
            "logs",
        ] {
            fs::create_dir_all(s.root.join(dir))?;
        }
        fs::write(s.root.join("www/demo/public/index.html"), "fixture-public")?;
        fs::write(s.root.join("www/demo/private.txt"), "fixture-private")?;
        let php = port()?;
        let php_base = installed.package("php")?;
        let _php = launch(
            Command::new(php_base.join("php.exe"))
                .arg("-n")
                .arg("-S")
                .arg(format!("127.0.0.1:{php}"))
                .arg("-t")
                .arg(s.empty_web_root()?)
                .arg(s.php_router()?),
            php,
        )?;
        let mut servers = Vec::new();
        let mut ports = vec![php];
        for id in ["nginx", "apache"] {
            let test_port = port()?;
            let base = installed.package(id)?;
            let conf = s.root.join("run").join(format!("{id}.conf"));
            fs::write(
                &conf,
                s.web_config(id, &base, test_port)?
                    .replace("127.0.0.1:8000", &format!("127.0.0.1:{php}")),
            )?;
            let mut command = Command::new(base.join(crate::catalog::executable(id)));
            command.current_dir(&base);
            if id == "nginx" {
                command
                    .arg("-p")
                    .arg(s.root.join("run/nginx"))
                    .arg("-c")
                    .arg(&conf)
                    .args(["-g", "master_process off;"]);
            } else {
                command.arg("-X").arg("-d").arg(&base).arg("-f").arg(&conf);
            }
            servers.push(launch(&mut command, test_port)?);
            ports.push(test_port);
        }
        for p in ports {
            let public = request(p, "demo.localhost", "/index.html")?;
            assert!(
                public.contains(" 200 ") && public.contains("fixture-public"),
                "public response on {p}: {public}"
            );
            for host in ["localhost", "127.0.0.1", "unknown.invalid"] {
                let result = request(p, host, "/demo/private.txt")?;
                assert!(
                    result.contains(" 404 ") && !result.contains("fixture-private"),
                    "default host on {p}: {result}"
                );
            }
            assert!(!request(p, "demo.localhost", "/private.txt")?.contains("fixture-private"));
        }
        Ok(())
    }
}
