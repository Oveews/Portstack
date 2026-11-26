# Portstack

A portable Windows x64 development stack with a native WinUI 3 control panel, a Rust CLI and a stdio MCP server. Both Portstack executables are compiled from Rust. The desktop uses naui's WinUI 3 backend and ships with its Windows App SDK runtime.

## Get started

Download the Windows x64 ZIP from [Releases](https://github.com/Oveews/Portstack/releases). Extract the whole folder to a short, writable path on a local drive, such as `G:\Portstack`. Open **PortstackDesktop.exe**, select a package and choose **Install package**. **Open terminal** starts a command prompt with the active tools on PATH. Open a new terminal after installing or updating packages.

From PowerShell in the extracted directory:

```powershell
.\portstack.exe add node
.\portstack.exe check node
.\portstack.exe shell
```

Place site files in `www`. Start PHP to serve them directly, or start PHP together with nginx or Apache to serve PHP requests through that server. PHP uses its development server on loopback. Apache and nginx can also serve static files independently.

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

## Updates and portability

**Check release** compares one installed package with its feed. **Update package** stages and verifies a new version before switching the active version file. Previous binary directories remain available. Services that are running must be stopped for a binary update. **Auto-update installed packages** applies on enable, on desktop launch and hourly while the desktop is open. It skips running services. The preference starts off. For a one-shot terminal run use `portstack auto on` followed by `portstack maintain`.

Program files live in `packages\PACKAGE\VERSION`. Configuration, data, logs, sites, temporary server configuration and backups live beside the executables. Stop services, exit terminals and close the desktop before moving the whole folder. New launches regenerate service paths. To select a separate portable workspace, set `PORTSTACK_ROOT` to an absolute directory before launching the GUI, CLI or MCP server. Only the Portstack terminal's PATH is modified. Portstack does not register Windows services. Programs that you run or install inside a runtime can maintain their own external settings, virtual environments or absolute paths.

The first database start initializes `data\ENGINE`. Credentials are stored under `config` and travel with the cluster. Use a private writable folder and protect the drive as you would a local database. PostgreSQL major changes and MySQL/MariaDB major or minor line changes with existing data require an explicit migration. A logical dump can be restored into a fresh portable root using the appropriate vendor client. Stop and back up a database before an upgrade you need to be able to reverse.

## Database tools

The desktop offers **List databases**, **Create database** and **Back up database**. The CLI also opens the vendor's interactive SQL terminal. The following commands operate on the local PostgreSQL cluster:

```powershell
.\portstack.exe add postgres
.\portstack.exe start postgres
.\portstack.exe db create postgres example
.\portstack.exe db list postgres
.\portstack.exe db backup postgres example
.\portstack.exe db console postgres
.\portstack.exe stop postgres
```

Backups are SQL files under `backups`. Failed dumps do not appear as completed backups. For PostgreSQL the dump covers one database and excludes server roles. To inspect a startup failure, run `portstack log PACKAGE`. PostgreSQL startup controller messages also appear in `logs\postgres-control.log`. If a port is already occupied, Portstack reports the conflict.

## Agents

Point a stdio MCP client at the absolute path to `portstack.exe` with the single argument `mcp`. For clients using JSON configuration:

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
```

Update the client path if the drive letter changes. The server exposes status, update checks, verified installs and updates, start/stop, log tail, and database list/create/backup. It communicates over standard input and output. The two bundled skill folders under `skills` can be copied into an agent's skill directory or a project's `.agents/skills`.

## Build from source

Use an x64 Windows developer shell with stable Rust for **x86_64-pc-windows-msvc**, the MSVC linker, Windows SDK, PowerShell and curl. Run:

```powershell
.\package.ps1
```

The script builds the locked Rust dependencies and writes a distributable ZIP under `dist`. The first build fetches the Windows App SDK components from NuGet and verifies their hashes. The public ZIP contains the manager, GUI runtime, skills and notices. Install development runtimes from the GUI or CLI.

[Windows App SDK deployment](https://learn.microsoft.com/windows/apps/package-and-deploy/self-contained-deploy/deploy-self-contained-apps) · [naui](https://github.com/mokuichi147/naui) · [Scoop Main](https://github.com/ScoopInstaller/Main) · [MySQL package metadata](https://community.chocolatey.org/packages/mysql) · [Node releases](https://nodejs.org/dist/) · [Python NuGet](https://www.nuget.org/packages/python)
