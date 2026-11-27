---
name: portstack-services
description: Manage portable Node.js, Python, PHP, MariaDB, PostgreSQL, MySQL, Apache and nginx through a connected Portstack MCP server or the Portstack CLI.
---

Start with `stack_status` to identify the portable root, installed versions, service ownership and ports. The same commands are available through `portstack help`.

Use `check_update` to compare releases. For a requested install use `install_package`, then check status. For an update use `update_package`. Running services defer updates. If the user asked to update a running service and authorized downtime, stop it, update it, start it and check status. If a database release crosses the supported upgrade boundary, retain the existing cluster and plan a logical migration.

Node and Python are terminal runtimes. Open a fresh `portstack shell` after changing versions so PATH resolves to the active tools. For PHP sites, put files under the returned root's `www` directory, start PHP, and start the requested web server. Read `service_log` after a failed start. A port conflict can belong to another development stack. Only stop a service identified as running in this Portstack root.

Use `restart_service` for one service. `list_sites` returns discovered .localhost names and document roots. After adding or renaming folders in www, `portstack site apply` regenerates the running web servers’ configurations and restarts them. nginx serves these hosts on 8080 and Apache on 8081.

Automatic updates run while the desktop is open. The CLI command `portstack maintain` applies the same persisted preference once.

The optional desktop clients use package IDs `windows-terminal` and `heidisql` with `check_update`, `install_package` and `update_package`. Check their installed and published versions with `check_update`. A human can open the workspace terminal with `portstack terminal open` or enter a checkout with `portstack project terminal NAME`. These launches use the drive-local Windows Terminal when installed.
