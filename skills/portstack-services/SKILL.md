---
name: portstack-services
description: Manage portable Node.js, Python, PHP, MariaDB, PostgreSQL, MySQL, Apache and nginx through a connected Portstack MCP server or the Portstack CLI.
---

Start with `stack_status` to identify the portable root, installed versions, service ownership and ports. The same commands are available through `portstack help`.

Use `check_update` to compare releases. For a requested install use `install_package`, then check status. For an update use `update_package`. Running services defer updates. If the user asked to update a running service and authorized downtime, stop it, update it, start it and check status. If a database release crosses the supported upgrade boundary, retain the existing cluster and plan a logical migration.

Node and Python are terminal runtimes. Open a fresh `portstack shell` after changing versions so PATH resolves to the active tools. For PHP sites, put files under the returned root's `www` directory, start PHP, and start the requested web server. Read `service_log` after a failed start. A port conflict can belong to another development stack. Only stop a service identified as running in this Portstack root.

Automatic updates run while the desktop is open. The CLI command `portstack maintain` applies the same persisted preference once.
