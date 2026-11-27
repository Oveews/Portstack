---
title: Updates and moving drives
---

# Updates and moving drives

## Update a runtime

Use **Check release** on a package page, stop the service if it is running, then choose **Update package**. `portstack check node` and `portstack update node` do the same from a workspace terminal. Automatic runtime updates are opt-in. The desktop runs them when enabled, on launch and hourly while open. Running services are skipped.

Back up databases before upgrading. Portstack detects PostgreSQL major-version changes and MariaDB/MySQL major or minor line changes when an existing data directory needs migration. Use the vendor’s migration procedure or restore a verified dump into a fresh cluster. [Back up and restore](databases.md).

## Update Portstack itself

In **Updates and tools**, check the application release, review its notes and apply the update. Close the desktop and disconnect active MCP clients so the updater can replace the managed files. It verifies the signed release manifest and ZIP. **Rollback** restores the previous managed application files. Database changes and project files have their own backup lifecycle.

The project uses its own signing certificate. Windows may show an unknown publisher. Download releases from the [Portstack repository](https://github.com/Oveews/Portstack/releases).

## Move the workspace

1. Stop active projects, then run `portstack stop all`. Close project terminals, HeidiSQL and Windows Terminal windows using the drive.
2. Run `portstack move prepare` while the old paths still exist. Resolve any listed blockers and repeat.
3. Close the desktop and MCP connections. Move the whole directory, including `data`, `config`, `packages` and `www`.
4. From the new directory, run `.\portstack.exe move repair`. Reopen terminals and agent clients. Check `.\portstack.exe agents status` if you previously registered Codex.
5. Review **Agent connections → Check folder access** on the new machine. Reimport external checkouts whose paths changed and re-establish project certificate trust on that PC if required.

An external backup folder stays on its original drive. Check `portstack backup directory` after moving. Keep each database’s credentials in `config` with its data.
