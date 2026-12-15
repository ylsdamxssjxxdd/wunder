---
title: Desktop Deployment
nav_title: Install and migrate
summary: Desktop system requirements, installers, first launch, data locations, migration and uninstall.
updated_at: 2026-12-15
---

# Desktop Deployment

wunder Desktop is the local AI workbench and the default entry point for individuals. It runs on your computer with the app and engine in one process, needs no Server, and does not listen on any port.

## Systems and installers

| Platform | Requirements | Artifact |
| --- | --- | --- |
| Windows 7 | 32-bit x86 (older devices) | `wunder-desktop-<version>-win7-x86-setup.exe` |
| Windows 10/11 | 64-bit x64 | `wunder-desktop-<version>-win10-x64-setup.exe` |
| Linux | x64 / arm64, Ubuntu 18.04 baseline | `wunder-desktop-<version>-linux-x64.run` or `wunder-desktop-<version>-linux-arm64.run` |

- **Windows**: run the installer. The component page selects Desktop, CLI and all supplements (Python, Node, Git, ripgrep, FFmpeg, 7-Zip, PowerShell, etc.) by default; clear what you don't need. Selecting Desktop creates desktop and Start menu shortcuts. The default install directory is `%USERPROFILE%\.wunder`, and can be changed.
- **Linux**: make the `.run` file executable and run it. Installation asks no questions: Desktop, CLI and all supplements are installed together, with an application menu entry and desktop icon; neither FUSE nor administrator rights is needed. It installs to `~/.wunder` by default; pass `--home=PATH` or set a non-empty `WUNDER_HOME` for another directory. An existing installation is upgraded in place, keeping configuration, sessions and workspaces. Installation needs `xz` (included on Ubuntu 18.04 and newer; install `xz-utils` on minimal systems).
- Desktop also offers the `.portable` single file, which unpacks to the same layout on first launch, and a `.tar.gz` directory archive.
- After installation the Desktop executable is `bin/wunder-desktop` (`bin\wunder-desktop.exe` on Windows) and the CLI is `bin/wunder-cli`. The Linux installer links `wunder-desktop`, `wunder-cli` and `wunder` into `~/.local/bin`; when CLI is selected, the Windows installer adds `bin` to the current user's `PATH`, so a new terminal can run them directly.

## First launch

1. Start wunder Desktop; it opens the Default workspace with a new session.
2. With no model configured, a banner above the composer asks you to add one. **Set up model** opens Settings → Models and creates a model config; you can also open Settings → Models → Add model yourself. See [Desktop Usage](desktop-usage.md).
3. The default workspace's working directory is empty. Drop files into the Working directory panel in the left sidebar, or create a workspace bound to a local folder. See [Desktop Interface](desktop-ui.md).

## Local data

| Item | Location |
| --- | --- |
| Install root | Root directory (`WUNDER_HOME`), default `%USERPROFILE%\.wunder` or `~/.wunder`; a non-empty `WUNDER_HOME` wins |
| Workspaces | `<root>/workspace` (default workspace; workspaces added in the UI may point to other local folders) |
| Configuration | `<root>/config` (`desktop.settings.json`, `wunder.yaml`, skills and prompts) |
| Session data | `<root>/data` (SQLite) |
| Temp files | `<root>/temp` (`WUNDER_DESKTOP_TEMP_ROOT` or `--temp-root` overrides) |
| Supplements | `<root>/opt` (shared by Desktop and CLI) |
| Local backups | `<root>/backups` (latest 5 kept) |
| Logs | `<root>/logs` (startup and crash logs) |

Back up and restore from Settings → Data & recovery; backups include `config` and the local databases only, never workspace files. Back up workspace files separately with your file manager. Steps are in [Desktop Usage](desktop-usage.md).

## Migration and uninstall

- **Migration**: copy the whole install root to move configuration, sessions, workspaces and `opt/` components together. Keeping the same install path on the new machine (default `~/.wunder`) is simplest; if the root or username changes, check the workspace's working directory in the left sidebar after launch and create a workspace pointing at the new location if needed.
- **Startup recovery**: on startup Desktop restores unfinished task state and merges legacy temporary directories into `<root>/temp`.
- **Uninstall**: on Windows uninstall from the "心舰" Start menu group or system settings; on Linux run `<root>/uninstall.sh`. Uninstalling removes the programs, selected components, command links and shortcuts, and keeps user data such as `config`, `data`, `workspace` and `logs`.
- Online updates are covered in [Desktop Usage](desktop-usage.md); see [Desktop Runtime](desktop-runtime.md) for components and versions.
