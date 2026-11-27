---
title: Install and run a site
---

# Install and run a site

Download **Portstack-windows-x64.zip** from the [latest release](https://github.com/Oveews/Portstack/releases/latest). Extract the whole Portstack folder to a writable location such as `G:\Portstack`. Open `PortstackDesktop.exe`. The Windows App SDK files beside the executables are part of the application.

## Serve one page

Open PowerShell in the extracted folder. Use a fresh project name for this example.

```powershell
.\portstack.exe project init hello-portstack
Set-Content .\www\hello-portstack\index.html '<h1>Hello from Portstack</h1>'
.\portstack.exe project preview hello-portstack
.\portstack.exe project start hello-portstack
.\portstack.exe project open hello-portstack
```

The first start needs internet access to install nginx if it is missing. The browser should show **Hello from Portstack** at the project’s `.localhost` address. The preview shows its port. In the desktop, the same controls live under **Projects**. Choose **Stop project** when you finish, or run `.\portstack.exe project stop hello-portstack`.

## Add a runtime

Under **Packages**, select a runtime and install it. From PowerShell, `.\portstack.exe add node` installs the portable Node distribution, including npm and npx. Open **Terminal → Open interactive terminal**, then run `node --version` and `npm --version`. This shell gives Portstack tools priority without changing your account’s PATH.

The **Services** dashboard has start, stop and restart controls for installed servers. Node and Python are available to commands as soon as they are installed. To run an existing application, [import its checkout](projects.md).
