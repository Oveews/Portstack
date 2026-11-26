---
name: portstack-projects
description: Inspect and start imported Portstack projects using their pinned runtimes, declared services, and checkout commands through MCP.
---

Use `list_projects` to discover registered checkouts. `project_status` reports the local profile, exact runtime pins, missing packages, service state and the last startup failure.

When asked to start a project, call `preview_project`. Review the checkout, commands and shared services. Starting runs the checkout's code under the current Windows account. Pass its returned `profile_digest` and project name to `start_project`. If the digest changed, inspect a fresh preview. Report the URL returned by the successful start. Use `project_log` after a startup failure. `stop_project` stops the project's processes and gateway while shared database services continue running.

A read-only connection supports inspection and preview. A project-scoped connection accepts only its configured project. A human can import another checkout in the desktop's Projects page or with `portstack project import PATH`.
