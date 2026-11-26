use crate::{Stack, atomic};
use anyhow::{Result, ensure};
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
        let site = path(&self.root.join("www"))?;
        let log = path(&self.root.join(format!("logs/{id}.log")))?;
        let sites = self.sites()?;
        if id == "nginx" {
            let mut servers = nginx_host("localhost", &site, port, false);
            for s in &sites {
                servers.push_str(&nginx_host(
                    &s.hostname,
                    &path(&s.document_root)?,
                    port,
                    true,
                ));
            }
            return Ok(format!(
                "worker_processes 1;\npid nginx.pid;\nerror_log \"{log}\";\nevents {{ worker_connections 512; }}\nhttp {{ include \"{base}/conf/mime.types\"; access_log off; {servers} }}\n"
            ));
        }
        let pid = path(&self.root.join("run/apache.pid"))?;
        let mut c = format!(
            "ServerRoot \"{base}\"\nServerName localhost\nListen 127.0.0.1:{port}\nPidFile \"{pid}\"\nErrorLog \"{log}\"\nLoadModule authz_core_module modules/mod_authz_core.so\nLoadModule dir_module modules/mod_dir.so\nLoadModule mime_module modules/mod_mime.so\nLoadModule proxy_module modules/mod_proxy.so\nLoadModule proxy_http_module modules/mod_proxy_http.so\nLoadModule rewrite_module modules/mod_rewrite.so\nTypesConfig conf/mime.types\nDocumentRoot \"{site}\"\n<Directory \"{site}\">\nRequire all granted\nOptions FollowSymLinks\nDirectoryIndex index.php index.html\n</Directory>\n"
        );
        c.push_str(&apache_host("localhost", &site, port, false));
        for s in &sites {
            c.push_str(&apache_host(
                &s.hostname,
                &path(&s.document_root)?,
                port,
                true,
            ))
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
fn nginx_host(host: &str, root: &str, port: u16, project: bool) -> String {
    let fallback = if project { "@project" } else { "=404" };
    let proxy = "proxy_set_header Host $http_host; proxy_pass http://127.0.0.1:8000;";
    let front = if project {
        format!("location @project {{ {proxy} }}")
    } else {
        String::new()
    };
    format!(
        "server {{ listen 127.0.0.1:{port}; server_name {host}; root \"{root}\"; index index.php index.html; location ^~ /__portstack/ {{ return 404; }} location ~ /\\. {{ return 404; }} location / {{ try_files $uri $uri/ {fallback}; }} location ~* \\.php(?:/|$) {{ {proxy} }} {front} }}\n"
    )
}
fn apache_host(host: &str, root: &str, port: u16, project: bool) -> String {
    let front = if project {
        "RewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-f\nRewriteCond %{DOCUMENT_ROOT}%{REQUEST_URI} !-d\nRewriteRule ^/(.*)$ http://127.0.0.1:8000/$1 [P,L]\n"
    } else {
        ""
    };
    format!(
        "<VirtualHost 127.0.0.1:{port}>\nServerName {host}\nDocumentRoot \"{root}\"\nProxyPreserveHost On\nRewriteEngine On\nRewriteRule ^/__portstack(?:/|$) - [R=404,L,NC]\nRewriteRule (^|/)\\. - [R=404,L]\nProxyPassMatch \"(?i)^/(.*\\.php(?:/.*)?)$\" \"http://127.0.0.1:8000/$1\"\n{front}</VirtualHost>\n"
    )
}
