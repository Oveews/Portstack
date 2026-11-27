# Portstack

I built Portstack for my own Windows development setup. It’s a small personal project. If someone else finds it useful too, great.

[Read the handbook](https://oveews.github.io/Portstack/) or [download the Windows x64 release](https://github.com/Oveews/Portstack/releases/latest).

A portable Windows x64 development stack with a native WinUI 3 control panel, a Rust CLI and a stdio MCP server. Both Portstack executables are compiled from Rust. The desktop uses naui's WinUI 3 backend and ships with its Windows App SDK runtime.

## Get started

Download the Windows x64 ZIP from [Releases](https://github.com/Oveews/Portstack/releases). Extract the whole folder to a short, writable path on a local drive, such as `G:\Portstack`. Open **PortstackDesktop.exe**. The **Services** dashboard shows each server’s state, port and Start, Stop and Restart buttons. **Start all** starts installed services, **Stop all** stops managed services, and **Restart running** restarts only those already running. Choose **Install** on a service row to add a missing server. The **Packages** group also includes Node and Python. Each page keeps its recent activity.

From PowerShell in the extracted directory:

```powershell
.\portstack.exe add node
.\portstack.exe check node
.\portstack.exe shell
```

Place each project in its own folder under `www`. Start PHP to serve them directly, or start PHP together with nginx or Apache to serve PHP requests through that server. PHP uses its development server on loopback. Apache and nginx can also serve static files independently.

| Package ID | Feed | Local endpoint |
| --- | --- | --- |
| node | Node.js x64 LTS ZIP and upstream SHA-256 | Terminal |
| python | Python Software Foundation x64 NuGet package and NuGet SHA-512 | Terminal |
| php | PHP Windows ZIP, Scoop Main SHA-256 | 127.0.0.1:8000 |
| mariadb | MariaDB ZIP, Scoop Main SHA-256 | 127.0.0.1:3307 |
| postgres | EnterpriseDB PostgreSQL binaries, Scoop Main SHA-256 | 127.0.0.1:5432 |
| mysql | Oracle ZIP and SHA-256 from the Chocolatey community MySQL package | 127.0.0.1:3306 |
| apache | Apache Lounge Windows build, Scoop Main SHA-256 | 127.0.0.1:8081 |
| nginx | nginx Windows ZIP, Scoop Main SHA-256 | 127.0.0.1:8080 |

Downloads require HTTPS. Portstack reads metadata from the feeds and verifies archive digests before unpacking. It uses Windows' bundled curl.exe. Scoop and Chocolatey installation scripts are never executed. Runtime distribution terms and system prerequisites are those of their respective publishers. Some vendor binaries require a Microsoft Visual C++ x64 runtime on the host.

## Start a project

In **Projects**, import the absolute path of a trusted checkout or initialize a project under `www`. Portstack creates `portstack.toml` if it does not already exist. It detects common Node, PHP and Python layouts. Review the generated commands, set the exact runtime versions and shared services you need, then choose **Preview plan → Start project**. The desktop opens the returned URL. The CLI and MCP return the same URL. **Project terminal** opens a shell in the checkout with its pinned tools first on PATH.

```powershell
.\portstack.exe project import G:\code\shop
.\portstack.exe project preview shop
.\portstack.exe project start shop
.\portstack.exe project status shop
.\portstack.exe project log shop
.\portstack.exe project stop shop
```

Commit the profile with the checkout. For example, a Vite project using PostgreSQL can declare:

```toml
schema = 1
name = "shop"
document_root = "."
http_port = 18110
https_port = 18111
web = "frontend"
services = ["postgres"]

[runtimes]
node = "26.13.1"

[[processes]]
name = "frontend"
command = ["npm", "run", "dev", "--", "--host", "127.0.0.1", "--port", "{port}", "--strictPort"]
port = 18112
```

Start opens a dedicated loopback nginx gateway for `shop.localhost:18110` and forwards HTTP and WebSockets to the declared web process. Add other long-running commands as additional `[[processes]]` entries. Each command is an argument array starting with node, npm, npx, php, python or composer. The launcher sets HOST, PORT and the project PATH. A service needing its own binding flags should use its loopback option and the `{port}` placeholder. Install the checkout's own dependencies from its project terminal. For a static site, omit `web` and `processes` and set `document_root` to its public files.

Project pins for Node, Python and PHP are installed side by side, with verified archives, and leave the workspace's active runtime versions intact. Downloading a historical PHP pin requires a matching published manifest and accessible archive. Databases listed in `services` use the workspace's shared engines and continue running when the project stops. Keep checkouts inside the portable workspace to move them with the stack. Reimport external checkouts if their location changes.

To enable HTTPS, stop the project, choose **Enable HTTPS** and explicitly trust its certificate on this PC, then start again. Each project has a hostname-specific development certificate. Its private key stays in the Windows user's LocalAppData. To revoke trust, remove that certificate from the current user's Trusted Root Certification Authorities store.

## Portable tools and updates

**Updates and tools** can install portable Composer using the upstream PHAR and SHA-256. Its home and cache travel with the workspace. Use `portstack composer install` or `portstack composer status`.

The same page checks for Portstack releases, shows their notes, stages a signed application update and restores the preceding application files. The updater verifies the detached signature on `release.json` against the embedded Portstack publisher key, then verifies the ZIP and its inventory. Close the desktop and its MCP connections to finish an update. A pending update can be resumed with **Apply**. User projects, data, config and runtime packages are outside the release inventory. The release uses a project-managed signing certificate. Public Windows publisher trust requires a separately issued certificate.

**Prepare for move** lists active projects, services, tracked terminals and operations to close before disconnecting the drive. **Repair on this PC** refreshes matching PATH and Codex entries. Use `portstack doctor` to inspect port owners and alternate ports, then `portstack port set postgres 55432` while the service is stopped. Project gateway and process ports are set in each profile.

## Terminal and PATH

For a full terminal that travels with the drive, install **Windows Terminal** from **Updates and tools** or run `portstack terminal install`. `portstack terminal open` opens it in the workspace. `portstack project terminal NAME` opens the same host in a checkout with its pinned tools. Both launchers prefer the managed portable copy, then the PC’s Windows Terminal, then Command Prompt. Use `portstack terminal check` and `portstack terminal update` to check and update the portable copy while keeping its settings.

**Terminal** in the sidebar opens a persistent Windows pseudoconsole (ConPTY) inside the app. Commands share a working directory and environment. Enter sends a line, **Ctrl+C** interrupts a foreground command, and **New session** becomes available after exit. The compact view shows the current 32-row screen. **Open interactive terminal** opens Windows Terminal when installed, with a separate command prompt as fallback. Use it for full-screen editors, interactive prompts requiring individual keys, or longer scrollback. Node.js includes both npm and npx.

**Environment → Add to user PATH** adds one stable `commands` directory to the current Windows account. Forwarders resolve the active versions when invoked. The CLI equivalents are `portstack path add`, `portstack path status` and `portstack path remove`. Reopen terminals after a change. Windows can still resolve an earlier system-wide tool first. The workspace shells give the portable tools priority. Remove the PATH entry before moving the drive, then add it from the new location.

## Project hostnames

Place a folder such as `shop` in `www` and choose **Project sites → Apply folder changes**, or use **Add project** to create and apply it. Names use letters, digits and hyphens. The project gets `shop.localhost`. Browsers resolve this special-use suffix to loopback without administrator access or a hosts-file edit. The web server uses `www/shop/public` when present, otherwise `www/shop`.

Open `http://shop.localhost:8080` with nginx or `http://shop.localhost:8081` with Apache. Start PHP for PHP scripts and front-controller routes. The PHP development server also serves project hosts directly on port 8000. Unknown and bare default hosts return HTTP 404. Each project is served from its assigned document root. Apply folder changes after adding, renaming or moving a folder externally. It restarts only the running web servers. The CLI supports `site add NAME`, `site list` and `site apply`.

## Updates and portability

**Check release** compares one installed package with its feed. **Update package** stages and verifies a new version before switching the active version file. Transfers and database backups take a per-package lock, so other services remain controllable. Previous binary directories remain available. Services that are running must be stopped for a binary update. **Auto-update installed packages** applies on enable, on desktop launch and hourly while the desktop is open. It skips running services. The preference starts off. For a one-shot terminal run use `portstack auto on` followed by `portstack maintain`.

Program files live in `packages\PACKAGE\VERSION`. Configuration, data, logs, sites, temporary server configuration and backups live beside the executables. Stop services, exit terminals and close the desktop before moving the whole folder. New launches regenerate service paths. To select a separate portable workspace, set `PORTSTACK_ROOT` to an absolute directory before launching the GUI, CLI or MCP server. External PATH integration is opt-in. Portstack does not register Windows services. Programs that you run or install inside a runtime can maintain their own external settings, virtual environments or absolute paths.

The first database start initializes `data\ENGINE`. Credentials are stored under `config` and travel with the cluster. Use a private writable folder and protect the drive as you would a local database. PostgreSQL major changes and MySQL/MariaDB major or minor line changes with existing data require an explicit migration. A logical dump can be restored into a fresh portable root using the appropriate vendor client. Stop and back up a database before an upgrade you need to be able to reverse.

### Windows folder access

From **Agent connections**, choose **Check folder access** after extracting or moving Portstack. The check reads the Windows access rules on the executable, runtimes, credentials, backups and other files in the installation and selected workspace. **Restrict folder access** saves the current rules, then gives your account, Administrators and SYSTEM access to both directory trees. Use dedicated Portstack directories. NTFS and ReFS support these rules. Linked items and folders owned by another user require a separate ownership review.

**Restore saved permissions** restores surviving items from the snapshot for that path and Windows account. Snapshots stay on the PC under `%LOCALAPPDATA%\Portstack\Permissions`. The CLI equivalents are `portstack agents permissions`, `protect` and `restore` using the same `agents` prefix.

## Database tools

For a desktop SQL editor, choose the engine under **Services → Database manager** and select **Install and open HeidiSQL** on first use. The portable client connects to the selected engine on its configured loopback port. Use **Copy password** for login. The CLI equivalents are `portstack heidi install` and `portstack db heidi ENGINE`. To check for or install a newer version, use `portstack heidi check` or `portstack heidi update`. [Database and backup guide](https://oveews.github.io/Portstack/databases.html)

On **Services → Database manager**, choose an engine and click **Open Adminer**. This starts the selected engine and PHP, then opens the bundled Adminer 6.3.1 in your default browser with the loopback server, port and username preselected. Use **Copy password** and paste it into Adminer’s login form. Browse tables, edit rows, run SQL or export data there. Adminer runs directly on the local PHP listener. The web-server proxies exclude its route. Credentials stay out of the launch URL and the CLI output. The launcher is also available as `portstack db manage ENGINE`.

The package detail page offers **List databases**, **Create database** and **Back up database**. The CLI also opens the vendor's interactive SQL terminal. The following commands operate on the local PostgreSQL cluster:

```powershell
.\portstack.exe add postgres
.\portstack.exe start postgres
.\portstack.exe db create postgres example
.\portstack.exe db list postgres
.\portstack.exe db backup postgres example
.\portstack.exe db console postgres
.\portstack.exe stop postgres
```

Choose a backup directory on a different drive to keep a separate copy of database backups. The backup inventory records the engine, version, creation time, size and SHA-256. **Verify** checks its digest. **Restore as new database** verifies it again and refuses an existing target. PostgreSQL backups use the native custom format (.dump). MariaDB and MySQL use .sql. Keep the matching metadata file beside the dump. Older SQL-only backups can still be restored with the vendor client. Server roles, foreign definers or objects requiring administrator privileges can require a manual restore. To inspect a startup failure, run `portstack log PACKAGE`. PostgreSQL startup controller messages also appear in `logs\postgres-control.log`. If a port is already occupied, Portstack reports the conflict.

## Agents

Project-aware agents can call `list_projects`, `project_status` and `preview_project`. Pass the reviewed `profile_digest` and the project name to `start_project`. The server rejects a stale digest. Use `project_log` and `stop_project` for follow-up. Choose the read-only registration option to restrict Codex to inspection. A dedicated client can also scope its server to one imported project using `portstack mcp --read-only --project shop` or `portstack mcp --project shop`. Restrictions apply to both discovery and execution.

Open **Agent connections → Register with Codex** to test the server, register this executable and workspace, and install the project, service and database skills. **Check Codex registration** verifies the configured location and installed skills. **Test MCP connection** starts a local stdio session, lists its tools, and reads the stack status. After moving the installation, register again from the new location. These actions also work from the terminal:

```powershell
.\portstack.exe agents test
.\portstack.exe agents register
.\portstack.exe agents status
```

For another client, use **Copy JSON configuration** or **Copy TOML configuration** on the same page. Both include the selected workspace. Point a stdio MCP client at the absolute path to `portstack.exe` with the single argument `mcp`. For clients using JSON configuration:

```json
{
  "mcpServers": {
    "portstack": {
      "command": "G:\\Portstack\\portstack.exe",
      "args": ["mcp"]
    }
  }
}
```

For Codex, the equivalent TOML entry is:

```toml
[mcp_servers.portstack]
command = 'G:\Portstack\portstack.exe'
args = ["mcp"]
tool_timeout_sec = 3600
```

Update the client path if the drive letter changes. The server exposes status, update checks, verified installs and updates, start/stop/restart, project host discovery, log tail, and database list/create/backup. It communicates over standard input and output, accepts frames up to 64 KiB, and can run four tool calls concurrently. A client can ping or cancel during a download or backup. Portstack discards incomplete output and keeps ownership of any service already launched. The three bundled skill folders under `skills` can be copied into an agent's skill directory or a project's `.agents/skills`.

## Build from source

Use an x64 Windows developer shell with stable Rust for **x86_64-pc-windows-msvc**, the MSVC linker, Windows SDK, PowerShell and curl. Run:

```powershell
.\package.ps1
```

The script builds the locked Rust dependencies and writes a distributable ZIP under `dist`. The first build fetches the Windows App SDK components from NuGet and verifies their hashes. The public ZIP contains the manager, GUI runtime, Adminer, skills and notices. Install development runtimes from the GUI or CLI.

[Windows App SDK deployment](https://learn.microsoft.com/windows/apps/package-and-deploy/self-contained-deploy/deploy-self-contained-apps) · [naui](https://github.com/mokuichi147/naui) · [Scoop Main](https://github.com/ScoopInstaller/Main) · [MySQL package metadata](https://community.chocolatey.org/packages/mysql) · [Node releases](https://nodejs.org/dist/) · [Python NuGet](https://www.nuget.org/packages/python)

For a publisher build, use the Windows account holding the release signing key, put the Windows SDK x64 signing tool on PATH, and set PORTSTACK_SIGN_RELEASE=1 before running the packaging script. Publish release.json and release.p7s beside the ZIP. The private key belongs to the publisher and stays outside the repository. Consumer builds and Windows CI run without this key.

## Licence

Portstack's original code is licensed under MIT. The shipped third-party components keep their own licences in the release's third-party directory.
