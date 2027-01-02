---
title: Desktop Runtime
nav_title: Runtime
summary: Desktop single-process structure, bundled components and versions, runtime settings, system dependencies, database and ports.
updated_at: 2026-12-15
---

# Desktop Runtime

Desktop puts the engine in the same process: the UI, agent scheduling and tool execution all run locally without a local HTTP/WebSocket hop, so no separate service is needed. It relies on the app binary and the supplements under the install root; model calls, web fetches and cloud access make outbound requests on demand.

## Components

| Part | Location | Purpose |
| --- | --- | --- |
| App binary | Windows: `bin/wunder-desktop.exe`; Linux: `app/desktop/` | UI (Slint) and engine with bundled libraries |
| Launch entry | Windows: `bin/wunder-desktop.exe`; Linux: `bin/wunder-desktop` | The Linux launcher exports `WUNDER_HOME` and runs `app/desktop/AppRun` |
| Supplements | `<root>/opt/` | Python, Node, Git, Bash, ripgrep, FFmpeg, 7-Zip, PowerShell, browser |
| Configuration and data | `<root>/config/`, `<root>/data/` | `desktop.settings.json`, `wunder.yaml`, skills, SQLite sessions and logs |
| Temp directory | `<root>/temp/` | Session temp files, screenshots and browser temp frames |

## Bundled components

Desktop and CLI share one `opt/`, so installing Desktop also provides the CLI runtime environment. Component versions follow the supplement, not the app binary.

| Component | Version | Used for |
| --- | --- | --- |
| `opt/python` | Windows 7: 3.8.10; Windows 10+: 3.13.7; Linux: 3.13.18 | Agent scripts and Python tools |
| `opt/node` (Windows 10+) or Playwright driver | Windows 10+: Node.js 26 LTS; Windows 7 and Linux use the Node bundled with the Playwright driver (x86 bridge on Windows 7) | `.js` / `.ts` scripts and npm tools |
| `opt/git` | Windows 7: MinGit 2.46.2; Windows 10+: MinGit 2.56.1; Linux: 2.46.2 built from source | Clones, patches and repository work |
| `opt/bash` (Windows) or system bash (Linux) | Bash closure from 2.46.2 on Windows 7 and 2.56.1 on Windows 10+; Linux uses the system bash | `.sh` syntax checks before writing files |
| `opt/rg` | Windows 7: 14.1.0; Windows 10+: 16.0.0; Linux: 14.1.1 | Content search and CLI search |
| `opt/ffmpeg` | Windows 7 and Linux: static 4.4.1 (no `ffprobe`); Windows 10+: static 6.1.1 (includes `ffprobe`) | Frame/audio extraction and transcoding |
| `opt/7zip` | Windows 7 and Linux: 25.01; Windows 10+: 26.06 | Archive creation and extraction, including `.7z` / `.rar` |
| `opt/browser` | Windows 7: bundled Supermium 150 (Chromium 150) in a flat `chrome-win/` tree; Windows 10+: system Edge/Chrome; Linux amd64: Chrome for Testing 130, arm64: Chromium 130 (Playwright registry layout) | Offline browser kernel; Windows 7 points to it via `WUNDER_BROWSER_BIN`, Linux via `PLAYWRIGHT_BROWSERS_PATH` |
| `opt/powershell` | Windows 7: PowerShell 7.1.7; Windows 10+: 7.7.0 | Default shell for Windows command execution |

## Changing paths and importing a supplement

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-runtime.png" alt="Desktop Settings Runtime page: path fields for Python, Git, rg, FFmpeg, browser, shell, Node and Bash, with Import supplement at the bottom">
  <figcaption><strong>Runtime settings</strong>: give each tool an executable path or leave it empty to auto-detect; Import supplement at the bottom unpacks the package into the shared `opt/` used by Desktop and CLI.</figcaption>
</figure>

- In Settings → Runtime click Import supplement… and choose a zip or tar.gz supplement containing the `opt/` runtime tree. Import replaces the matching component directories with the package contents and writes to `$WUNDER_HOME/opt` (default `~/.wunder/opt`); when `WUNDER_HOME` is set, that directory is used.
- Leave a path empty to auto-detect, or fill it and save; changes apply to newly started tools. `.py` uses Python, `.js` / `.ts` use Node, `.sh` uses Bash and `.ps1` uses the shell path above; command execution uses the shell path and the bundled PowerShell on Windows.
- To use the system Python, Git or a custom install location, put its executable path in the matching field; you do not need to move the components under the install root.

## System dependencies

- Windows 7 x86 or Windows 10/11 x64; Linux uses Ubuntu 18.04 as the baseline (glibc 2.27): older glibc is not supported, newer distributions work.
- The UI and runtime libraries ship inside the app binary, so the system needs no separate GTK or Python; on Windows 10/11 the browser tools use system Edge/Chrome.
- Installing a `.run` file needs `xz` (included on Ubuntu 18.04 and newer; install `xz-utils` on minimal systems). After installation it is no longer needed, and FUSE is not required.
- The portable PowerShell on Windows 7 needs Universal CRT (KB2999226) and the Visual C++ 2015-2019 runtime; without them it falls back to system Windows PowerShell and command execution still works.

## Database, ports and network

- State lives in local SQLite under `<root>/data`; there is no external database, and backup and restore run from Settings → Data & recovery.
- By default Desktop binds no port and exposes no admin address; use cloud workspaces or device interlink for cross-machine access. Only the compatibility bridge kept for legacy clients binds `127.0.0.1:18123`; normal native launches do not use it.
- Model calls, web fetches and cloud access are one-off outbound requests with no resident port.

## Self-check after installation

1. If MCP or Skills opens under Settings, the configuration and component directories are recognized.
2. In a chat, ask the agent to run `python -V` or `git --version`; matching versions in the table above mean the runtime is connected.
3. If it fails, check the paths under Settings → Runtime, confirm the supplement was imported, and confirm the process uses the intended install root — a non-empty `WUNDER_HOME` wins over the install-root marker.

`wunder-cli doctor` runs deeper checks; see [CLI Runtime](cli-runtime.md). Daily model, prompt and skill operations are covered in [Desktop Usage](desktop-usage.md).
