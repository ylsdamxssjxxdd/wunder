---
title: Desktop Runtime
nav_title: Runtime
summary: What the desktop needs to run: an in-process engine, the opt components under the install root with their versions, system dependencies, storage and ports.
updated_at: 2026-12-10
---

# Desktop Runtime

Desktop puts the engine in the same process: UI, agent scheduling and tool execution all run locally, with no local HTTP/WebSocket hop and no separate service. So its runtime is two things — the program itself and the bundled components under the install root.

## What it is made of

| Part | Location | Role |
| --- | --- | --- |
| Program | `<install root>/app/desktop` | Slint UI plus engine, with its own runtime libraries |
| Launcher | `<install root>/bin/wunder-desktop` | Exports `WUNDER_HOME` and starts the program |
| Bundled components | `<install root>/opt/` | Python, Node, Git, ripgrep, FFmpeg, 7-Zip, browser |
| Local state | `<install root>/cli/WUNDER_TEMP/` | Sessions, tool logs and SQLite |

## Bundled components

Desktop and CLI share one `opt/`, so installing Desktop also provides the CLI runtime.

| Component | Version | Used for |
| --- | --- | --- |
| `opt/python` | 3.8.10 (Windows 7); 3.13.7 (Windows 10+); 3.13.18 (Linux) | Agent-written scripts and Python tools |
| `opt/node` | Node.js 26 LTS on Windows 10+ (the Win7 pack has no standalone Node) | `.js`/`.ts` scripts and npm tools |
| `opt/git` | MinGit 2.46.2 (Windows 7); MinGit 2.56.1 (Windows 10+); 2.46.2 built from source (Linux) | Clone, patches, repository work |
| `opt/bash` | 2.46.2 (Windows 7) / 2.56.1 (Windows 10+) bash closure from the same PortableGit release | `.sh` syntax checks when writing files |
| `opt/rg` | 14.1.0 (Windows 7); 16.0.0 (Windows 10+); 14.1.1 (Linux) | Content search and terminal search |
| `opt/ffmpeg` | static 4.4.1 (Windows 7, no `ffprobe`); static 6.1.1 (Windows 10+, includes `ffprobe`) | Frame and audio extraction, transcoding |
| `opt/7zip` | 25.01 (Windows 7); 26.06 (Windows 10+) | Archive packing and unpacking |
| `opt/browser` | Chrome 109 (win32) on Windows 7; not bundled on Windows 10+, which uses the system Edge/Chrome; Chrome for Testing 130 (amd64) or Chromium 130 (arm64) on Linux | Offline engine for the browser tool (Windows 10+ falls back to the system browser); it uses Playwright's registry layout, so `PLAYWRIGHT_BROWSERS_PATH` resolves it for a plain `chromium.launch()` with no download |
| `opt/powershell` | PowerShell 7.1.7 (Windows 7); PowerShell 7.7.0 (Windows 10+) | Command execution |

Components follow the supplement, not the app version. Moving machines means copying the whole install root; `opt/` travels with it.

## System dependencies

- Windows 7 x86 or Windows 10/11 x64; Linux with ubuntu 18.04 as the baseline (glibc 2.27). Older glibc will not do; newer distributions are fine.
- The UI and its libraries ship inside `app/desktop`; the system needs no GTK or Python of its own. On Windows 10/11 the browser features use the system Edge/Chrome.
- Installing the `.run` needs `xz` (present by default on ubuntu 18.04 and later; minimal images need `xz-utils`). Running afterwards does not.

## Database, ports and network

- State lives in local SQLite; there is no external database and no database service to back up.
- Nothing listens on any port by default, and there is no externally reachable admin address. Cross-machine features go through the interlink tunnel or a cloud workspace.
- Calling a model, fetching a page or reaching a drive is a one-off outbound request, not a resident port.

## Checking it after install

1. Settings opens MCP servers or Skills, which means the component directory was found.
2. Ask for `python -V` or `git --version` in a chat; matching the table above means the path is wired.
3. If it will not run, check which install root the process used — a non-empty `WUNDER_HOME` wins over the install-root marker.

`wunder-cli doctor` does a deeper check; see [CLI Runtime](/docs/en/forms/cli-runtime/).
