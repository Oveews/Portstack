---
name: portstack-databases
description: List, create and back up local PostgreSQL, MariaDB and MySQL databases in a Portstack workspace using its MCP tools and native database clients.
---

Use `stack_status` to find the requested engine and its state. The package IDs are `postgres`, `mariadb` and `mysql`. First start initializes a private cluster under the portable root. Each engine has a distinct port. Use the engine named by the user.

Use `db_list` to check names. `db_create` and `db_backup` accept a package and a database name. A successful backup returns the completed SQL file path in `backups`. Include that path in the result. PostgreSQL single-database dumps exclude cluster roles. MySQL-family dumps include routines and events and use a single transaction for transactional tables.

For a human who wants a graphical database manager, open **Services → Database manager → Open Adminer**, or use `portstack db manage ENGINE`. The launcher starts the engine and PHP. The desktop’s Copy password action supplies the login password without passing it to the agent.

For interactive SQL use `portstack db console ENGINE`. The client obtains credentials from the local configuration. Keep key files and connection secrets out of chat and repositories. Treat any restore or migration as a separate operation with an explicit source and destination. Retain the original data and credentials until the restored database has been checked.
