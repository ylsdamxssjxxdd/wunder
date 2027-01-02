<!-- help-manual: en -->

<!-- 由 scripts/build_help_manual.py 从 docs/使用说明书 生成，请勿手工修改。 -->

<!-- topic id="forms-index" block="forms" title="First task" group="Quick start" keywords="Make your first checklist with wunder,1. Connect a model on first launch,2. Start a new thread" -->

If you already have a model set up or are signed in to [Cloud](topic:forms-cloud-usage), start at **step 2**. The sample text is below. You don’t need any files.

## 1. Connect a model on first launch

1. Download the installer for your system from [Releases](https://github.com/ylsdamxssjxxdd/wunder/releases), then [install and open Desktop](topic:forms-desktop-deploy). No server is required.
2. Click **Set up model** above the message box. In **Settings → Models**, keep **Language model** and select a **Provider preset**.
3. Enter the **Model name**, check the **Base URL** and fill in the **API key** using the details from your provider. Click **Save** at the top right. Enter the key only in [model settings](topic:forms-desktop-usage).

## 2. Start a new thread

Return to the chat. Find **Default workspace** in the sidebar and click **+ on the workspace row**. A new session appears below it.

![Desktop sidebar: the orange circle marks New thread beside Default workspace, with a new session below it](art/guide-quick-start-thread.png)

In **Cloud**, click **+** beside the cloud workspace. On **[Android](topic:forms-android-usage)**, open the top-left menu in chat and tap **+** beside the workspace.

## 3. Send your first message

Paste this into the message box and click the send button at the bottom right:

> List these tasks from earliest to latest, one per line: 16:00 return books, 08:00 water plants, 12:00 collect a parcel.

Look for three lines in this order: **08:00 water plants → 12:00 collect a parcel → 16:00 return books**.

## 4. Save the list in the same thread

Send this follow-up without repeating the list:

> Save that list as checklist.txt in the current working directory. Do not overwrite an existing file.

If prompted for approval, check the filename and location before agreeing. Open `checklist.txt` in the working directory and check the three lines. To revise the list later, return to [the same thread](topic:concepts-sessions-and-rounds).

<!-- topic id="forms-desktop-deploy" block="forms" title="Deployment" group="Desktop" keywords="Desktop Deployment,Systems and installers,First launch" -->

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
2. With no model configured, a banner above the composer asks you to add one. **Set up model** opens Settings → Models and creates a model config; you can also open Settings → Models → Add model yourself. See [Desktop Usage](topic:forms-desktop-usage).
3. The default workspace's working directory is empty. Drop files into the Working directory panel in the left sidebar, or create a workspace bound to a local folder. See [Desktop Interface](topic:forms-desktop-ui).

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

Back up and restore from Settings → Data & recovery; backups include `config` and the local databases only, never workspace files. Back up workspace files separately with your file manager. Steps are in [Desktop Usage](topic:forms-desktop-usage).

## Migration and uninstall

- **Migration**: copy the whole install root to move configuration, sessions, workspaces and `opt/` components together. Keeping the same install path on the new machine (default `~/.wunder`) is simplest; if the root or username changes, check the workspace's working directory in the left sidebar after launch and create a workspace pointing at the new location if needed.
- **Startup recovery**: on startup Desktop restores unfinished task state and merges legacy temporary directories into `<root>/temp`.
- **Uninstall**: on Windows uninstall from the "心舰" Start menu group or system settings; on Linux run `<root>/uninstall.sh`. Uninstalling removes the programs, selected components, command links and shortcuts, and keeps user data such as `config`, `data`, `workspace` and `logs`.
- Online updates are covered in [Desktop Usage](topic:forms-desktop-usage); see [Desktop Runtime](topic:forms-desktop-runtime) for components and versions.

<!-- topic id="forms-desktop-ui" block="forms" title="Interface" group="Desktop" keywords="Desktop Interface,Main window,Workspaces and working directory" -->

The local AI workbench and default entry point for individuals: it runs on your own computer, calls the engine natively in the same process, binds no port, makes no local HTTP/WebSocket hop, and needs no Server. The main window has only two pages, chat and Settings; everything else unfolds as panels and dialogs.

## Main window

![wunder Desktop main window: workspaces and threads, working directory, greeting and composer](art/guide-desktop-main.png)
*Main window: the left sidebar holds the device and workspaces, thread list, working directory and Settings; the right side holds the greeting, timeline and composer.*

- **Left sidebar**: the top device row reads "Local · wunder Desktop"; after signing in to a cloud account you can switch devices here. The + on its right creates a workspace. A workspace lists its threads: click one to switch; right-click a thread for Rename, Trajectory view, Archive and Multi-select. Settings at the bottom opens the settings page.
- **Working directory**: the lower sidebar shows the current workspace's file tree with search and refresh; drop files onto it, or right-click to create a file or folder. A file's context menu has Open, Open File Location, Rename, Reference in chat and Delete.
- **Timeline**: an empty thread shows the greeting; after you send a message it shows thinking, tool calls and the final reply by user turn. Tool cards expand on click; failures are shown in red.
- **Composer**: a multi-line input at the bottom; the + menu offers Preset questions, Voice input, Screenshot and Open CLI; the model name at the lower right shows the model used by this thread and opens model switching or model settings. Sending while a turn is running adds the message to Waiting to send and sends it after the current turn; the send key turns into Stop while generating.
- **Tray**: minimizing to the system tray keeps the app running in the background; click the tray icon to restore, and use its context menu for Screenshot, Fullscreen screenshot or Exit.

## Workspaces and working directory

![New workspace dialog: choose a source folder and enter a workspace name](art/guide-desktop-workspace-dialog.png)
*New workspace: click + beside the device row, choose a readable and writable local folder as the source folder; the name defaults to the folder name and can be edited before Create workspace.*

- Each workspace binds one local folder as its working directory. After creation the workspace appears in the left sidebar; the + beside it starts a new thread. Switching workspaces switches the file root too.
- Editing a workspace changes its name and source folder; deleting a workspace does not delete files on disk.
- The working directory supports search, refresh, file drops, and right-click creation of files and folders. Reference in chat inserts the file path into the composer; Open File Location reveals it in the system file manager.

![Working directory file context menu: Open, Open File Location, Rename, Reference in chat and Delete](art/guide-desktop-workspace-files.png)
*Working directory: right-click a file to open it, show it in the file manager, rename it, reference it in chat or delete it. Deleting a local file cannot be undone, so check the target first.*

## Composer and panels

![Desktop composer plus menu: Preset questions, Voice input, Screenshot and Open CLI](art/guide-desktop-composer-plus.png)
*Composer menu: the + menu contains Preset questions, Voice input, Screenshot (F1/F2) and Open CLI; preset questions only fill the draft and can be edited before sending.*

- **Switch model**: click the model name at the lower right of the composer; the chosen model applies to subsequent requests in the current thread. Model settings at the bottom opens the settings page.
- **Open CLI**: opens an interactive terminal panel with the current workspace as its working directory.
- **Other panels**: MCP, skills, companion avatar, subagent details, thread trajectory, patch diff cards, the screenshot overlay and remote command approvals open as panels or dialogs on demand rather than as main-window pages.

## Settings

The left side of Settings has a search box and 13 categories; the right side shows the active category. Typing in the search box filters categories.

| Category | Contents |
| --- | --- |
| General | Theme, send key, interface language, font size, software updates, manual and thread render stress |
| Runtime | Paths for Python, Git, rg, FFmpeg, Node, shell and Bash, plus supplement import |
| Account | Cloud sign-in, basic settings sync, remote access and usage |
| Models | Model configs, default model, context probing and advanced parameters |
| MCP | External MCP servers |
| Skills | Import, export and edit skills |
| Agent | Name, greeting, extra prompt, tools, preset questions and permission approval |
| Companion | Desktop companion avatar, size and hint bubbles |
| Scheduled tasks | Scheduled jobs and run records |
| Memories | Long-term memory entries |
| Channels | Channel accounts, bindings and logs |
| Archived threads | Review archived threads, restore or delete them permanently |
| Data & recovery | Local backup, restore and crash logs |

## Thread trajectory

![wunder Desktop thread trajectory: timeline lanes and filters on top, model and tool steps by turn in the middle, record details on the right](art/guide-desktop-trajectory.png)
*Thread trajectory: switch between Duration, Usage, Turns and Calls at the top, search the full thread or export the log; the left lists model and tool steps by turn, and the right shows Overview and raw data for the selected record.*

- Open from a thread's context menu with Trajectory view. The top time band has Input, Model and Tools lanes; below it lists user messages, model output, tool calls and failures by turn.
- Selecting a record shows status, hierarchy, start time, duration, tokens and input/output under Overview, and raw fields under raw data.
- Export log saves the complete thread as `.jsonl`. Logs may contain conversation content and workspace paths; redact them before sharing.

## Fonts

The UI uses MiSans (a free commercial font from Xiaomi) for body text, with DejaVu Sans for symbols and monochrome Noto Emoji for emoji (colour emoji fonts do not render under the Desktop's software rendering, so emoji are black and white). MiSans and both fallbacks are embedded in the app, so target machines need no preinstalled Chinese fonts; where MiSans and a fallback overlap, MiSans provides the glyph. Chinese text therefore matches Android and does not change with the system language.

<!-- topic id="forms-desktop-usage" block="forms" title="Usage" group="Desktop" keywords="Desktop Usage,First launch,Configure a model" -->

Desktop keeps configuration, files, tools and thread records on your computer. Configure a model first, then send messages; when something fails, check the matching settings page.

## First launch

![wunder Desktop first launch: a banner above the composer says no model is configured, with a Set up model button](art/guide-desktop-home.png)
*First launch: with no model configured, a banner above the composer asks you to add one; Set up model opens Settings → Models and creates a config.*

1. Start wunder Desktop; it opens the Default workspace and a new session.
2. Click Set up model above the composer. Desktop opens Settings → Models and immediately creates a new model config.
3. You can also open Settings → Models later and click Add model above the config list.
4. After saving, return to chat, click + beside Default workspace to start a thread and send a message; a reply confirms the model is connected.

## Configure a model

![Desktop model settings: model type, provider preset, model name, base URL, API key and context length](art/guide-desktop-model-setup.png)
*Model settings: Basic settings covers Config name, Model type, Provider preset, Model name, Base URL, API key and Context length; Save, Set as default and Delete are at the top right.*

1. Open Settings → Models. The Config list on the left shows existing configs; the one with a gold star is the current default model.
2. Edit Basic settings:
   - **Config name**: a display name in the UI.
   - **Model type**: Language model, Embedding model, Speech-to-text, Text-to-speech, Image generation or Video generation. Each type shows only the parameters it needs.
   - **Provider preset**: choose the provider class first; the list is filtered by model type. For OpenAI-compatible services choose `openai_compatible` and enter a Base URL; common providers (OpenAI, Anthropic, Google, OpenRouter, DeepSeek, Qwen, Ollama, etc.) have presets.
   - **Model name**: the upstream model ID required by the provider, not necessarily the display name in the UI.
   - **Base URL**: for example `https://example.com/v1`; follow the provider's documentation.
   - **API key**: stored only in local settings; when editing an existing config, leave it empty to keep the current value.
   - **Context length**: enter it manually or click Probe context to query the provider. Probing only fills the form; click Save to apply.
3. Click Save at the top right. Click Default to make it the default model.
4. Configs stay on this machine and changes apply to new tasks. Deleting a model removes the config; conversations using it fall back to the default model.

![Model provider preset dropdown: virtual_replay, openai_compatible, gufo, openai, anthropic, google, google_vertex, openrouter and more](art/guide-desktop-model-provider.png)
*Provider presets: the list is filtered by model type. The built-in Virtual model (`virtual_replay`) replays demo logs and verifies the interface; it does not connect to a real model service.*

Advanced settings expand on demand and cover temperature, timeout, max output tokens, thinking token budget, max tool rounds, history compaction threshold, default reasoning effort, vision and audio support, stream usage, API mode (Chat Completions / Responses), tool call mode, and the default subagent model and max subagents. Speech, image and video models expose their own parameters.

## Switch models

![Desktop composer model menu: local models with a Default badge, the Virtual model, and model settings at the bottom](art/guide-desktop-model-picker.png)
*Model menu: click the model name at the lower right of the composer; the Default badge marks the default model, and Model settings at the bottom opens the settings page.*

- Click the model name at the lower right of the chat page; the selected model applies to later requests in the current thread only, not to other threads or the default model.
- After signing in to a cloud account, cloud models also appear in the list. The engine manages them and removes them on sign-out.
- New threads use the default model from Settings → Models.

## Chat and permission approval

- Enter a goal in the composer and send it. While a reply is generated, thinking, tool calls and the final reply appear by user turn; tool cards expand on click. Enter sends by default and can be changed in Settings → General.
- Sending while a turn is running puts the message under Waiting to send; it goes out after the current turn ends. The send key becomes Stop while generating, and stopping does not undo operations already executed.
- When the model needs more information, an inquiry card appears; answer it before sending.
- Whether running commands, writing files or desktop control needs confirmation is decided under Settings → Agent → Permission approval:

![Desktop Settings Agent page bottom: preset questions and permission approval, showing Suggest, Auto edit and Full auto](art/guide-desktop-approval-mode.png)
*Permission approval: choose Suggest (confirm each step), Auto edit (confirm commands) or Full auto at the bottom of Settings → Agent; preset questions sit above.*

- **Suggest (confirm each step)**: asks before running commands, writing files and desktop control.
- **Auto edit (confirm commands)**: allows file edits automatically; commands still need confirmation.
- **Full auto**: the agent executes without step-by-step prompts.

![Desktop approval card above the composer: Approval required, Modify file, writing a temp file, with Deny, Allow once and Allow for session](art/guide-desktop-approval.png)
*Approval card: above the composer, showing the type and target of the pending action, with Deny, Allow once and Allow for session.*

When the card appears, check the action type, target file or command before choosing: Deny skips this step; Allow once allows only this call; Allow for session stops asking for the same kind of action in the current conversation.

## Files, voice and screenshots

- **Files**: drop files into the Working directory panel in the left sidebar, or drop them onto the composer to insert reference paths at the caret; you can also right-click a file in the working directory and choose Reference in chat. The agent reads and writes files in the workspace directly, so no upload is needed.
- **Voice input**: choose + → Voice input to start recording; the transcript goes into the composer for editing before sending. Configure a default speech-to-text model under Settings → Models first.
- **Preset questions**: + → Preset questions fills the composer with a saved question instead of sending it.

### Screenshots

![Desktop region screenshot selector: the screen is dimmed with a top hint asking to drag a region and cancel with right-click or Esc](art/guide-desktop-screenshot.png)
*Region capture: + → Screenshot and `F1` both hide the workbench before selection, while `F2` keeps it; the top hint says drag to select, right-click or Esc to cancel.*

- `F1` hides the workbench first, then opens the region selector, capturing what is behind the window.
- `F2` keeps the workbench visible and opens the region selector directly.
- Both shortcuts work only while the workbench window has focus, so they never take `F1` / `F2` from other apps. On Linux Wayland the shortcut may be unavailable; use + → Screenshot or the tray menu instead.
- Selection controls: drag to select; after releasing, drag inside the selection to move it or drag any of the eight handles at the corners and edges to resize it; arrow keys move 1 pixel and `Shift` + arrow keys move 10 pixels; `Enter` confirms, `Esc` or right-click cancels.
- Press `Space` to snap to the window or control under the pointer; on Windows, UI Automation then refines it to buttons, tabs, list items and other controls. If no control is found, the window rectangle is kept and manual adjustment still works.
- A confirmed capture is added to the composer and copied to the system clipboard. The tray context menu also offers Screenshot and Fullscreen screenshot.

## Cloud account and sync

![Desktop Settings Account page: cloud sign-in form, Sync basic settings, Allow remote local access, Share workspace and threads, and Usage](art/guide-desktop-account.png)
*Account settings: enter the server address, username and password from your organization to sign in; toggle basic settings sync, remote local access and workspace sharing, and check 14-day usage below.*

- **Sign in**: enter the server address from your organization (for example `https://cloud.example.com`) and your cloud username and password; the password is never stored. After signing in you can use cloud models and shared quota; local models and files do not depend on signing in.
- **Sync basic settings**: syncs theme, avatar and send-key preferences while signed in.
- **Allow remote local access**: shares only device status by itself. To [use Cloud from Desktop](topic:interlink-local-device), just sign in and leave this off.
- **Share workspace and threads**: turn this on as well to [operate this device from Cloud](topic:interlink-cloud-control). Authorized remote operations do not prompt individually on this device.
- **Usage**: shows runtime, tokens and quota for the last 14 days; quota is managed by the cloud server.

## Backup and restore

![Desktop Settings Data and recovery page: local backup, restore list and crash logs](art/guide-desktop-data.png)
*Data & recovery: Back up now creates a zip of config and local databases (including WAL); restore from the list or any file; view the latest crash log below.*

- **Back up now**: packages `<root>/config` and the top-level local databases under `<root>/data` (including WAL and SHM) into `<root>/backups/wunder-backup-<timestamp>.zip`, keeping the latest 5 backups. Workspace files are not included.
- **Restore**: select a backup from the list, or click Choose file… to pick a zip elsewhere, then click Restore selected and confirm. Restoring overwrites local configuration and databases and takes effect only after you fully quit and reopen the app; do not send messages during a restore. Workspace files are unaffected.
- **Crash log**: View latest crash log opens the newest crash report; up to 10 crash logs are kept. Include the relevant entries when reporting a problem, and mask accounts, keys and file contents.
- Backup and restore cover local data only; back up workspace files separately with your file manager.

## Online updates

![Desktop Settings General page: software update source and Check for updates, with Open help and thread render stress below](art/guide-desktop-update.png)
*Software updates: pick a source under Settings → General and check for updates to update the Desktop app, CLI and supplement together; Open help and thread render stress sit below.*

1. Open Settings → General and choose an Update source: `GitHub` (default, public releases, works without signing in) or Cloud account (sign in under Settings → Account first).
2. Click Check for updates. When a new version is available, the version and release notes appear; click Update to download and apply the Desktop app, CLI and supplement in order. The Desktop app needs a restart after its update and the button changes to Restart to update or restarts automatically.
3. Downloads are checked for size and sha256; failures show a reason and can be retried. CLI and supplement updates take effect without restarting the app, and the supplement refreshes the tool environment immediately.
4. Open help opens the manual in a separate local window. Thread render stress generates synthetic threads to check long-list rendering and is not needed for daily use.

## Workspaces and threads

- **New workspace**: click + beside the device row in the left sidebar, choose a local folder and enter a name. The working directory then points at that folder.
- **New thread**: click + beside the workspace name in the sidebar. The new thread appears under that workspace.
- **Archive a thread**: choose Archive from a thread's context menu. Settings → Archived threads lets you review, restore or permanently delete archived threads; permanent deletion cannot be recovered locally.
- **View trajectory**: choose Trajectory view from a thread's context menu to inspect per-turn duration, tokens, tool calls and failures, or export a `.jsonl` log. See [Desktop Interface](topic:forms-desktop-ui) for the interface.

## Troubleshooting and recovery

- **Model errors or no reply**: confirm a default model exists under Settings → Models, check the Base URL, model ID and API key, and use Probe context to verify. Changes apply to new tasks; switch models from the composer in an old thread and retry. See [Troubleshooting](topic:forms-troubleshooting) for more.
- **Command cannot find python, git or ffmpeg**: open Settings → Runtime and check that paths are empty (auto-detect) or point at executables under `<root>/opt`; if components are missing, click Import supplement… and import a zip/tar.gz supplement. See [Desktop Runtime](topic:forms-desktop-runtime).
- **Approval prompts keep appearing**: check Settings → Agent → Permission approval; Suggest (confirm each step) and Auto edit (confirm commands) ask for the corresponding actions.
- **Screenshot shortcuts do nothing**: `F1` / `F2` work only while the workbench window has focus; on Wayland use + → Screenshot or the tray menu.
- **A file was deleted by mistake**: deleting local files in the working directory cannot be undone; look in the file manager, trash or a cloud copy first. Backups from Data & recovery do not include workspace files.
- **Nothing changed after restoring a backup**: restore takes effect on the next process start; fully quit the app and reopen it. Closing the window to the tray does not quit.
- **The app crashed**: reopen it and go to Settings → Data & recovery → View latest crash log for the latest report. If it keeps crashing, back up first and then consider reinstalling. Uninstalling keeps configuration, session data and workspaces.

<!-- topic id="forms-desktop-runtime" block="forms" title="Runtime" group="Desktop" keywords="Desktop Runtime,Components,Bundled components" -->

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

![Desktop Settings Runtime page: path fields for Python, Git, rg, FFmpeg, browser, shell, Node and Bash, with Import supplement at the bottom](art/guide-desktop-runtime.png)
*Runtime settings: give each tool an executable path or leave it empty to auto-detect; Import supplement at the bottom unpacks the package into the shared `opt/` used by Desktop and CLI.*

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

`wunder-cli doctor` runs deeper checks; see [CLI Runtime](topic:forms-cli-runtime). Daily model, prompt and skill operations are covered in [Desktop Usage](topic:forms-desktop-usage).

<!-- topic id="forms-android-deploy" block="forms" title="Deployment" group="Android" keywords="Android Deployment,Requirements,Install and first launch" -->

Android is the Desktop's phone form. The APK ships the engine and an Ubuntu 24.04 runtime, so conversations, workspace files and commands run on the phone without a Server, a computer or root.

## Requirements

| Item | Requirement |
| --- | --- |
| OS | Android 8.0 (API 26) and up |
| CPU | arm64-v8a; the x86_64 slice is for emulator verification only |
| Storage | The APK, about 62 MB for the extracted Ubuntu runtime on first launch, and workspace files |
| Network | Needed for model calls, update checks and web access; local sessions, files and bundled tools work offline |

## Install and first launch

1. Download `wunder-android-<version>-arm64.apk`.
2. Open the APK on the phone, allow installing apps from this source when the system asks, then open wunder.
3. The first launch extracts the bundled Ubuntu 24.04 root filesystem and offline tool pack and shows the progress.
4. When it finishes, the workbench opens. You can skip this step and install later from Settings → Runtime → Install; a failed install can be retried on the same page.
5. Open Settings → Models, add at least one language model and set it as default, then return to chat and send a message. See [Android Usage](topic:forms-android-usage) for the steps.

![Android first-launch progress extracting the Ubuntu runtime](art/guide-android-runtime-setup.png)
*First launch: the bundled Ubuntu 24.04 runtime extracts automatically; you can also install it later from Settings → Runtime.*

## Local data

- Sessions, settings, SQLite databases and workspaces live in the app's private directory. The About page shows the workspace root under “app private directory / workspaces”.
- Uninstalling clears everything in the app's private directory. Workspace folders outside the app are not deleted by the system, but workspace bindings and session records inside the app are lost.
- Settings → Data & recovery → Back up now packages config and local databases (including WAL) into the app cache directory, keeps the latest 5 archives, and does not include workspace files.
- To restore, pick an archive from the list or enter another backup zip path under “or enter another backup path”. The restore overwrites config and databases on the next launch; fully quit and reopen the app afterwards.
- Back up workspace files separately: in the file list tap ⋮ → Save to phone to copy a file to Downloads, or bind the workspace to an existing folder on phone storage (requires All files access).

## Update and uninstall

- Online updates live under Settings → Help & about → Online update. Pick Cloud or GitHub. Cloud requires signing in under Settings → Account first; GitHub fetches public releases.
- The downloaded package is checked for size, sha256, package name and signature before it is handed to the system installer. The first update needs the Install apps permission. Updating replaces the app and keeps chats, workspaces and settings.
- Uninstalling clears the app's private directory. After reinstalling, restore config and databases from Data & recovery; keep workspace files separately.

<!-- topic id="forms-android-ui" block="forms" title="Interface" group="Android" keywords="Android Interface,Main screen,Settings" -->

Use wunder on your phone without connecting to a computer. Send a message in the current thread, or open the top-left menu to switch workspaces, find files and open settings.

## Main screen

![Android session drawer: device, workspace, thread list, working directory and settings](art/guide-android-drawer.png)
*Session drawer: opened from the top-left menu; the top switches device, followed by workspace and new thread, the thread list, the working directory and settings at the bottom.*
![Android chat page: top model entry, message timeline, inquiry card and composer](art/guide-android-inquiry.png)
*Chat page: the top shows the current model and a brain icon for context; the timeline shows messages and tool runs; answer an inquiry card before sending the turn.*

- **Top bar**: the left button opens the session drawer. In the middle are the model name and a brain icon: tap the brain for the context window, tap the model name to switch models; background tasks and subagents also appear in that panel and can be stopped there. The right pencil button starts a new thread.
- **Timeline**: shows thinking, tool batches and the final reply; long-press for text selection and copy, tap tool and message cards to expand.
- **Composer**: tap to edit in place; the keyboard opens directly and the card grows with the draft (about six lines, then scrolls inside). It has one right-hand key: it lights up with a draft, attachment or answered inquiry, and becomes Stop while a reply streams with nothing to send. There is no separate voice key; use the keyboard's voice input.
- **Plus panel**: opens above the keyboard with Preset questions, Upload file, Take photo and Record video. Photos and videos are saved into the workspace `temp/chat_media/source`, attached to the composer and announced with the next message.
- **Thread actions**: tap ⋮ on a thread or long-press it for Rename, Thread trajectory, Multi-select and Archive; in multi-select tap Archive at the top. Archived threads can be restored or permanently deleted from settings.
- **Working directory**: the lower drawer lists files in the current directory. Tap the Working directory row for the full file page with Clear, Upload file and Refresh in the top bar; tap a file to open it in a system app, or ⋮ for file actions.

## Settings

Settings groups entries into three sections:

- **System**: General (theme, font size and UI language), Account (cloud sign-in, sync and remote access, usage), Runtime (Ubuntu runtime), Permissions.
- **Intelligence & tools**: Models (chat, embedding, speech, image and video configs), Agent (prompts, tool switches, preset questions, permission approval), MCP (external MCP servers), Skills (import, export and edit skills).
- **Auxiliary**: Scheduled tasks, Memory fragments, Channels, Companion, Data & recovery (local backup, restore and crash logs), Archived sessions, Help & about (manual, version and online update).

![Android general preferences: theme, font size and interface language](art/guide-android-general.png)
*General: four themes, chat font size A-/A+ and interface language (zh-CN / en-US), saved immediately.*
![Android workspaces page: workspace list and create entry](art/guide-android-workspaces.png)
*Workspaces: switching opens the workspace's latest thread or creates one when empty; the top-right + creates a workspace, and ⋮ edits or deletes one.*

## Interaction

- **Single column**: one column at a time; wide tables and large views unfold on demand.
- **Back**: the system back key and gesture close overlays, panels and pages layer by layer in drawing order.
- **Long press and menus**: long-press a thread for its action panel; files and list items use the right-hand ⋮.
- **Permissions and runtime**: open Permissions and Runtime from Settings; states and actions are described in [Android Runtime](topic:forms-android-runtime).
- The Desktop's interactive terminal, tray, global hotkeys and desktop control are not available on the phone.

<!-- topic id="forms-android-usage" block="forms" title="Usage" group="Android" keywords="Android Usage,Configure models,Chat, inquiries and approvals" -->

## Configure models

1. Open Settings → Models → Add model.
2. Fill in the config name, pick the model type and provider preset, then enter the model name, endpoint (such as `https://example.com/v1`) and API key.
3. For an accurate context size, enter it and tap Probe context; save after it succeeds.
4. Turn on Set as default model when needed. Model settings are stored on the phone and apply to new tasks.

![Android model config list: models, default badge and add button](art/guide-android-models.png)
*Models: each row shows type, name, endpoint and the default badge; tap a row to edit, or Add model at the top right.*
![Android model editor: basic settings, context probe and advanced settings](art/guide-android-model-editor.png)
*Model editor: basic settings cover default, name, type, provider, model, endpoint, key and context length, with a context probe; advanced settings expand by type.*

- Model types include Language model, Embedding model, Speech-to-text, Text-to-speech, Image generation and Video generation.
- Advanced settings cover temperature, timeout, max output, thinking, max rounds, history ratio, reasoning effort, simulation speed, API mode (Chat Completions / Responses), tool call mode, capabilities (vision, audio, stream usage), default subagent model, max subagents (1–64) and type-specific parameters.
- Tap the model name at the top of chat to switch the model for the active thread; tap the brain icon to view the context window, usage and compaction records.

## Chat, inquiries and approvals

- Type a goal in the composer and send. The timeline shows thinking, tool batches and the final reply. Reply rows show turns, duration, tokens and copy controls.
- When the model needs more input, an inquiry card appears; pick an option or type an answer, then send. The send key stays disabled until every question is answered.
- With permission approval set to Suggest or Auto edit, a confirmation card appears before running commands or writing files, offering Allow once or Deny. Android does not offer “allow for this session”.
- Settings → Agent edits the greeting, extra prompt, enabled tools, preset questions (up to 12) and the three permission modes: Suggest (confirm each step), Auto edit (confirm commands) and Full auto (default).

## Attachments and phone control

Tap + on the left of the composer to open the plus panel:

![Android composer plus panel: preset questions, upload file, take photo, record video](art/guide-android-plus.png)
*Plus panel: preset questions only fill the draft for editing; Upload file opens the system picker; photos and videos are saved into the workspace and attached to the composer.*

- **Upload file**: pick files from the phone; they attach to the next message. The workspace file page can also upload into the current directory.
- **Take photo / Record video**: the result is saved into the workspace `temp/chat_media/source`, shown as a thumbnail on the composer and announced to the model with the next message.
- **Phone control**: after granting the accessibility service, the agent can use Phone control to read the UI, tap, swipe, type, press system keys, open apps / URLs / system settings, read the clipboard and take screenshots; Android screen captures via screen capture authorization; Android notifications reads and clears notifications with notification access. Tool availability follows the tool switches in Settings → Agent.
- Screen capture is authorized per session and can take repeated screenshots; stop it from the system notification.

## Threads, workspaces and files

After [signing in](topic:interlink-index), switch to [Cloud threads](topic:interlink-local-device) at the top of the drawer. To use files on the phone from a browser, follow [Cloud to local](topic:interlink-cloud-control).

- **New thread**: tap the pencil button at the top of chat, or + on the workspace row in the drawer. The new thread belongs to the active workspace.
- **Switch workspace**: tap the workspace row in the drawer to open the workspaces page. Switching opens that workspace's latest thread, or creates one if it has none; the working directory and later tasks use that workspace's folder. A new workspace can use an app-managed folder or an existing phone folder (choosing a phone folder needs All files access).
- **Archive and restore**: choose Archive in the thread menu, or long-press into multi-select and archive in batches. Archived threads appear under Settings → Archived sessions, where a thread can be restored or permanently deleted.
- **Working directory**: the lower drawer browses the current directory directly; the full file page has Clear, Upload file and Refresh in the top bar. Tap a file to open it in a system app, or ⋮ for Save to phone, Rename, Move, Open file location and Delete.

![Android working directory page: folder and file list with clear, upload and refresh at top right](art/guide-android-workspace.png)
*Working directory: tap a folder to enter, or a file to open it in a system app; Clear, Upload file and Refresh sit at the top right.*
![Android file action sheet: save to phone, rename, move, open location, delete](art/guide-android-file-actions.png)
*File actions: Save to phone writes a copy to Downloads; Move offers the root, parent or a subfolder; Delete cannot be undone.*

Clear deletes every file and folder in the current directory with no undo. Save anything you need with Save to phone first.

## Export and backup

| Item | How | Where it goes |
| --- | --- | --- |
| Workspace file | File menu ⋮ → Save to phone | Phone Downloads |
| Full thread log | Thread menu → Thread trajectory → download icon Export thread log | A `.jsonl` in phone Downloads |
| Skill | Settings → Skills → Export | A zip in phone Downloads |
| Config and local databases | Settings → Data & recovery → Back up now | App cache directory, latest 5 archives, excludes workspace files |

The trajectory page filters All / Chat / Tools / System and shows per-round duration, tokens, tool calls and failures. Long threads render the recent window; an exported log contains the full thread.

![Android thread trajectory page: timeline, filters and export button](art/guide-android-trajectory.png)
*Thread trajectory: inspect rounds, tool calls and failures; the download icon at top right exports the `.jsonl` thread log.*
![Android data & recovery restore section: backup list, path field and restore button](art/guide-android-restore.png)
*Restore from backup: pick a listed backup or enter another backup path; confirming restores config and databases on the next launch.*

To restore: open Settings → Data & recovery, pick a backup or enter a path, tap Restore selected backup, confirm, then fully quit and reopen the app. Do not send messages during a restore. A restore overwrites local config and databases (including WAL) and does not include workspace files.

## Online update

1. Open Settings → Help & about → Online update.
2. Pick the update source: Cloud uses the signed-in Server (sign in under Settings → Account first), GitHub fetches public releases.
3. Tap Check for updates; when a new version exists, download the package and watch the progress, then tap Install update.
4. The first update needs the Install apps permission. Complete installation in the system installer, then open wunder again.

Packages are checked for size, sha256, package name and signature. Updating replaces the app and keeps chats, workspaces and settings.

## Troubleshooting and recovery

- **Model call fails or no reply**: check endpoint, API key, model name and default model under Settings → Models, tap Probe context to verify, and confirm the phone has network access. Model changes apply to new tasks; switch the model at the top of an old thread and retry.
- **Command reports python, git or a tool missing**: open Settings → Runtime, install Ubuntu, tap Retry if it failed, and confirm “Run commands in Ubuntu” is on; before installation commands use Android's `sh` / `toybox`. Installation needs enough free space.
- **Background task stops or completes silently**: grant Notifications under Settings → Permissions and set Battery optimization to unrestricted; do not dismiss the foreground service notification.
- **Phone control, screenshots or notification reading unavailable**: tap the matching item in Settings → Permissions to open the system page; screen capture is authorized per session and can be stopped from the notification; denying one does not affect others.
- **File deleted or directory cleared**: deleting files and clearing the working directory cannot be undone. Restore from a copy in Downloads or the cloud and upload it again; config backups do not include workspace files.
- **Thread archived or deleted by mistake**: restore archived threads under Settings → Archived sessions; a permanently deleted thread cannot be recovered, but a backup taken before deletion can restore the local database.
- **Data unchanged after restore**: a restore is applied on the next process start. Fully quit the app (not just background it) and reopen; do not send messages during the restore.
- **App crash**: reopen the app and check Settings → Data & recovery → View latest crash log, which keeps the latest 10 entries. If crashes repeat, back up local data before reinstalling. Clearing app data or uninstalling removes local sessions, config and workspaces.
- **Update check fails**: check the network and source; Cloud needs a signed-in cloud account, so switch to GitHub when signed out. Retry a failed or interrupted download, and grant Install apps if installation is blocked.

<!-- topic id="forms-android-runtime" block="forms" title="Runtime" group="Android" keywords="Android Runtime,Parts,Ubuntu runtime" -->

Android packs the Desktop engine together with an Ubuntu 24.04 environment into the APK. The UI, conversations, model calls, files and sessions all run inside the app process; Ubuntu only supplies the Linux command environment for command tools. No root, Server or computer is needed.

## Parts

| Part | Notes |
| --- | --- |
| Requirements | Android 8.0 (API 26) and up, arm64-v8a; the x86_64 slice is for emulator checks only |
| UI | Single-column phone workbench reusing the Desktop Slint components |
| Command environment | Bundled Ubuntu 24.04 arm64 rootfs and offline tool pack, run by proot in the app's private directory without requesting root |
| Browser | System WebView for ordinary web work; bundled Playwright and Chromium for frame-by-frame rendering skills |
| Data | Entirely in the app's private directory; uninstalling clears it |
| Network | No listening ports, no background service and no inbound entry point; model and web requests are one-off outbound calls |

## Ubuntu runtime

- The first launch extracts the about 62 MB Ubuntu 24.04 rootfs and offline tool pack and shows progress; the progress page can be dismissed.
- After that, Settings → Runtime shows the state and offers Install or Retry. Installation needs enough free space; a failure shows the reason on the card and can be retried with Retry.
- Before installation, or when “Run commands in Ubuntu” is turned off, command tools use Android's built-in `sh` / `toybox`. Once installed, the same page lets you turn that switch off to return to the Android environment.
- The runtime only affects command tools; chat, models and local data stay in the app process whether Ubuntu is installed or not.
- proot provides file-level capabilities only: no block devices, FUSE or raw sockets. Operations that need kernel privileges, such as `fastboot`, `mount`, `tcpdump`, USB and Bluetooth control, are unavailable.
- Android has no interactive terminal screen; commands run through agent tools.

## Bundled tools

The rootfs and offline tool pack include the usual tools, ready for the agent:

- **Development and scripts**: python3 (with pip and venv), git, ripgrep, 7zip, static ffmpeg and ffprobe, sqlite3, jq, tree, binutils, patchelf, upx, file, xxd, vim-tiny
- **System and network**: curl, wget, zip/unzip, procps, psmisc, lsof, bc, bzip2, time, iproute2, rsync, tmux, socat, netcat-openbsd, openssh-client, nmap, bind9-dnsutils, whois, mtr-tiny, iperf3, gnupg
- **Fonts**: fontconfig plus DejaVu, Liberation, Noto Color Emoji and WenQuanYi Micro Hei, covering Latin, monospace, Chinese and emoji
- **Phone image and recovery toolbox**: adb, simg2img, erofs-utils, debugfs, squashfs-tools, mtools/dosfstools/exfatprogs/ntfs-3g, testdisk/photorec, ddrescue, binwalk, foremost, nmap

## Two browser engines

| Case | What runs | Requirement |
| --- | --- | --- |
| Ordinary web work | System WebView, running off-screen inside the app process without a window | No overlay permission needed |
| Frame-by-frame rendering skills (e.g. knowledge shorts) | Playwright 1.40 with Chromium 1091, installed at `/opt/browser/chrome-linux` | Shipped in release APKs, works offline |

Development builds may omit the browser pack; WebView still works, but rendering skills report a missing runtime.

## App permissions

Settings → Permissions lists the nine items below. Tap one to jump to the matching system page; the list refreshes automatically on return. Denying one does not affect the others.

| Permission | Used for |
| --- | --- |
| Notifications | Run status, completion alerts and the foreground service notification |
| Microphone | Voice input and transcription |
| Overlay | Showing the desktop companion over other apps |
| Accessibility service | wunder phone control: reading screens, taps, swipes, typing and screenshots |
| Battery optimization | Letting the app keep running tasks in the background |
| Install apps | Online updates and APK installation |
| All files access | Pointing a workspace at any folder on phone storage |
| Screen capture | Reusable screenshots after one authorization; stop anytime from the notification |
| Notification access | Reading the notification list and clearing notifications when needed |

## Boundaries

- No ports, no background service and no inbound access.
- Tool semantics match Desktop, but tray, global hotkeys and desktop control do not exist on a phone; phone control and screenshots come from the accessibility service and screen capture permission.
- Phone input and permissions are designed for touch; wide tables and complex views unfold on demand. See [Android Interface](topic:forms-android-ui) and [Android Usage](topic:forms-android-usage).

<!-- topic id="forms-cloud-deploy" block="forms" title="Deployment" group="Cloud" keywords="Cloud Deployment,Start,Access" -->

Cloud is not installed separately; it is deployed together with the Server. One deployment provides the API, the Admin and the member-facing Cloud pages.

## Start

Run the Compose file for your architecture from the repository root:

```bash
# x86_64
docker compose -f docker-compose-x86.yml up -d

# arm64
docker compose -f docker-compose-arm.yml up -d
```

- **Requirements**: Docker and Docker Compose; at least 4 GB of free memory, with more headroom when OnlyOffice, draw.io and browser automation run at the same time; timezone defaults to `Asia/Shanghai` — edit the `TZ` value of the services in the compose file for another timezone.
- **First start**: builds the Server image and generates the frontend static files, which takes a while. Afterwards check the containers: the Server health check should pass and the web container should be serving pages.
- **Data directory**: the database, workspaces, uploads, OnlyOffice data and browser caches live under `config/data/` (the online-update release directory defaults to `config/data/releases` as well). Back up the database and the whole `config/data/` before upgrading or migrating.
- **Database image**: defaults to `postgres:16`. Set `POSTGRES_IMAGE` to use a local image or a registry mirror, for example `POSTGRES_IMAGE=postgres:16-amd64` before the startup command.

## Access

- **Members (Cloud)**: `http://<host>:18001/`.
- **Administrators (Admin)**: `http://<host>:18000/`. Access and sign-in requirements are covered in [Admin Deployment](topic:forms-admin-deploy).
- The Login button in Admin → User Accounts automatically uses the Cloud page port.

## Ports

| Service | Default port | Notes |
| --- | --- | --- |
| Server / API / Admin | 18000 | Overridable with `WUNDER_HOST` / `WUNDER_PORT`; when changing it, update the web container's reverse proxy and the access URLs too |
| Cloud pages | 18001 | Overridable with `NGINX_PORT`; a dedicated web container serves the static files and proxies `/wunder` and WebSocket upgrades to the Server |
| Sandbox | 9001 | Internal to the container network; not published on the host |
| OnlyOffice | 18080 | Online editing for Word, spreadsheets and presentations |
| draw.io | 18081 | Online editing for flowcharts |
| extra-mcp | 18004 | Extra MCP service entry |
| PostgreSQL | 5432 | Bound to `127.0.0.1` only |

- The Cloud build output is served read-only by a dedicated web container; the Server process does not host it.
- A small single-host deployment can switch the storage backend to SQLite (`WUNDER_STORAGE_BACKEND=sqlite`) and drop the PostgreSQL container, at the cost of different concurrent-write and backup behaviour.

## Container network

Compose explicitly uses `172.30.240.0/24` for its bridge network, preventing Docker's automatic allocation from overlapping existing LAN routes. If this subnet also conflicts with your network, set another free subnet in `.env`, for example `WUNDER_DOCKER_SUBNET=172.31.240.0/24`; Docker assigns the gateway automatically.

For an existing deployment, remove the old container network before recreating it so that stale conflicting routes are deleted:

```bash
docker compose -f docker-compose-x86.yml down
docker compose -f docker-compose-x86.yml up -d
# On ARM64, use docker-compose-arm.yml instead
```

Configuration, databases and workspaces remain under `config/data/` throughout this recreation.

## Post-deploy setup

1. Confirm the administrator login method and restrict access to port 18000 as described in [Admin Deployment](topic:forms-admin-deploy). For public or HTTPS access, configure the reverse proxy to forward `/`, `/wunder` (including WebSocket upgrade) and `/docs`, and raise its upload limit for large files.
2. Open System Settings in the Admin and check Allow user registration; adjust OnlyOffice, draw.io, CORS and related settings as needed.
3. Open Model Config, add a chat model (LLM) and set it as default; add embedding, speech, image or video models when needed. Chat cannot start without an available default LLM.
4. Open Org Units and build the organisation tree (up to 4 levels); members choose their unit when registering.
5. Open Preset Agents, create a template with its model, prompt, tools, approval mode and user-customizable fields, and make it the default. Each member's single agent is created from the bound preset when the account is opened.
6. Open User Accounts to create or bulk-import accounts, or enable Allow user registration in System Settings; adjust quota, tool allowlist, roles and preset binding as needed.
7. For Feishu, WeCom, QQ Bot and other channels, connect them under Preset Agents → Channels; publish announcements through System Messages.

Members sign in at `http://<host>:18001/` and start chatting. For the container breakdown and browser requirements see [Cloud Runtime](topic:forms-cloud-runtime); for every Admin panel see [Admin Usage](topic:forms-admin-usage).

<!-- topic id="forms-cloud-ui" block="forms" title="Interface" group="Cloud" keywords="Cloud Interface,Left column,Timeline and replies" -->

The Cloud is the browser workbench delivered with the Server. Once the Server is deployed, members open `http://<host>:18001/` and sign in. The page is a single-page app, while data, models and tool execution stay on the Server. Each account maps to one agent and one fixed Cloud workspace.

![wunder Cloud interface: workspace and files on the left, timeline and composer on the right](art/wunder-hive.png)
*Cloud: device selector, threads and working directory on the left; timeline and composer on the right.*

## Left column

- **Device selector** (top left): defaults to Cloud. After you turn on Allow remote local access and Share workspace and threads in Settings → Account on Desktop or Android, the bound devices appear here and you can switch to their workspaces and threads. See [Device interlink](topic:capabilities-interlink).
- **Cloud workspace**: always expanded, with the thread count beside it; the `+` on the right is the only place to create a thread. Thread rows show a run-state icon; hover or right-click for Rename, Trajectory and Archive. The context menu also offers Select multiple, and right-clicking empty space starts multi-select for bulk archiving. Running or locked threads cannot be archived.
- **Working directory**: the Cloud has a single workspace and one file tree, placed under the thread tree. The toolbar holds Upload to current folder, Search file names, Clear working directory and Refresh. The tree supports drag-to-move and Ctrl / ⌘ or Shift multi-select. Right-click a file or folder to Preview, Download, create a folder or file, Rename, Quote in chat, view Properties or Delete; folders also offer Open and Download as zip.
- **Bottom**: the current user sits at bottom left and opens Settings; the bell on the right opens System messages.

![Cloud thread context menu: Rename, Trajectory, Archive, Select multiple](art/guide-cloud-thread-menu.png)
*Thread menu: Rename, Trajectory and Archive; Select multiple archives threads in bulk.*
![Cloud working directory: file tree with upload, search, clear and refresh tools](art/guide-cloud-workspace.png)
*Working directory: upload, search, clear and refresh; right-click a file or folder for more actions.*

## Timeline and replies

- A conversation starts with the agent's greeting. The eye button beside it opens the prompt preview, showing the agent's system prompt, memories and tool list.
- Above each reply, Work process shows the step count and folds thinking, file reads and writes, tool calls and interim output. The latest turn is expanded by default, and running, completed and stopped states appear on the fold header.
- Each reply ends with duration and token statistics plus a copy button; when available, it also offers Fork from here and Resume after an interruption. User messages show the time and user-turn number (U1, U2 and so on).
- The timeline loads in windows and continues fetching earlier messages as you scroll up. Long work processes load in pages.

## Composer

- **Input and send**: a multiline box. In Settings → General, Send key can be set to Enter, Ctrl + Enter or No shortcut hint (button only). The send button is available with text, attachments or an inquiry selection, and turns into Stop while a reply is running.
- **Slash commands**: type `/` for suggestions. `/new` (alias `/reset`) creates a thread, `/stop` (`/cancel`) stops the current session, `/goal` sets or views a goal, `/compact` triggers context compaction and `/help` (`/?`) shows command help.
- **Preset questions**: `+` opens the agent's preset questions; picking one fills the draft without sending it. With none configured, it shows "This agent has no preset questions yet".
- **Background tasks and subagents**: the terminal icon on the left of the composer shows running background commands, and the robot icon shows subagents. Click either to view output and details or terminate a background task.
- **Context and model**: the brain icon opens the context window card. The model name and caret open the model picker, which lists only models configured and granted to you by an administrator; tags show context length, source (System / Custom) and Default. Picking a model switches the current thread to it. With no models available, the picker asks you to contact an administrator.
- **Attachments**: drop files or folders straight onto the composer, or pick Quote in chat from the working directory. Sending stays disabled while attachments are being parsed or uploaded.

![Cloud composer plus panel: list of preset questions](art/guide-cloud-presets.png)
*Preset questions: pick one to fill the draft, edit it, then send.*
![Cloud model picker: model name, context length and default tag](art/guide-cloud-model-picker.png)
*Model picker: only admin-approved models, with context length, source and default tags.*

## Settings

Click the user at bottom left to open Settings. The categories on the left are searchable, and there are 11 of them:

| Category | Contents |
| --- | --- |
| General | Send key, language, theme mode (Forest, Mountain, Deep Sea, Orange Juice), font size (12–20) and the Help Docs entry. Administrators also see a Testing section. |
| Account | Avatar, username and password; statistics, remaining quota, daily grant and 14-day run / token / quota trends; Log out and the Behold Wunder 3D view. |
| MCP | Personal MCP servers: add, edit, delete, connect and refresh. Connected servers list their tools for you to enable; add a server field by field or paste JSON to import. |
| Skills | Custom and built-in skills; view and edit files in the skill folder, import a zip, export and refresh. |
| Agent | Agent name, greeting, extra prompt, tools (built-in / MCP / skills / knowledge base, searchable and selectable as a group) and preset questions. Fields locked by an administrator preset are read-only and marked "Set by administrator". |
| Companion | Animated avatar visibility, message hints, scale, position and library; a companion appears only after the agent is bound to an animated avatar. |
| Scheduled tasks | Pick a workspace, set the trigger message, send time and a one-off or repeating interval (at most 1 day), enable or disable, and view run history. |
| Memory | Search, tag-filter, edit and delete long-term memory entries. |
| Channels | Add, edit and delete channel accounts; bind by QR code, enable or disable and view channel logs. |
| My devices | Online state of interlinked devices, the device connection switch, Open remote workspace, Clear snapshot and Remove device. |
| Archived threads | Search, page through archived threads, restore or delete them permanently. |

![Cloud Settings, General page: 11 categories on the left and send key, language, theme mode and font size on the right](art/guide-cloud-settings-general.png)
*Figure 1: Settings → General. All 11 categories sit on the left; send key, language, theme mode and font size apply immediately, and Help Docs sits at the bottom.*

![Cloud Settings, Agent page: name, greeting, extra prompt and tool selection](art/guide-cloud-settings-agent.png)
*Figure 2: Settings → Agent. An administrator preset may lock the name, greeting and extra prompt; below, tools are grouped with checkboxes, followed by preset questions and Save.*

## Boundaries

- The browser interface has no interactive terminal; commands run inside the Server sandbox on the agent's behalf.
- The Cloud cannot see local files that were not uploaded. Use [Desktop](topic:forms-desktop-usage) to work with local files directly or to open an interactive terminal.
- Cloud and the Admin are separate interfaces; ordinary members never see the Admin. The Admin entry and panels are documented in [Admin Interface](topic:forms-admin-ui).

<!-- topic id="forms-cloud-usage" block="forms" title="Usage" group="Cloud" keywords="Cloud Usage,Sign in, register and reset a password,Sending messages and handling approvals" -->

The Cloud runs in a browser, and each account maps to one Cloud workspace and one agent. Day-to-day work happens in the thread tree on the left and the composer on the right.

## Sign in, register and reset a password

1. Open the address your team provides, by default `http://<host>:18001/`. If you are not signed in, you land on the login page.
2. Enter your username and password and choose Sign In to enter your agent chat page.
3. When an administrator has enabled self-registration, the login page shows Create account. Fill in username, email (optional), unit and password; you enter the chat page after registering. When self-registration is off, the entry is hidden; opening the registration page directly says "Self-service registration is disabled. Contact an administrator to create an account."
4. To recover a password, choose Reset password on the login page, fill in username, email, new password and confirmation, then Reset Password. If the account has no email or the email does not match, ask an administrator to reset the password under User management in the Admin.

![wunder Cloud login page: username, password, Sign In, Create account and Reset password](art/guide-cloud-login.png)
*Sign in: enter username and password; Create account and Reset password sit below.*
![wunder Cloud reset password form: username, email, new password, confirmation and Reset Password](art/guide-cloud-reset.png)
*Reset password: username, email and a new password reset the account directly; the email must match the one on file.*

## Sending messages and handling approvals

1. Choose `+` beside Cloud workspace on the left to create a thread, state the goal in the composer and send it. The composer accepts multiple lines; Send key in Settings → General can be Enter, Ctrl + Enter or No shortcut hint.
2. To hand files to the model, drop them onto the composer, or upload them to the working directory first and let the agent read them. `+` holds the agent's preset questions and only fills the draft; type `/` for slash commands.
3. Messages sent while a reply is running enter the Queued strip above the composer. Drag to reorder, edit or remove them, or choose Interject to interrupt the current reply and send this message next. A queued message never answers an approval or an inquiry for you.
4. When a tool needs confirmation, a Tool Approval card appears above the composer with the summary, tool and type (Command execution / Patch write), and the command or patch content. Choose:
   - **Deny**: skip this step and tell the model it was denied;
   - **Approve once**: allow this single call;
   - **Approve session**: stop asking for the same tool later in this thread.
   An administrator configures the approval mode in Preset agents in the Admin: Full auto (default), confirm commands, or confirm every write and command.
5. If the model backend returns "Quota balance is insufficient. Please wait for the next grant or contact an administrator.", the model request is not sent. Check the remaining quota in Settings → Account or ask an administrator to adjust it.

![Cloud Tool Approval card: summary, command, Deny, Approve once, Approve session](art/guide-cloud-approval.png)
*Figure 1: The Tool Approval card. Review the summary and command first, then choose Deny, Approve once or Approve session.*

## Workspace and files

- Each Cloud account has one fixed Cloud workspace; file tools read and write only inside that folder. Files are not cleaned up automatically: uploads and generated files stay on the Server.
- **Upload**: choose the upload button in the working directory toolbar to pick files (uploaded to the current folder), or drag files and folders onto the working directory. Each workspace file can be up to 4 GB (streamed upload without buffering in page memory); chat attachments can total up to 200 MB per upload, and a chat attachment that must be saved long-term into the workspace is capped at 10 MB each.
- **Search and clear**: the magnifier searches by file name; the broom clears the entire working directory and deletes all files and subfolders permanently; refresh reloads the tree.
- **Multi-select**: Ctrl / ⌘ click toggles one item, Shift click selects a range; the context menu then downloads or deletes the selection in bulk.
- **Context menu**: files offer Refresh, Preview, Download, New folder, New file, Move up one level, Rename, Quote in chat, Properties and Delete; folders also offer Open and Download as zip; empty space offers refresh, new items, download the current folder as zip or clear.
- **Preview and edit**: double-click a file or choose Preview. Text and Markdown switch between Source, Preview and Edit and can be saved in place; HTML opens on its rendered view; images, SVG, PDF, audio, video and GLB / glTF models preview directly. Word, spreadsheet, presentation and drawio flowchart files can be edited online when the matching editing service is enabled; otherwise download them for local editing.

![Cloud file preview dialog: rendered Markdown with Edit, Save and Download buttons](art/guide-cloud-file-preview.png)
*Figure 2: File preview. Markdown switches between rendered preview, source and edit; Save writes back to the workspace, and Download keeps a local copy.*

## Quota and account

- Settings → Account shows your profile, statistics, remaining quota, daily grant and 14-day run / token / quota trends.
- Regular users receive 1000 credits per day, granted once on the first use of the day; unused balances accumulate, and days without use are not backfilled. Each model request costs 1 credit, including the next model call in a tool loop, compaction summaries and failed retries. Streaming chunks, running a tool on its own and history replay do not consume credits.
- Administrator accounts are not limited by quota balance. An administrator can set the balance directly or grant / deduct credits under User management in the Admin; members cannot raise their own quota. See [Quota and token usage](topic:concepts-quota-and-token-usage) for the full rules.
- The same page also edits your avatar, username and password, signs you out, and opens the Behold Wunder 3D view.

![Cloud Settings, Account page: statistics, remaining quota, daily grant and quota rule](art/guide-cloud-settings-account.png)
*Figure 3: Settings → Account. Below the statistics sit the remaining quota, daily grant and the "Each model request costs 1 credit" rule; further down are the 14-day trends, Log out and Behold Wunder.*

## Background runs and threads

- Threads run on the Server. Switching or creating threads, refreshing the page or going briefly offline does not cancel a running thread. After reconnecting, state and pending approvals are restored from saved events without reopening the page.
- Right-click a thread row or hover it to Rename, open Trajectory or Archive. The trajectory view lays out input, model and tool lanes by turn, supports search and exports the log.
- Archived threads disappear from the left column; restore or permanently delete them in Settings → Archived threads.
- **Interlink**: [sign in to the same account](topic:interlink-index) on your computer or phone and enable sharing as needed. Click the device name at the top left in Cloud to [switch devices and send a task](topic:interlink-cloud-control). In [Settings → My devices](topic:interlink-devices), check the connection, disconnect or clear the snapshot.

## Boundaries

- **No interactive terminal**: the browser cannot run commands directly; the agent runs commands in the Server sandbox and you can watch background task output from the left of the composer. Use [Desktop](topic:forms-desktop-usage) for an interactive terminal.
- **No access to un-uploaded local files**: the Cloud workspace lives on the Server. To work with local folders directly, use Desktop or access an authorized remote workspace through device interlink.
- **Cloud and the Admin are separate interfaces**: Cloud serves members, the Admin serves administrators. Ordinary members never see the Admin; models and quota are managed by administrators.
- **Administrators decide which models you can use**: the composer only switches among models configured and granted to you. If the list is empty or access is denied, contact an administrator.

<!-- topic id="forms-cloud-runtime" block="forms" title="Runtime" group="Cloud" keywords="Cloud Runtime,What it is made of,Resource floor" -->

The Cloud is a workbench in a browser and is not a process of its own: a dedicated web container serves the pages read-only, while data, model calls and tool execution live on the Server. Its runtime is therefore one Server deployment.

## What it is made of

| Service / container | Default port | Role |
| --- | --- | --- |
| Server `wunder-server` | 18000 | Agent scheduling, tool execution, model calls, `/wunder/*` APIs and Admin pages |
| Cloud pages `wunder-nginx` | 18001 (mapped to container port 80) | Serves the frontend static files and proxies `/wunder` (including WebSocket) and `/docs` to the Server |
| Frontend build `wunder-frontend` | none | Builds `frontend/dist` at startup and exits; it does not run permanently |
| Sandbox `wunder-sandbox` | 9001 (inside the container network) | Isolated environment for commands and code; not published on the host |
| PostgreSQL | 5432 (localhost only) | Business data; small single-host setups may use SQLite |
| OnlyOffice | 18080 | Online editing for Word, spreadsheets and presentations |
| draw.io | 18081 | Online editing for flowcharts |
| extra-mcp | 18004 | Extra MCP service entry |

Ports can be overridden with environment variables: `WUNDER_HOST` / `WUNDER_PORT` for the Server and `NGINX_PORT` for the Cloud pages; the other services expose their port variables in the compose files. When changing the Server port, update the web container's proxy upstream and the access URLs as well.

## Resource floor

- At least 4 GB of free memory. The Server, database, sandbox and document services run together; when OnlyOffice, draw.io and browser automation are enabled at the same time, size memory to the actual load — the headroom decides whether concurrent work queues.
- Disk follows workspace files, uploads and knowledge data, OnlyOffice data and browser caches. Leave room for building images and frontend assets on the first start as well.
- Timezone defaults to `Asia/Shanghai`; edit `TZ` in the compose file for another timezone.

## Database

PostgreSQL 16 starts with compose by default. Small single-host deployments can switch the storage backend to SQLite and drop the PostgreSQL container, at the cost of different concurrent-write and backup behaviour. The database and file data live under `config/data/`; stop the service and back up the database plus the whole data directory before upgrading or migrating.

## Client requirements

- Browser: a recent version of Chrome, Edge, Firefox or Safari. The pages are a Vue 3 + TypeScript single-page app; no plugin or client program is needed, and no local Python or browser engine runs on the client.
- Widescreen uses two columns: the left sidebar and the timeline on the right. Narrow screens collapse the sidebar into a drawer automatically.
- Network: the browser talks to the Cloud page port only; `/wunder` APIs and the WebSocket long connection go through that same port. Behind a reverse proxy or HTTPS, make sure WebSocket upgrades and large uploads are not blocked.
- Online file editing, device interlink and similar features depend on browser APIs and the matching Server services; see [Cloud Usage](topic:forms-cloud-usage) for the boundaries.

## How it relates to the other forms

- The Admin shares the Server port; see [Admin Runtime](topic:forms-admin-runtime).
- Desktop, Android and the CLI can sign in to the same Server as interlinked devices; the Cloud reaches their workspaces and threads through the device selector in the left column. See [Device interlink](topic:capabilities-interlink).
- Commands and file access in the sandbox reuse the engine, so tool semantics match Desktop; the difference is that execution happens inside a Server container rather than on the user's machine.

<!-- topic id="forms-cli-deploy" block="forms" title="Deployment" group="CLI" keywords="CLI Deployment,System requirements,Getting and installing" -->

`wunder-cli` is the terminal entry point of the same engine. It is a single executable, installs no service, and listens on no port. It can share the desktop install root and configuration, or be built and used on its own.

## System requirements

| Platform | Versions and artifact |
| --- | --- |
| Windows | Windows 7 x86 (GNU), Windows 10/11 x64 (MSVC); executable is `wunder-cli.exe` |
| Linux | x64 / arm64, built against an Ubuntu 18.04 sysroot |
| Terminal | UTF-8 and wide-character support; an xterm-compatible terminal is recommended. A minimal `TERM` falls back to plain borders and colors |

## Getting and installing

1. **With the desktop package**: the binary is installed at `<install root>/bin/wunder-cli`; on Linux, `<install root>/bin/wunder` is a compatibility link. Supplements under `<install root>/opt/` (commands, Git, search, Python, etc.) are reused.
2. **Standalone build**: run `cargo build --release -p wunder-cli`; the output is `target/release/wunder-cli`. The executable starts by itself, but `opt/` is empty until a supplement bundle is imported, so command execution, Python, Git and similar capabilities are unavailable until then.
3. Add the executable directory to `PATH` or call it by full path. No service installation or administrator rights are required.

## Starting

```bash
# Open the interactive UI in the current directory
wunder-cli

# Use another workspace directory
wunder-cli -C ~/project

# Enter the UI with an initial prompt
wunder-cli "List the files here and explain the project layout"

# Run one task without a UI
wunder-cli exec "Count Markdown files in the workspace"

# Read the task from stdin
cat task.txt | wunder-cli exec -

# Override the UI language
wunder-cli --lang en-US
```

- With no arguments, the full-screen UI opens only when stdin, stdout and stderr are all TTYs; redirected or piped runs fall back to one-shot execution for scripts and `curl … |` style calls.
- A positional `PROMPT` is sent immediately after the UI starts.
- The workspace defaults to the launch directory; `-C/--cd DIR` selects another.

## Common global options

| Option | Meaning |
| --- | --- |
| `-m, --model <NAME>` | Select a model, overriding the configured default |
| `--approval-mode <MODE>` | `on-request`, `never` or `suggest`; legacy words `auto_edit` and `full_auto` are still accepted |
| `-s, --sandbox <MODE>` | `read-only`, `workspace-write` (default) or `danger-full-access` |
| `-C, --cd <DIR>` | Set the workspace directory |
| `--session <ID>` | Open or create a specific session |
| `-p, --profile <NAME>` | Layer `~/.wunder/profiles/<NAME>.toml` on top of user config |
| `--config <PATH>` | Use a specific engine config; default `WUNDER_HOME/config/wunder.yaml` |
| `--temp-root <DIR>` | Set the runtime temp directory; default `WUNDER_HOME/temp` |
| `--user <ID>` | Logical user ID; defaults to `local_user` in single-user mode |
| `--lang <LOCALE>` | UI language, e.g. `zh-CN`, `en-US` |
| `--json` | Emit JSONL events (script contract) |
| `--no-stream` | Disable streaming output |
| `--attach <FILE>` | Attach a local file or image to the next request; repeatable. `exec` and `resume` also define their own flag |
| `--strict-config` | Fail on unknown keys in user configuration files |

Run `wunder-cli --help` or `wunder-cli <command> --help` for the full list.

## Files and data locations

| Item | Default location | Notes |
| --- | --- | --- |
| Program | `<install root>/bin/wunder-cli` | `wunder-cli.exe` on Windows |
| `WUNDER_HOME` | `~/.wunder` | Override with the environment variable |
| Engine config | `$WUNDER_HOME/config/wunder.yaml` | Shared with the desktop app, read and written by the runtime |
| User config | `$WUNDER_HOME/config.toml` | CLI user layer, higher priority than engine config |
| Runtime state | `$WUNDER_HOME/temp` | Override with `--temp-root`; legacy `cli/WUNDER_TEMP` is migrated on start |
| Sessions and data | `$WUNDER_HOME/data` | SQLite storage by default, shared with the desktop app |
| Supplements | `$WUNDER_HOME/opt` | Supplements imported by the desktop app live here |
| Workspace | Launch directory or `-C` target | Also the default sandbox boundary |

`--profile`, `--temp-root`, `--config` and similar flags affect only the current process.

## First checks

```bash
wunder-cli doctor              # paths, config, assets and TLS roots
wunder-cli doctor --verbose    # also prints effective security/config summary
wunder-cli config path         # engine, user, profile and project config paths
wunder-cli config validate     # validate every config layer
wunder-cli tool list           # tools available to the agent
```

To test HTTPS with the current certificate roots, run `wunder-cli doctor --tls-probe https://<host>`.

## Upgrading

Replace the executable; `WUNDER_HOME`, configuration and session data are kept. A desktop package upgrade replaces the binary and `opt/` together. After upgrading, run `wunder-cli doctor` once to confirm the config, prompt assets and skill runner are still recognized.

See [Desktop Runtime](topic:forms-desktop-runtime) for shared supplements, [CLI Interface](topic:forms-cli-ui) for the terminal UI and [CLI Usage](topic:forms-cli-usage) for commands and workflows.

<!-- topic id="forms-cli-ui" block="forms" title="Interface" group="CLI" keywords="CLI Interface,Main screen,Keys" -->

The CLI is a keyboard-first full-screen terminal UI: session title and workspace at the top, conversation and tool output in the middle, composer and status bar at the bottom. It shares the engine with the desktop app, so models, tools, skills and session data are the same.

## Main screen

![wunder CLI: slash command list and composer](art/guide-cli-tui.png)

*Figure 1: `/help` slash command list; the bottom bar shows workspace, thread center entry, model and context usage.*

- **Top**: `wunder CLI`, version and current workspace.
- **Conversation**: user input, model reasoning/replies, tool cards and results in order. Tool cards fold; long output scrolls inside the card.
- **Composer**: `>` prompt. Type `/` for the command palette, `!` for a direct shell command, `@`, `#`, `$` for file, skill and tool completion.
- **Status bar**: workspace path, thread center entry, active model and context usage; narrow terminals truncate the middle.
- **Run notices**: queued messages, background tasks and warnings appear above the composer or in the status bar; press `F2` to open the notices panel.

## Keys

| Key | Action |
| --- | --- |
| `/` | Open the slash command palette; keep typing to filter |
| `Enter` | Send; in the palette, accept the selected command/candidate |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert a newline. `Shift+Enter` needs modifier reporting; VTE terminals use `Alt+Enter` or `Ctrl+J` |
| `!` | Run `!command` directly in the shell; requires approval policy `never` |
| `Tab` | Complete the first candidate |
| `@` / `#` / `$` | File / skill / tool mention completion |
| `Ctrl+V` | Paste an image; images and files can also be dropped onto the window |
| `Alt+,` / `Alt+.` | Lower / raise reasoning effort (`low`, `medium`, `high`) |
| `Ctrl+R` / `Ctrl+S` | Search composer history backward / forward |
| `↑` | With queued messages and an empty composer, recall the latest queued message; otherwise browse history or move in a popup |
| `Esc` | Jump back to latest when scrolled away; interrupt the running turn; clear the draft when idle |
| `Ctrl+C` | Cancel a model wizard or clear the draft first; while running, interrupt once and press again in the exit window to quit; when idle, press twice to quit |
| `Ctrl+G` | Edit the current draft in an external editor (same as `/edit`) |
| `Ctrl+O` | Copy the last assistant reply |
| `Ctrl+L` | Clear the screen and start a new thread |
| `Ctrl+N` | Start a new thread without interrupting the running turn |
| `Ctrl+T` | Open the full transcript with every card expanded |
| `Alt+R` | Toggle raw output for copy-friendly plain text |
| `F2` | Toggle the run notices panel |
| `F3` | Switch focus between conversation and composer; `Enter` expands or folds the selected active card |
| `F4` | Toggle mouse mode: app clicks ↔ native terminal selection |
| `?` | Show the shortcuts panel; `Esc` closes it |
| `PageUp` / `PageDown` | Scroll the conversation |
| `←` | Open the thread center when the composer is empty |
| `Ctrl+]` | Skip the current question in a question panel; `Backspace` clears choices |

In mouse mode, click selects, drag copies, double-click selects a word, `Ctrl+click` opens a link. Press `F4` to return to native selection.

## Thread center

Press `←` in an empty composer to open the thread center. On wide terminals the thread list is on the left and the current chat stays on the right; narrow terminals switch focus between the two panes.

- Grouped by **workspace** by default; the header shows the current filter and counts. The first page loads 20 rows; select "Show more" and press Enter to load another 20, keeping at most 200.
- `↑` / `↓`, `PageUp` / `PageDown` select; `Enter` opens the selected thread and focuses chat while keeping the list visible.
- `→` or `l` focuses the right-hand chat; press `←` in an empty composer to return to the list.
- `Tab` / `Shift+Tab` cycle status filters: All, Needs you, Working, Ready, Inactive.
- `g` cycles grouping: directory, parent lineage, status; `/` searches title, workspace or session; `r` refreshes.
- `t` opens the selected thread's trajectory; `x` twice force-terminates it (any other key cancels); `Esc` or `q` exits.
- Switching to a thread in another directory warns that the workspace changed; later model tools, `!` commands, file completion and Git status use the target directory.

## Trajectory view

Run `/trajectory` (alias `/trace`) or `wunder-cli trajectory` to open the trajectory view. Figure 2 uses a synthetic stress thread and shows the lane timeline, ledger and detail pane.

![wunder CLI trajectory view: lane timeline, ledger and details](art/guide-cli-trajectory.png)

*Figure 2: trajectory view. Input, model and tool lanes with a usage band sit above; the ledger is on the lower left and tabs for the selected item on the right.*

- **Layout**: the top bar shows session ID, turn scope and active view; the three lanes represent input, model and tools; the ledger aligns user rounds and model rounds; wide terminals show details side by side, narrow terminals use `i` to focus details.
- **Navigation**: `↑↓` / `j k` select; `Enter` enters the current user turn; `Esc` backs out through list, global view and session; `q` or `Ctrl+C` closes.
- **View controls**: `d` toggles order / real duration; `x` toggles total usage / incremental bar; `+` / `-` zoom, `0` resets; `t` folds all turns, Space folds the current turn, `c` folds same-model tool calls.
- **Search and details**: `/` searches thread bodies (up to 20 hits; Enter submits, Esc clears); `i` or `→` toggles detail focus; `Tab` / `Shift+Tab` switch Overview, Preview, Raw and Timing tabs; `y` copies the active tab; `r` refreshes; `f` toggles live follow; `e` exports full JSONL into the launch directory.
- **Mouse**: click ledger rows to select, click the lane timeline or usage band to jump, wheel to scroll.

## Script output

`wunder-cli exec --json` writes one JSON object per line with fixed event names:

- `thread.started`, `turn.started`
- `item.started`, `item.updated`, `item.completed`
- `turn.completed`, `turn.failed`, `error`

Each item has a stable ID and typed body. Long output keeps the tail and marks truncation, so scripts do not need to parse the model's own event vocabulary. Failed runs exit non-zero.

See [CLI Runtime](topic:forms-cli-runtime) for configuration, permissions and troubleshooting, and [CLI Usage](topic:forms-cli-usage) for subcommands and slash commands.

<!-- topic id="forms-cli-usage" block="forms" title="Usage" group="CLI" keywords="CLI Usage,Common workflows,First session" -->

The CLI puts model chat, tool execution and local data in one terminal. This page starts with ready-to-run workflows, then lists subcommands and slash commands.

## Common workflows

### First session

```bash
cd ~/project
wunder-cli
```

Enter a task such as "List the current directory and explain each top-level file". Seeing model output, tool cards and a final reply means the model, tools and workspace are working. If no model is configured, the UI tells you to add an endpoint with `/model add`.

### One-shot task

```bash
wunder-cli exec "Count files in each module under src"
wunder-cli exec --output-last-message result.md "Summarize the install steps in README"
cat prompt.txt | wunder-cli exec -
```

`exec` never enters the UI. Omit the prompt or pass `-` to read stdin. `-o/--output-last-message` writes only the last assistant reply to a file, which fits pipelines. Tasks that modify files still obey the active sandbox and approval policy.

### Resume a thread

```bash
wunder-cli resume --last
wunder-cli resume <SESSION_ID>
wunder-cli resume <SESSION_ID> "Continue the previous change" --attach screenshot.png
```

Find session IDs in `/status`, `trajectory` or the thread list. `--all` includes sessions from other workspaces.

### Attach files and images

- Drag a file or image onto the terminal window.
- Press `Ctrl+V` to paste an image in the UI.
- Run `/attach <path>` to queue an attachment; `/attach list` shows the queue, `/attach drop <index>` removes one, `/attach clear` empties it. On startup use `--attach <file>` (repeatable).

Attachments are sent with the next request only. Text files are read as content; images go straight into model context.

### Check and troubleshoot

```bash
wunder-cli doctor
wunder-cli doctor --verbose
wunder-cli doctor --tls-probe https://api.example.com/v1/models
wunder-cli config show
wunder-cli config validate
wunder-cli tool list
```

`doctor` is read-only. When model calls fail, check the model name and endpoint in `config show`, then use `--tls-probe` to separate certificate/network issues.

## Subcommands

| Subcommand | Alias | Purpose |
| --- | --- | --- |
| `exec` | `e` | Run one task without UI; `--json`, `--attach`, `-o/--output-last-message`, `--color auto\|always\|never` |
| `resume` | — | Resume a session; `--last`, `--all`, optional prompt and `--attach` |
| `trajectory` | — | Inspect, search and export thread trajectories |
| `tool` | — | List or run tools without the agent loop |
| `mcp` | — | Manage local MCP servers |
| `skills` | — | Manage local skills for the current user |
| `config` | — | `show`, `path`, `validate` |
| `doctor` | — | Diagnose the local runtime |
| `cloud` | — | Cloud login, interlink devices, workspace, threads and approvals |
| `completion` | — | Generate shell completion scripts |
| `stress-thread` | — | Generate a synthetic thread for rendering stress tests |

### trajectory

```bash
wunder-cli trajectory                    # most recent thread
wunder-cli trajectory <SESSION_ID>
wunder-cli trajectory --search "keyword"  # body search, at most 20 hits
wunder-cli trajectory --item <ITEM_ID>
wunder-cli trajectory --turn <ROOT_TURN_ID> --limit 120
wunder-cli trajectory --before 120       # older cursor; conflicts with --after
wunder-cli trajectory --raw              # projection JSON
wunder-cli trajectory --export trace.jsonl
wunder-cli trajectory --export -         # export to stdout
```

`--export` cannot be combined with `--search`, `--item`, `--before`, `--after` or `--turn`. Export is full JSONL for offline analysis.

### tool

```bash
wunder-cli tool list
wunder-cli tool run read_file --args '{"path":"README.md","limit":80}'
wunder-cli tool run list_files --args '{"path":".","top_level_only":true}'
```

Tool names and arguments match what the model sees. `tool list` prints built-in tools and built-in skill names; the run does not create a conversation turn, so it is a quick permission/workspace check.

### mcp

```bash
wunder-cli mcp list
wunder-cli mcp get <name>
wunder-cli mcp add <name> --endpoint https://example.com/mcp --transport streamable-http --allow-tools tool_a,tool_b
wunder-cli mcp enable <name>
wunder-cli mcp disable <name>
wunder-cli mcp test <name>
wunder-cli mcp login <name> --bearer-token <TOKEN>
wunder-cli mcp logout <name>
wunder-cli mcp remove <name>
```

`mcp list --json` and `mcp get <name> --json` are machine-readable. `login` stores credentials in the local user tool config; never put tokens into command history or commit them.

### skills

```bash
wunder-cli skills list
wunder-cli skills root
wunder-cli skills upload ./my-skill.zip
wunder-cli skills upload ./my-skill --replace
wunder-cli skills enable my-skill
wunder-cli skills disable my-skill
wunder-cli skills remove my-skill
```

`upload` accepts a `.zip`, `.skill` package or a skill directory; `--replace` overwrites conflicting files. `skills list --json` is available for scripts.

### config and completion

```bash
wunder-cli config show       # effective values and source layer
wunder-cli config path       # engine, user, profile and project paths
wunder-cli config validate   # validate every layer
wunder-cli completion bash > ~/.local/share/bash-completion/completions/wunder-cli
wunder-cli completion zsh
wunder-cli completion fish
```

### cloud

`cloud` is the CLI entry to a cloud server. All operations call the server API; nothing listens locally.

```bash
wunder-cli cloud login --server http://<host>:18000 -u <username>
wunder-cli cloud status
wunder-cli cloud models
wunder-cli cloud refresh
wunder-cli cloud devices
wunder-cli cloud agents
wunder-cli cloud logs --flush
wunder-cli cloud logout
```

Interlink and remote work commands:

```bash
wunder-cli cloud ws ls [PATH] [--offset N] [--limit N]
wunder-cli cloud ws cat <PATH> [--lines 200]
wunder-cli cloud ws pull <REMOTE_PATH> [-o LOCAL_PATH] [--force]
wunder-cli cloud ws push <LOCAL_PATH> [-d REMOTE_PATH]
wunder-cli cloud threads [--to cloud|device:<id>] [--limit 50] [--json]
wunder-cli cloud thread show <THREAD_ID> [--to ...] [--limit 20] [--raw]
wunder-cli cloud thread cancel <THREAD_ID> [--to ...]
wunder-cli cloud thread answer <THREAD_ID> <APPROVAL_ID> approve_once|approve_session|deny [--to ...]
wunder-cli cloud send [--to ...] [--thread ID] [--title TITLE] [--agent AGENT] [--attach] [--seconds 180] "message"
wunder-cli cloud watch --thread <THREAD_ID> [--to ...] [--seconds 300]
wunder-cli cloud audit [--limit N] [--offset N] [--action ACTION] [--device DEV] [--since T] [--until T] [--csv]
wunder-cli cloud approve <COMMAND_ID> [--yes]
wunder-cli cloud share off|summary|full
```

`share` sets local sharing: `off` disables access, `summary` shares status only and `full` allows workspace and thread access within the granted scope. Authorized operations from Cloud do not prompt individually on the device. See [Interlink permissions](topic:capabilities-interlink).

## Interactive session and slash commands

Type `/` in the composer to open the command palette. Commands with arguments ask for values after selection; multi-field commands such as `/model add` prompt step by step. `/help` prints the same list.

| Command | Purpose and arguments |
| --- | --- |
| `/help` (`/h`) | List slash commands |
| `/status` | Session ID, model, tool-call mode, approval policy, sandbox, context/token usage, workspace and temp dir |
| `/resume` (`/r`) | Resume a thread: picker with no args; accepts `list`, `last`, a 1-based index, a session ID or `--all`; picker uses `↑↓`, `Enter`, `Esc` |
| `/trajectory` (`/trace`) | Open the current thread's trajectory; pass a session ID for another thread |
| `/new` | Start a new thread; a running turn keeps going in the background |
| `/clear` (`/cls`) | Clear the screen and start a new thread |
| `/model` | Show model state; `/model <name>` switches; `/model low|medium|high` sets effort; `/model <name> <effort>` sets both; `/model add [base_url api_key model [max_context]]` adds an endpoint and opens a step wizard when fields are missing |
| `/permissions` (`/perm`) | Show approval, sandbox and workspace boundary; set approval with `never|on-request|suggest` or sandbox with `workspace-write|read-only|danger-full-access` |
| `/plan [request]` | Ask for a step-by-step plan before acting; unavailable while a turn runs |
| `/goal` | Show the persistent goal; `/goal <objective>` creates, `/goal edit <objective>` updates, `/goal pause`, `/goal resume`, `/goal clear` control it. Stored per session |
| `/edit` | Edit the current draft in an external editor (same as `Ctrl+G`) |
| `/init [force]` | Create an `AGENTS.md` template in the workspace; `force` overwrites |
| `/attach [list|clear|drop <index>|<path>]` | Manage attachments for the next turn |
| `/diff` | Show Git changes in the workspace |
| `/review [request]` | Ask the assistant to review current changes |
| `/skills [list|enable <name>|disable <name>|root]` | List and toggle local skills |
| `/mcp [list|get|add|enable|disable|remove|login|logout|test] ...` | Manage MCP servers; no args or `?` prints usage |
| `/rename <title>` | Rename the current thread |
| `/compact` | Compress the current context into a summary |
| `/context` | Show the context window composition |
| `/config [show|edit]` | Show the config snapshot or edit `~/.wunder/config.toml`; other arguments point you to `/model add` |
| `/exit`, `/quit` (`/q`) | Exit |

Commands such as `/model`, `/plan`, `/config`, `/compact` and `/rename` wait until the current turn finishes; the UI tells you when to retry.

## Scripts and JSONL

`wunder-cli exec --json "task"` emits JSONL in this order:

1. `thread.started` — thread ID;
2. `turn.started`;
3. `item.started` / `item.updated` / `item.completed` — model text, tool calls and command output, each with a stable ID and type;
4. `turn.completed` or `turn.failed`;
5. `error` for request-level failures.

Long text and command output are capped with the tail kept and a truncation marker. Parse these events in scripts rather than human-readable output.

## Concurrency and interruption

- You can type and send while a turn is running; messages are queued. With an empty composer, `↑` or `Alt+Up` recalls the latest queued message for editing.
- `Esc` interrupts the running turn; when scrolled away it first jumps back to latest. When idle it clears the draft.
- `Ctrl+C` clears the draft or cancels a model wizard first; while running, press once to interrupt and again within the window to quit; when idle press twice. `/exit` quits in one step.
- `Ctrl+L` clears the screen and starts a new thread; `Ctrl+N` only starts a new thread while the current turn keeps running. `Ctrl+T` opens the full transcript; `Alt+R` toggles raw plain text.

## Limits of the CLI form

- No GUI, tray, system notifications, voice input or screenshot attachment; screenshots taken by the desktop-control tool still return with tool results.
- `cloud` is a subcommand, not a slash command; channels and the knowledge base have no CLI management UI.
- Long-term memory and scheduled tasks are available through engine tools when enabled, but there is no dedicated management panel; data is shared with other local forms.
- Multi-user governance, update publishing and debug panels live in the admin console; see [Admin Deployment](topic:forms-admin-deploy) and [Admin Usage](topic:forms-admin-usage).

See [CLI Deployment](topic:forms-cli-deploy) for startup and paths, [CLI Runtime](topic:forms-cli-runtime) for config and permissions, and [CLI Interface](topic:forms-cli-ui) for keys and views.

<!-- topic id="forms-cli-runtime" block="forms" title="Runtime" group="CLI" keywords="CLI Runtime,Components,Launch modes" -->

The CLI runs the engine locally: no server, no GUI process. It shares `WUNDER_HOME`, engine config, SQLite data and `opt/` supplements with the desktop app.

## Components

| Part | Default location | Purpose |
| --- | --- | --- |
| Program | `<install root>/bin/wunder-cli` | Single binary; `wunder-cli.exe` on Windows |
| Engine config | `$WUNDER_HOME/config/wunder.yaml` | Models, tools, approval policy; shared with desktop |
| User config | `$WUNDER_HOME/config.toml` | CLI user layer with higher priority |
| Profile | `$WUNDER_HOME/profiles/<name>.toml` | Layered with `-p/--profile` |
| Project config | `<workspace>/.wunder/config.toml` | Applies inside one project |
| Runtime temp | `$WUNDER_HOME/temp` | Session temp files and editor drafts; override with `--temp-root` |
| Data | `$WUNDER_HOME/data` | SQLite sessions, history and settings; override with `WUNDER_STORAGE_DATA_ROOT` |
| Supplements | `$WUNDER_HOME/opt` | Python, Git, search, browser, etc. |

## Launch modes

- **Interactive UI**: when stdin, stdout and stderr are all TTYs, the full-screen TUI starts with mouse support, image paste and drag-and-drop.
- **One-shot**: if any standard stream is not a TTY, the CLI falls back to headless execution for pipes, scripts and CI.
- **Explicit script entry**: use `wunder-cli exec --json` when you need the JSONL contract.
- **No listening port**: no HTTP service or background daemon. Cloud commands only make outbound connections.

## Config layers

Lowest to highest precedence:

1. Built-in defaults
2. `$WUNDER_HOME/config.toml`
3. `profiles/<name>.toml` selected by `-p <name>`
4. `<workspace>/.wunder/config.toml`
5. Command-line flags

Frequently used user keys:

```toml
model = "my-model"
model_reasoning_effort = "medium"     # low | medium | high
approval_policy = "never"             # never | on-request | suggest
sandbox_mode = "workspace-write"      # workspace-write | read-only | danger-full-access
project_doc = true                    # snapshot workspace AGENTS.md for new threads
project_doc_max_bytes = 32768
language = "zh-CN"                    # zh-CN | en-US
notify = "bell"                       # off | bell | osc9 | command
notify_when = "unfocused"             # always | unfocused

[provider]
base_url = "https://api.example.com/v1"
api_key = ""
max_context = 128000
```

- `/config edit` opens `~/.wunder/config.toml` in your editor and applies the result to the running session.
- `/model add` writes a new endpoint to the engine config shared with the desktop app.
- Use `wunder-cli config validate` to check TOML syntax and keys; `--strict-config` turns unknown keys into errors.
- `wunder-cli config show` prints the effective value and the layer it came from. Check it first when a config change seems ignored.

## Permissions

The CLI starts with `approval_policy = never` and `sandbox_mode = workspace-write`: reads, writes and command execution inside the workspace need no approval; the workspace boundary is enforced by the sandbox.

| Dimension | Value | Behavior |
| --- | --- | --- |
| Approval | `never` | Never ask; the sandbox boundary is the guard |
|  | `on-request` | Writes are free; execution and controlled actions require approval |
|  | `suggest` | Writes and execution both require approval |
| Sandbox | `workspace-write` | Read and write inside the workspace only |
|  | `read-only` | Writes and execution need approval; denied in non-interactive runs |
|  | `danger-full-access` | No workspace boundary; use with care |

- `/permissions` shows the current policy, sandbox and workspace root; set either dimension directly, e.g. `/permissions never`, `/permissions workspace-write`.
- `!` direct shell execution is only available when the approval policy is `never`; otherwise the CLI asks you to switch policy first.
- Non-interactive writes and commands obey the same policy and sandbox; in `read-only` they fail instead of waiting for approval.
- After switching to a thread from another directory, file tools, `!` commands, completion and Git status use the new workspace boundary.

## Diagnostics and troubleshooting

`wunder-cli doctor` reports launch directory, temp directory, project root, user ID, model, approval mode, config file, i18n messages, prompt root, skill runner and TLS roots. `--verbose` adds the effective `allow_commands`, `allow_paths` and `skills_paths` summary. `--tls-probe <url>` probes an HTTPS endpoint with the active certificate roots.

| Symptom | Check |
| --- | --- |
| Config not found or wrong paths | `echo $WUNDER_HOME`, `wunder-cli config path`; check `--config` and `-C` overrides |
| Commands, Python or Git unavailable | Verify supplements in `$WUNDER_HOME/opt`; run `wunder-cli doctor --verbose` |
| Config change ignored | `wunder-cli config show` to see which layer wins; check workspace config or profile |
| Model request fails | Check model name and endpoint in `config show`; run `--tls-probe`; check proxy variables |
| Write or command rejected | Inspect `/permissions`; confirm target path is inside the workspace |
| Garbled UI | Set UTF-8 terminal encoding and a complete `TERM` such as `xterm-256color` |
| Strange session state | Exit and inspect with `wunder-cli trajectory <session>`; isolate a test with `--temp-root` |

## Not in the CLI

- No GUI, tray, system notifications or voice input. Images go through paste, drag-and-drop or `--attach`.
- No `cloud`, `channel` or `knowledge` slash commands. Cloud connection uses the `cloud` subcommand; knowledge management lives in other forms.
- No admin panel or server governance UI; use [Admin Deployment](topic:forms-admin-deploy) for multi-user governance.
- No dedicated cron slash command, but the engine's scheduled-task tool is available when enabled, and its data is shared with the desktop app.

See [CLI Deployment](topic:forms-cli-deploy) for setup, [CLI Interface](topic:forms-cli-ui) for the TUI and [CLI Usage](topic:forms-cli-usage) for commands and workflows.

<!-- topic id="forms-admin-deploy" block="forms" title="Deployment" group="Admin" keywords="Admin Deployment,Entry and prerequisites,Deployment steps" -->

The admin console is not a separate application. It is a set of native HTML + JS pages served by the server on the same port as the server API.

## Entry and prerequisites

- **Entry**: open `http://<host>:18000/` in a browser. The port equals the server port, 18000 by default (`WUNDER_HOST` / `WUNDER_PORT` override it).
- **Prerequisite**: a running server deployment, see [Cloud Deployment](topic:forms-cloud-deploy). Local-only Desktop and CLI do not need the admin console.
- **Browser**: a recent Chrome, Edge, Firefox or Safari. The console is table- and chart-heavy; narrow screens work but are inefficient, so use at least 1280 px width.

| Path | Purpose |
| --- | --- |
| `/` | Admin static pages |
| `/wunder/*` | Server API and admin endpoints |
| `/wunder/sync/mcp` | Sync MCP endpoint; reachable only after enabling it in the Sync panel |
| `/wunder/external/workflows` | External workflow entry (stream URL `/wunder/external/workflows:stream`) |
| `/docs/` | Embedded manual and API docs |

## Deployment steps

1. Start the server as described in the server deployment docs (Docker Compose or a standalone binary).
2. Verify port 18000:

   ```bash
   curl -I http://<host>:18000/
   curl -s http://<host>:18000/wunder/admin/settings
   ```

   The first returns HTML; a 401 from an unauthenticated API call is expected.
3. Open `http://<host>:18000/` and pass the Tree of Life pattern lock.
4. After login, initialize the console: check System Settings, configure models, create org units and accounts, configure a preset agent, then enable the sync interface or publish updates as needed.

### Login

Use the address and sign-in procedure provided by your administrator on a restricted network. The console can change accounts, models and permissions. Do not expose it to the public internet or rely on the pattern lock alone.

Changing the administrator password can prevent the current pattern screen from signing in. Confirm a supported recovery method with your operator and test it in isolation before making changes. Do not restore a default password to regain access.

## Configuration and data locations

The admin console has no independent config or database; everything reads and writes server storage.

- Server config and storage paths are shared with the cloud frontend; see [Cloud Deployment](topic:forms-cloud-deploy) and [Cloud Runtime](topic:forms-cloud-runtime).
- Console settings are saved to server config. Items marked "Instant" apply on save; items marked "Restart required" need a server restart.
- The online update panel shows the release directory at the top; inside the container it defaults to `/app/config/data/releases`. Persist and keep it writable across upgrades.
- The browser stores only the admin session in `localStorage` (`wunder_admin_auth`), not business data. Static assets are served with `no-store`; refresh after a server update.

## Pre-launch checklist

| Check | How |
| --- | --- |
| Access | Restrict access to authorized administrators. Verify sign-out and recovery. |
| Models | Add and enable an LLM in Models, set it as default; add Embedding, ASR, TTS, Image or Video models if needed |
| Units and accounts | Build the org tree (max 4 levels) in Org Units; create accounts or enable self-registration in User Accounts |
| Preset agents | Create and set a default preset in Preset Agents; review customizable fields and visible units |
| Persistence | Keep the database volume, `config/data/releases`, workspaces and upload dirs on persistent storage |
| Backup | Back up PostgreSQL (or the SQLite file) and data directories regularly; stop the server before restoring |
| Monitoring | Open Internal Status and check CPU, memory, disk, logs, workspace usage, tool heatmap and thread status |

## Upgrade and rollback

- Upgrade the server image or binary and restart; admin pages ship with the server and need no separate build or install.
- Back up the database and release directory before upgrading. Roll back to the matching server version and data snapshot, not just page files.
- Admin pages are not cached. If old pages appear after an upgrade, force-refresh and clear site data.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| Page unreachable or connection refused | Server stopped or port not mapped; run `curl -I http://127.0.0.1:18000/` on the host and check `WUNDER_PORT` and container mappings |
| Page loads but APIs return 401 | Session or token expired; refresh and pass the pattern lock again; check that localStorage is not disabled |
| Sign-in fails | Check server availability. Contact your operator if sign-in settings recently changed. |
| Unit leader sees almost no menus | Expected: leaders only see User Accounts and Org Units, limited to their own unit |
| Saving settings fails | Check backend permission and config write access; frontend confirmation never replaces server authorization |
| Login or API fails behind a proxy | Forward `/`, `/wunder/*` and `/docs/`; preserve Host and Authorization headers; point the proxy at 18000 |

See [Admin Runtime](topic:forms-admin-runtime) for components and runtime behavior, [Admin Interface](topic:forms-admin-ui) for panels and [Admin Usage](topic:forms-admin-usage) for task workflows.

<!-- topic id="forms-admin-ui" block="forms" title="Interface" group="Admin" keywords="Admin Interface,Navigation overview,Panel groups" -->

The admin console is the server's governance and debugging backend for administrators and unit leaders; chat happens in desktop, cloud or CLI. The left sidebar has four collapsible groups, the right side shows the active panel, and logout stays at the bottom.

![wunder Admin Internal Status panel and four navigation groups](art/guide-admin-overview.png)

*Figure 1: Internal Status after login. The System group is expanded, showing Internal Status, System Settings, System Messages, Org Units, User Accounts, Threads, Online Updates and Sync Interface.*

## Navigation overview

| Group | Panel | Purpose |
| --- | --- | --- |
| **System (8)** | Internal Status | Process resources, service overview, tool heatmap, Token trend, thread status ratio |
| | System Settings | General, server, security, CORS, OnlyOffice, draw.io, RAGFlow, Firecrawl settings |
| | System Messages | Edit and push a notice shown to users on sign-in |
| | Org Units | Org tree, leaders, sort order, structure import |
| | User Accounts | Accounts, units, quotas, roles, online state, import/export, agent rebuild |
| | Threads | User statistics and cross-user thread list (read-only), log management, stress-thread cleanup |
| | Online Updates | Upload packages, build release entries, publish client update manifests |
| | Sync Interface | Toggle the system MCP endpoint, copy connection config, view call logs |
| **Agents (5)** | Model Config | LLM / Embedding / ASR / TTS / Image / Video models and defaults |
| | Preset Agents | Agent templates, cron templates, channel accounts, sync and bindings |
| | Companions | Import, export, preview and delete global animated companion packs |
| | Tool Manager | Built-in tools, MCP servers, knowledge bases, skills, tool visibility |
| | System Prompt | Prompt template packs, section files and build preview |
| **Debug (5)** | Debug Panel | Send requests to threads, inspect workspace and trajectory, run stability presets |
| | Throughput Test | Measure TTFT and generation speed across concurrency levels |
| | Performance Test | No model calls; measure internal pipeline latency at different concurrency |
| | WunderBench | Run benchmark banks through agents, score, compare and export |
| | Multimodal Debug | Direct tests for transcription, speech, image and video models |
| **Docs (2)** | Manual | Embedded full manual site |
| | API | Embedded API reference and common endpoints |

## Panel groups

### System

**Internal Status**: enable the time filter (start/end) at the top, set the monitored window (3 hours by default) and refresh; container builds may show a Release Memory button. The page covers system metrics (CPU, memory, uptime, disk, log usage, workspace usage, process/container memory), service overview (users, threads, tokens, average prefill/decode speed, average tokens), and charts (tool heatmap, token trend, thread status ring).

**System Settings**: common, server runtime, security, CORS, OnlyOffice, draw.io, RAGFlow and Firecrawl sections; Advanced exposes API Key, external auth key and external embed JWT settings. Badges mark Immediate or Restart required. Reset restores defaults before saving. Registration, allow-commands, allow-paths and deny-globs affect user-side behavior.

**System Messages**: fill title and body, check Push to users on sign-in and click Save and push. Saving new content creates a new revision, so users who acknowledged the old revision see it again. Disabling hides it.

**Org Units**: tree on the left, form on the right. Add a root or child unit, edit name, parent, sort order, leaders (comma-separated user IDs), and delete with confirmation. Maximum depth is 4 levels; cycles are rejected. Import Org Structure replaces the current tree from pasted JSON and migrates users on removed units to the selected target root unit; check the JSON and migration target before confirming. Expand all / collapse all are available.

**User Accounts**: left table shows online state per form (Cloud / Desktop / CLI), unit, quota, activity and last login; search by user ID/email and filter by unit; rows paginate. Right actions:
- Create user: username, email, password, unit, status, preset. The preset creates that user's single agent instance; empty uses the default preset.
- Batch import/export: Excel header needs `username` and `password`; optional `email`, `unit_id`, `status`, `roles`. Up to 1000 rows and 8 MB per file; duplicate or existing usernames are skipped while remaining rows continue. Export follows the current filters.
- Test users: seed test accounts per unit or delete test users in one action.
- Per-account actions: open the user frontend, force logout, settings (set quota balance directly or grant/deduct, reset password, set role `user/admin`, change unit), rebuild agent. Administrators are not quota-limited; rebuild never rewrites frozen thread system prompts or deletes sessions or workspace data.

**Threads** (panel title also reads User Accounts): focus is user statistics and the cross-user thread list. Filter by status (All / Active / Waiting answer / Queued / History) and feedback (up / down / none / mixed), 100 rows per page. Top actions include Log Management and Clean Up Throughput Threads. This page is read-only and has no goal editor.

**Online Updates**: three columns — Release directory (upload packages, see whether a file is included in a manifest, delete files), Published releases (version, published at, targets, import/remove entries), New release entry (version → Add target: target type, OS, arch, package file, notes, mandatory → Add to manifest → Publish manifest). Publishing applies immediately without restarting the server; desktop, CLI and supplement clients fetch by target platform.

![wunder Admin Online Updates: release directory, published releases and new release entry](art/guide-admin-updates.png)

*Figure 2: Online Updates. Upload files on the left, inspect published releases in the middle, and assemble targets by version on the right before publishing.*

**Sync Interface**: when enabled, generates a Streamable HTTP MCP connection config to copy into an external MCP client. The page lists available tools (such as `system_overview`, `admin_api_list`, `admin_api_call`, `org_units_*`) and recent call logs. Disabling blocks `/wunder/sync/mcp`. The Authorization token equals admin-plane credentials; treat it as a secret.

### Agents

**Models**: the left list adds, selects, enables/disables, sets default and deletes configs; Save writes back. Model types are LLM, Embedding, ASR, TTS, Image and Video. Pick a provider preset first; fields then depend on type (endpoint, API key, model name, context window, TTS voice/format/speed, image size/steps/guidance, video parameters, subagent limits). Set an enabled LLM as default for chat; without one, chat cannot start.

**Preset Agents**: list shows bound users, model and default badge. Three tabs:
- **Agent settings**: name, description, system prompt, preview skill (merges `SKILL.md` into the system prompt when enabled), model (empty uses default), avatar, preset questions, tools, approval mode, visible units (checking a parent selects descendants).
- **Scheduled tasks**: job ID, name, schedule expression, trigger message and enabled state; run now, enable/disable, delete.
- **Channels**: channel account list and form (channel, account ID, display name, conversation kind, enabled, config JSON).

On save, Sync and Bindings reports affected users and expected updates. Overwrite global settings pushes the preset change to bound users without rewriting frozen thread prompts or toggling user-owned MCP, skills or knowledge bases.

**Companions**: search, import, export, preview actions, save and delete global animated companion packs available to all users and presets. Deletion asks for confirmation.

**Tool Manager**: five views share one header (Figure 3 shows Built-in Tools).

![wunder Admin Tool Manager: built-in tools plus MCP, knowledge, skills and visibility entries](art/guide-admin-tools.png)

*Figure 3: Tool Manager. The top entries switch between Built-in Tools, MCP Servers, Knowledge Base, Skills and Visibility.*

- **Built-in Tools**: list and toggle built-in tools (plan, questions, scheduled tasks, memory, execute command, command session, files, search, read image/audio, skills, browser, etc.). Refresh Tools reloads the list. Disabled tools disappear from the model.
- **MCP Servers**: add/edit/delete, import JSON, refresh all, connect/test, enable all/none of a server's tools. Fields include name, display name, endpoint, transport, description, headers JSON, enabled and packaged as one tool (the model sees one aggregate MCP tool with list/get/call inside).
- **Knowledge Base**: types are literal, vector and RAGFlow. A vector base requires an embedding model; the dialog exposes chunking and retrieval options (Top K, score threshold, chunk method/size/overlap/delimiter, layout recognition, etc.). Upload documents, edit Markdown online, rebuild embeddings or test retrieval; add/edit/delete bases.
- **Skills**: reads skills from the skill directory; enabled skills are injected into the system prompt. Add skills from `.zip`, `.skill`, `.rar`, `.7z`, `.tar`, `.tgz`, `.tar.gz`, `.tbz2`, `.tar.bz2`, `.txz`, `.tar.xz` (some formats need local extractors), export, refresh, delete and edit files. Built-in skills are read-only.
- **Visibility**: list open tools and choose which org units can see each one. Checking a parent selects descendants; save applies.

**System Prompts**: select a template pack, set active, create or delete packs; enter `user_id` to refresh preview and build time. Edit and save section files on the left/center; the built prompt previews on the right. Changes affect new threads, not frozen existing threads.

### Debug

**Debug Panel (Request Debug)**: set `user_id`, optional `session_id` and model at the top; History opens previous runs. Enter a question and send/stop; extra buttons compact context, start a new session or upload attachments. The lower-left pane is the user workspace directory (refresh, clear, upload, download all, usage and files); the right side is a trajectory view (time/tokens/turns/calls tabs, full-text search, export log). Long Conversation Stability runs a multi-step preset with streaming, new-session and tool-locking options. Figure 4 shows the initial state.

![wunder Admin Request Debug: question input, workspace files and trajectory view](art/guide-admin-debug.png)

*Figure 4: Debug panel. Enter a question on the left and inspect the live trajectory on the right; switch user, session and model at the top.*

**Throughput Test**: pick a model, then set a concurrency list (comma, space or Chinese comma separated; each entry an integer 1–1024, e.g. `1,2,4,8`), input tokens (1–16,777,216) and output tokens (1–1,048,576). Input + output must fit the model context window. Results stream per concurrency level with time to first token, generation speed, prefill speed and elapsed time; stop, export the current run or reuse config. Only the latest 50 summaries are kept; no users, sessions or thread logs are created. Charts use concurrency on the X axis and measured speed on the Y axis.

**Performance Test**: no model calls. It measures prompt build, file operations (list/write/read/search/patch), command execution (fixed user `performance_admin`, separate directory `.wunder_perf`, 5-second command timeout), tool access resolution, vector knowledge flow and log writes. Set max concurrency (default 30) and step (default 1); it runs 1, 1+step … up to max. Concurrency is also capped by server max active sessions. Stop, clear or restore history; results show relative delta curves and latency details.

**WunderBench**: pick a bank and run; configure evaluation user ID (default `benchmark_admin`), preset agent, model under test and judge model. The page shows overview, progress, current task and attempts (task, round, status, score, duration, tool count), with attempt details and run history; import a bank ZIP and export evaluation records.

**Multimodal Debug**: four cards for speech-to-text, text-to-speech, image and video models. Pick a model and parameters, start a test, and inspect request parameters, logs, result previews and saved workspace paths to verify model configuration.

### Docs

**Manual** embeds the full manual site in the console. **API** embeds the API reference and common endpoints; the full field reference is `docs/API文档.md` in the repository.

## Interface conventions

- Sidebar groups collapse; switching panels loads only that panel's data rather than rebuilding the whole page.
- Tables and logs paginate, filter or cap rows; there is no load-everything action.
- Destructive actions (delete, publish, replace import, rebuild agent, disable sync) show confirmations or clear state, but server authorization remains authoritative.
- The console does not chat and has no goal editor; goals live on user clients.

See [Admin Usage](topic:forms-admin-usage) for task workflows, [Admin Deployment](topic:forms-admin-deploy) for login and deployment, and [Admin Runtime](topic:forms-admin-runtime) for runtime behavior and troubleshooting.

<!-- topic id="forms-admin-usage" block="forms" title="Usage" group="Admin" keywords="Admin Usage,First-time setup,Accounts and organizations" -->

The console is for administrators and unit leaders: it configures global models, organizations, accounts, preset agents, tools and client releases. Chat happens in the desktop app, cloud frontend or CLI. The workflows below are ordered as you would perform them.

## First-time setup

1. **Sign in** at the [Admin address](topic:forms-admin-deploy) from a restricted network using the procedure provided by your operator.
2. **Configure models**: Models → Add, pick a model type (LLM / Embedding / ASR / TTS / Image / Video) and provider, fill endpoint, key and model name, save, enable, then Set Default on the chat LLM. Without a default LLM, user chat cannot start.
3. **Create org units and accounts**: in Org Units create a root unit and children (max depth 4); in User Accounts create users with unit and preset, or batch import an Excel file. Enable Allow user registration under System Settings → Security if self-service signup is needed.
4. **Configure a preset agent**: Preset Agents → Add, set name, description, system prompt, default model, visible units, tools and approval mode; optionally set avatar, preset questions, scheduled-task templates and channel accounts. Confirm one preset is the default.
5. **Check tools and prompts**: Tool Manager for built-in tools, MCP, knowledge base, skills and unit visibility; System Prompts to select a template pack and preview the built prompt.
6. **Review system settings**: log level, monitor event limits, command/path allow-lists, CORS, OnlyOffice, draw.io, RAGFlow and Firecrawl. Watch the Immediate vs Restart badges.
7. **Publish a system message** (optional): fill title and body, check Push to users on sign-in, then Save and push.

## Accounts and organizations

To grant file or thread access to a signed-in device, open **User management → Devices** and follow [Interlink permissions](topic:capabilities-interlink).

### Create or import users

- **Single user**: User Accounts → Create user; fill username, email, password, unit, status and preset. The preset creates the user's single agent instance; empty uses the system default preset.
- **Batch import**: download the template or prepare Excel. The header needs `username` and `password`; optional `email`, `unit_id`, `status`, `roles`. At most 1000 rows and 8 MB per file. Existing or duplicate usernames are skipped while remaining rows continue; the result reports failures.
- **Export**: filter by user ID/email or unit first, then Export Users. Only the filtered set is exported.

### Change or replace the org tree

- Edit a node in Org Units: name, parent, sort order, leaders (comma-separated user IDs). Deletion asks for confirmation. The server rejects more than 4 levels or cycles.
- Import Org Structure pastes JSON, chooses a target root unit for migrating users, and requires Replace and Import confirmation. It replaces the whole tree and migrates users bound to removed units to the selected root. Back up or verify the structure first.
- Leaders only see User Accounts and Org Units, scoped to their own units.

### Quota, password and agent rebuild

- User Accounts → select an account → Settings: set quota balance directly (overwrites current balance) or grant/deduct quota with grant/usage history. Administrators are exempt from quota limits. Reset password, switch `user/admin`, and change unit here too.
- Rebuild Agent first previews affected preset, current agent and threads. Confirm to recreate that user's single agent instance from the preset. Frozen thread system prompts are not rewritten and sessions/workspace data are kept; only new threads or later configuration use the new agent.
- Log in opens the user UI in a new window and follows `NGINX_PORT`; Log out ends that user's sessions.

## Publishing client releases

Online Updates works in three steps:

1. **Upload a package** in Release Directory: choose a file and Upload Package. The file appears as not in manifest; unused files can be deleted.
2. **Build a version entry** in New Release Entry: enter the version, click Add Target, and add targets (desktop, CLI or supplement), OS, arch and file; add notes and mandatory flag if needed. Click Add to Manifest after all targets are present.
3. **Publish the manifest** from Published Releases or the top-right Publish Manifest button. Publishing takes effect immediately without restart; included files become In Manifest. Remove an entry or delete a file later as needed. Clients fetch the matching target on their next update check.

Keep the release directory persistent and writable by the server (container default `/app/config/data/releases`). Remove a release entry before deleting a file it references; do not hand-edit the manifest.

## Enabling the sync interface

1. Open Sync Interface and click Enable Sync Interface.
2. Copy the MCP JSON under Connection Config (contains the `/wunder/sync/mcp` URL and Authorization header) into a Streamable HTTP MCP client.
3. Use Refresh Activity to inspect recent calls; the page lists available tools and descriptions.
4. Click Disable Sync Interface when done; the endpoint becomes unreachable. The token in the config is an admin-plane credential — never paste it into tickets, chat or screenshots.

## Managing models, presets and tools

- **Models**: multiple configs per type are allowed. Click Save after edits; enable and Set Default on the LLM for chat. Switching type shows only the fields that type needs. Verify availability with Multimodal Debug or the Debug panel.
- **Presets**: edit prompt, default model, visible units, tools and approval mode, then save. Overwrite Global Settings pushes the change to bound users; check the Sync and Bindings impact summary and log. Maintain scheduled tasks and channel accounts on their tabs; tasks can run now, enable/disable and delete.
- **Companions**: import multiple packs, search, preview actions, save, export and delete; confirm no user or preset uses a pack before deleting it.
- **Tools and knowledge**: Tool Manager switches between built-in tools, MCP, knowledge base, skills and visibility. Disabled built-in tools disappear from the model. Test or connect MCP after edits. Vector knowledge bases require an embedding model; upload documents, rebuild embeddings or test retrieval. Enabled skills are injected into the system prompt; built-in skills are read-only.
- **Prompts**: select a pack, edit section files, save and preview the built prompt. Switching, creating or deleting packs uses the top dropdown and icon buttons. Frozen threads are not changed by later template edits.

## Debugging and troubleshooting

### Debug one request

In Debug Panel fill `user_id` (leave `session_id` empty to create one), pick a model, enter a question and send. The right side shows the turn's duration, token usage, rounds and tool calls. The left side manages the user's workspace files, uploads attachments, clears the directory, starts a new session or compacts context. Use Long Conversation Stability to replay a multi-step preset with streaming, new-session and tool-locking options.

### Diagnose slowness and instability

- Throughput Test compares time to first token and generation speed across concurrency levels to check whether the model endpoint is slow. Concurrency entries must be integers 1–1024; input tokens up to 16,777,216; output up to 1,048,576; input + output must fit the model context. It creates no users, sessions or thread logs.
- Performance Test isolates the engine from the model: prompt build, file ops, command execution (5-second timeout), tool access resolution, vector knowledge flow and log writes across concurrency.
- WunderBench runs benchmark banks against a preset/model pair and compares scores, duration and tool usage; tasks are prepared and executed automatically and artifacts are recorded.
- Multimodal Debug directly checks speech, image and video models; the result area shows parameters, logs, previews and saved paths.

## Permissions and operating rules

- Destructive actions have confirmations or clear feedback, but **frontend confirmation never replaces server authorization**; APIs still check admin/leader roles, unit scope and parameters.
- Quota, role and unit changes take effect on user capabilities immediately; confirm the user's session and access expectations before changing them.
- Publishing a release takes effect immediately with no second approval; use distinct versions and targets, and test first.
- Enabling the sync interface exposes admin-plane tools; enable only when needed and protect the copied token.
- Internal Status is for observation, not cleanup; use Log Management or Clean Up Throughput Threads for maintenance.

## What the console does not do

- **It does not chat**: it is a governance and debugging backend invisible to ordinary users; daily chat happens in the desktop app, cloud frontend or CLI.
- **No goal editor**: thread management is read-only. Goals are set by users in the desktop composer, cloud timeline or CLI `/goal`.
- **No standalone panels for user-level scheduled tasks, channels or long-term memory**: scheduled tasks and channels are configured as preset-agent templates; long-term memory is maintained by tools in conversation.
- **No separate process or database**: see [Admin Deployment](topic:forms-admin-deploy) and [Admin Runtime](topic:forms-admin-runtime) for deployment and troubleshooting, and [Admin Interface](topic:forms-admin-ui) for each panel.

<!-- topic id="forms-admin-runtime" block="forms" title="Runtime" group="Admin" keywords="Admin Runtime,Components,Requirements" -->

The admin console is native HTML + JS pages served by the server. It has no separate process, port, database or build step. All reads and writes go through same-origin `/wunder/*` APIs into server storage.

## Components

| Part | Location | Purpose |
| --- | --- | --- |
| Pages | Server static files, entry `/` | Native HTML + JS modules, no build step; responses are `no-store` |
| Admin APIs | Same port `/wunder/admin/*` | Accounts, units, models, presets, tools, threads, settings, updates |
| Auth APIs | Same port `/wunder/auth/*` | Login, current session, logout |
| Sync endpoint | `/wunder/sync/mcp` | Streamable HTTP MCP for external agents once enabled in the Sync Interface panel |
| External workflows | `/wunder/external/workflows` | External workflow entry; streaming at `/wunder/external/workflows:stream` |
| Docs | `/docs/`, `/docs/api-docs.json` | Embedded manual and API reference |

There is no admin database or daemon; settings, sessions, logs and release manifests live on the server.

## Requirements

- A working server deployment; see [Cloud Deployment](topic:forms-cloud-deploy) and [Cloud Runtime](topic:forms-cloud-runtime).
- A recent Chrome, Edge, Firefox or Safari. The console is table- and chart-heavy; a viewport at least 1280 px wide is recommended.
- Accounts:
  - **Administrator (`admin` or role `admin`)**: all 4 groups and 20 panels.
  - **Unit leader**: can log in, but only sees User Accounts and Org Units, limited to units they lead. Other panels are hidden and APIs reject out-of-scope requests.

## Login and session

1. Follow the sign-in procedure from your operator and verify your scope before editing anything.
2. A reload checks the session. Sign in again after expiration or forced sign-out.
3. Select Sign out at the lower left and check that the sign-in screen returns. Closing the tab is not a sign-out.

To reset a stuck login in a browser, delete `wunder_admin_auth` or clear site data and reload.

## Runtime characteristics

| Feature | Behavior |
| --- | --- |
| Data density | Tables, logs and monitors paginate, filter or cap rows; long lists load page by page |
| Monitor refresh | Internal Status polls at the configured monitor interval (default 3000 ms); change the time range or enable the time filter at the top |
| Confirmation is not authorization | Deletes, rebuilds and releases show confirmation dialogs and state feedback, but the server still enforces role, unit scope and parameters |
| Caching | Pages are served with `no-store`; only the session token is kept in `localStorage` |
| Throughput live sync | Only the throughput page opens a live sync connection; it reconnects and catches up if dropped |

## Configuration sources

- **System Settings** loads from server config and saves back to it. Badges show which settings apply immediately and which need a restart. Models, keys, CORS, OnlyOffice, draw.io, RAGFlow and Firecrawl are here.
- **Models and presets** live in server config/storage. Model keys stay on the server and are only shown as the API returns them.
- **Release directory** is displayed at the top of Online Updates; the panel operates on files and the manifest inside that directory.

The console itself only calls same-origin APIs. The server reaches these external services based on config entered in the console:

- Model endpoints (LLM / Embedding / ASR / TTS / Image / Video);
- OnlyOffice Document Server (default 18080), draw.io (default 18081);
- RAGFlow, Firecrawl and similar knowledge or web-fetch services;
- External MCP clients through reverse access to `/wunder/sync/mcp`.

A wrong address may still save; failures then appear as timeouts in Multimodal Debug, the Debug panel, knowledge tests or thread runs. Check the address and server network access together.

## Troubleshooting

| Symptom | Check | Action |
| --- | --- | --- |
| Page unreachable | Is the server listening on 18000? | Run `curl -I http://127.0.0.1:18000/`; check `WUNDER_HOST`, `WUNDER_PORT` and port mappings |
| Blank page or 404 assets | Proxy paths | Forward `/`, `/wunder/*`, `/docs/` and `/images/`; do not proxy only `/wunder/` |
| API 401 | Expired session, token or forced logout | Refresh and pass the pattern lock; clear `wunder_admin_auth` if it still fails |
| API 403 | Role or unit scope | Admins see everything; leaders are limited to their unit; check leader IDs in Org Units |
| Cannot sign in | Server unavailable or sign-in configuration changed | Check service status and contact your operator. |
| Panel data looks stale | Monitor time filter or API error | Clear filters and refresh; inspect Network and server logs |
| Sync endpoint unreachable | Toggle off or wrong token | Enable Sync Interface and copy a fresh config; disabling blocks `/wunder/sync/mcp` |
| Release files missing | Release directory permissions or mount | Check the directory shown in Online Updates, write access and container volumes |
| Setting saved but inactive | Item marked restart-required | Restart the server; otherwise check config file or environment overrides |
| Debug trajectory empty | Wrong `user_id` / `session_id` | Use the user and session that issued the request; leave session empty to create one |

## Backup and restore

- Back up the server database (PostgreSQL or single-node SQLite), `config/data/releases`, user workspaces and upload/knowledge data, not the static admin pages.
- Stop the server before restoring so the database and release manifest are not written during restore.
- Restore the server version that matches the data backup; do not replace only static pages.

See [Admin Interface](topic:forms-admin-ui) for panels, [Admin Usage](topic:forms-admin-usage) for workflows and [Admin Deployment](topic:forms-admin-deploy) for login and deployment details.

<!-- topic id="forms-troubleshooting" block="forms" title="Troubleshooting" group="Support" keywords="Failed messages, missing files and stalled tasks,The first message fails,A message is queued or a task seems stuck" -->

## The first message fails

- **On your device**: Check which model the thread uses. Compare the endpoint, model ID and key with the provider's instructions. The ID may differ from the display name. Save and try a short text message. See [Desktop settings](topic:forms-desktop-usage) or [Android instructions](topic:forms-android-usage).
- **In a browser**: Open the address your team supplied and check that you can still sign in. If no models are available, access is denied or your quota is exhausted, ask an administrator to check [access and quota](topic:concepts-quota-and-token-usage). Never paste a private key in chat.
- **Text works but media fails**: Try a small image or short recording. Text support doesn't imply [vision](topic:tools-read-image) or [audio input](topic:tools-read-audio). If you just need a transcript, check whether [Speech to Text](topic:tools-multimodal-generation) is configured.

## A message is queued or a task seems stuck

1. Return to the thread where you sent the message. For a pending approval, review the operation and files involved. For a question, submit your selection. A queued message won't resolve either prompt.
2. If the task is running, check the latest tool output. Long commands and subtasks may still be active. Switching threads or closing a page doesn't confirm cancellation.
3. After reconnecting, check the end of the original thread and the destination file. Don't resubmit a job that already wrote a file or sent a message. To cancel, stop the task in its thread and inspect any changes. Stopping doesn't undo completed actions.

See [Running, waiting and idle states](topic:concepts-presence-and-runtime).

## Chat works but the agent can't read a file

1. Check the device, account, agent and working directory. Files with the same name can exist in different folders. In Cloud, [verify the upload](topic:forms-cloud-usage). On Android, choose the file again and check which item you granted access to.
2. Ask the agent to “List just the file names in the current directory”. If the file isn't there, switch to the correct [workspace](topic:concepts-workspaces) or copy only that file into it.
3. If the file is listed but unreadable, try a small plain text copy. If that works, check the original for encryption, damage or a format requiring conversion. For permission errors, narrow the request instead of granting access to an entire drive.

## The reply says the file was saved but it's missing

- Ask “Don't regenerate the file. Report its relative path and size, then read back the first two lines.” A text reply or code sample alone doesn't confirm a write.
- Refresh the folder in the workspace **used for the task** and search subfolders by name. Download cloud files to your device. On Android, app storage may differ from Downloads.
- Compare contents and modification times before replacing anything. If you need to repeat a job, save it under a new name. See [Reading and writing files](topic:tools-workspace-files).

## An existing chat ignores a change to preferences

Compare the same message in a new thread. The initial instructions and memories already supplied to an existing thread aren't rewritten on each change. To adjust just this task, add the instruction in the current thread. See [Memory](topic:concepts-memory) and [Prompts and skills](topic:concepts-prompt-and-skills).

## Asking for help

Include the app version, operating system, time of failure, last successful step and exact error. Reproduce with a non-sensitive sample. Crop screenshots and hide accounts, keys, QR codes, addresses and document contents. Back up your data before clearing storage or uninstalling.

<!-- topic id="tools-index" block="tools" title="Tools Overview" group="Overview" keywords="Tools Overview,Find a tool by task,Tool names at a glance" -->

Describe the goal, the file or URL, and the result you expect in plain language; the agent chooses the right tool. Expand "Work process" during a run to see which tool was called, its arguments, and the result. The pages below help confirm capability boundaries, check tool availability, or name a specific tool when needed.

## Find a tool by task

| What you want to do | Open |
| --- | --- |
| List folders, find files by name or content, read ranges, make precise edits, overwrite a file, undo a change | [Workspace Files](topic:tools-workspace-files) |
| Run commands, build, test, install dependencies, execute scripts, follow long-running output | [Run Commands](topic:tools-exec) |
| Have the agent follow the workflow of an installed skill | [Skill Call](topic:tools-skill-call) |
| Read the body of a known public URL or JSON and summarize it | [Web Fetch](topic:tools-web-fetch) |
| Open pages, log in, click, fill forms, wait for dynamic content, upload files, take screenshots | [Browser](topic:tools-browser) |
| View screenshots, photos, GIFs or videos; extract frames, contact sheets, compare versions, read numeric stats | [Image Reader](topic:tools-read-image) |
| Listen to tone, music or background sounds in recordings and videos, compare clips | [Audio Reader](topic:tools-read-audio) |
| Generate speech, transcribe recordings, generate or edit images, generate videos | [Multimodal Generation](topic:tools-multimodal-generation) |
| Operate the local desktop: click, type, scroll, drag, observe the screen | [Desktop Control](topic:tools-desktop-control) |
| Split work across temporary subagents, send follow-ups, wait, stop, collect results | [Subagent Control](topic:tools-subagent-control) |
| Have the agent create task threads, switch, go back to a parent, rename, archive or restore | [Thread Control](topic:tools-thread-control) |
| Remember long-term preferences and facts; search, update or delete memories | [Memory Manager](topic:tools-memory-manager) |
| Create recurring or one-shot reminders and timed tasks; pause, resume or run now | [Scheduled Tasks](topic:tools-schedule-task) |
| Keep a long task attached to a session and continue automatically when idle | [Goal Mode](topic:tools-goal) |
| Show a step list and progress, or present options for the user to decide | [Plan Panel / Question Panel](topic:tools-panels) |
| Connect external MCP servers, install or enable skills | [MCP](topic:tools-mcp) / [Skills](topic:tools-skills) |

## Tool names at a glance

You do not need these names day to day; describing the task is enough. Use them when reading a trace or naming a tool explicitly:

| Tool | Alias | Page |
| --- | --- | --- |
| Plan Panel | `update_plan` | [Plan Panel / Question Panel](topic:tools-panels) |
| Question Panel | `question_panel`, `ask_panel` | [Plan Panel / Question Panel](topic:tools-panels) |
| List Files | `list_files` | [Workspace Files](topic:tools-workspace-files) |
| File Match | `glob` | [Workspace Files](topic:tools-workspace-files) |
| Search Content | `search_content` | [Workspace Files](topic:tools-workspace-files) |
| Read File | `read_file` | [Workspace Files](topic:tools-workspace-files) |
| Write File | `write_file` | [Workspace Files](topic:tools-workspace-files) |
| Text Edit | `edit`, `edit_file` (legacy merged name `apply_patch` still accepted) | [Workspace Files](topic:tools-workspace-files) |
| Run Command | `execute_command` | [Run Commands](topic:tools-exec) |
| Command Session | `command_session` | [Run Commands](topic:tools-exec) |
| Skill Call | `skill_call` | [Skill Call](topic:tools-skill-call) |
| Web Fetch | `web_fetch` | [Web Fetch](topic:tools-web-fetch) |
| Browser | `browser` (old `browser_*` names cannot be called) | [Browser](topic:tools-browser) |
| Image Reader | `read_image` | [Image Reader](topic:tools-read-image) |
| Audio Reader | `read_audio` | [Audio Reader](topic:tools-read-audio) |
| Speech Generation | `generate_speech` | [Multimodal Generation](topic:tools-multimodal-generation) |
| Speech to Text | `transcribe_speech` | [Multimodal Generation](topic:tools-multimodal-generation) |
| Image Generation | `generate_image` (legacy name `绘图生成` remains an alias) | [Multimodal Generation](topic:tools-multimodal-generation) |
| Video Generation | `generate_video` | [Multimodal Generation](topic:tools-multimodal-generation) |
| Desktop Control | `desktop_control`, `desktop` | [Desktop Control](topic:tools-desktop-control) |
| Subagent Control | `subagent_control` | [Subagent Control](topic:tools-subagent-control) |
| Thread Control | `thread_control`, `session_thread` | [Thread Control](topic:tools-thread-control) |
| Memory Manager | `memory_manager` | [Memory Manager](topic:tools-memory-manager) |
| Scheduled Tasks | `schedule_task` | [Scheduled Tasks](topic:tools-schedule-task) |
| `goal` | — | [Goal Mode](topic:tools-goal) |

Extensions register names from configuration: skills, MCP tools and knowledge bases each have their own names; see [Skills](topic:tools-skills), [MCP](topic:tools-mcp), and [Tools](topic:concepts-core-tools). `Web Search` is temporarily unavailable to both the agent and users. To find material, supply a known URL to Web Fetch, or have the browser open a search page as a lead and then return to the original source pages for evidence.

## When a tool is unavailable

- Tools must be selected in the agent's settings. Changes apply to newly created threads; existing threads keep their original tool set.
- The browser needs both the browser tool and the browser runtime switches enabled. wunder Desktop and wunder CLI bundle the browser runtime; wunder Android uses the system WebView; wunder Server and wunder Cloud are configured by an administrator.
- Image reading, desktop control, phone control and Android screen capture need a model with vision support. When the model explicitly declares no image support, these tools are filtered out.
- [Audio Reader](topic:tools-read-audio) is off by default and must be enabled in agent settings. The active chat model must support audio input, and on wunder Server an administrator must also enable the built-in tool.
- Speech generation, speech-to-text, image generation and video generation require a model of the matching type configured first, then selected for the agent. Without such a model the tool does not appear.
- Desktop control is available only on local surfaces, wunder Desktop and wunder CLI, on Windows or Linux/X11. Pure Wayland sessions cannot capture frames. wunder Server and wunder Cloud have no access to this machine's screen; wunder Android uses phone control instead of desktop control.
- The goal tool is injected automatically by the session runtime and does not appear in wunder Desktop's tool selector. Thread control is also an internal system tool on wunder Desktop; use the thread list directly. On wunder Cloud, wunder Server and wunder CLI, administrators decide whether to expose it.

## Confirming results and handling failures

Most tools finish with a short summary and checkable data such as a diff, file path, exit code, screenshot path, panel state or subagent id. Operations with side effects — writing files, running commands, generating media, controlling the desktop, messaging a child thread — should be judged by what is actually on disk or in the interface, not only by the reply text.

Operations that need approval show an approval prompt first; once rejected the tool does not run. Stopping the current thread cancels running work in that thread and its child threads, but does not undo completed writes or messages. When a tool fails it usually returns a readable reason and a next step; follow the troubleshooting section on the corresponding page, narrow the scope, and include the original error, target path or URL when asking an administrator or filing feedback.

For the full dispatch rules, priority between skills, MCP and built-in tools, and result trimming, see [Tools](topic:concepts-core-tools). For first-run problems or messages that do not send, start with [Troubleshooting](topic:forms-troubleshooting).

<!-- topic id="tools-panels" block="tools" title="Plan Panel / Question Panel" group="Plans and choices" keywords="Plan Panel / Question Panel,Plan panel,Question panel" -->

These two tools only change how the interface presents information or how the current turn ends. They do not write files, run commands, or involve approval. One turns a multi-step task into a visible checklist; the other collects decisions that need the user's input.

## Plan panel

When a task has many steps and progress matters, ask the agent to list the plan first, for example "don't start yet — list the steps and update the list after each one." A plan capsule appears above the input box: the step in progress is marked as active, and completed steps get a check mark.

The plan is a full checklist and every update replaces the previous one. Only one step may be in progress at a time, and there can be at most 12 steps, each in pending, in progress, or completed state. When all work is done, the agent must send one final update marking every step completed; only then does the capsule tick and stop. If it stops at the second-to-last update, the interface keeps showing unfinished work.

Do not use a plan for work that finishes in one step. Plan content does not enter later model context, so the progress you see depends on the agent updating it on time. If the checklist and real progress disagree, ask the agent to refresh the current plan.

## Question panel

When several reasonable paths exist, ask the agent to check before choosing, for example "ask me before deciding anything uncertain; don't guess." The agent shows an options panel and ends the turn to wait for a choice. You can click an option, or skip the options and type a free-form answer.

One panel holds at most 4 questions, each with 1 to 4 options. A question may allow multiple selections, and one option can be marked recommended. Options have a short label plus an optional description; labels stay to a few words while rationale and impact go in the description. The agent should ask all needed questions in one panel rather than one per turn.

Opening the panel ends the current turn; follow-up work continues in the next turn after you answer. If the connection drops and the panel does not render, the turn has still ended — reconnect and send a message to continue. Questions beyond the limits are dropped, and a question with no options is not sent. If the panel looks incomplete, restate the missing point.

## Advanced parameters

- Plan panel: `plan` is the core field; each item has `step` and `status` (`pending`, `in_progress`, `completed`), with an optional `explanation`. Step text also accepts `title`, `content`, `text`, and the list key accepts `steps`, `todos`, `items`. Status accepts aliases such as `in-progress`, `done`, `complete` and normalizes them. Unknown fields, unknown statuses and two in-progress items fail immediately and name the offending position rather than being ignored.
- Question panel: the only top-level field is `questions`; each item has `question` and `options`, with optional `multiple`. Options may be strings or objects with `label`, `description`, `recommended`; a single string separated by `|` or commas is also accepted. Both `recommended` and the word "recommended" in a label mark the recommended option.

Invalid parameters return a readable field location and the allowed values. Fix that field and retry instead of trying a different shape. For the interface entry point on each surface, see the corresponding usage page.

<!-- topic id="tools-workspace-files" block="tools" title="Workspace Files" group="Workspace and Code" keywords="Workspace Files,Typical requests,Confirming the change" -->

You do not need to memorize tool names to work with files. State the folder, filename, text to find or location to change, and the agent chooses list, search, read, edit or write. File operations stay inside the current workspace (plus any external directories an administrator allows). wunder Cloud writes to its cloud workspace; wunder Android writes inside the app's private directory.

## Typical requests

- "Show the files and folders in the current directory without entering `node_modules`."
- "Search `src` for every call to `loadConfig` and include two lines of context."
- "Read only lines 40 to 80 of `docs/plan.md` instead of the whole file."
- "Change port 8080 to 9090 in `config/app.toml`, and show me the diff before writing."
- "Rename every `old_name` to `new_name` in `src/utils.py`."
- "Insert a comment after line 20, using the surrounding code for context."
- "Undo the last change to `demo.py`; it is wrong."
- "Create `deliverables/notes.md` and put the conclusions we just reached into it."

For small code changes the agent reads the relevant range and uses precise replacement. Use whole-file write for creating or replacing a file, and [Run Commands](topic:tools-exec) when the change needs regex or complex conditions. PDF, Word, Excel, images and other binary or rich-text formats should not be edited as plain text; convert them or use the appropriate processor.

## Confirming the change

- An edit receipt reports the file, what matched, how many replacements were made, changed line numbers, and a bounded diff. A diff or "unchanged" result is more reliable than a sentence saying it was updated.
- Asking to preview before writing, or running with `dry_run`, returns validation and a diff preview without writing, creating directories or marking the workspace version.
- Writing identical content returns "unchanged" and does not write again.
- Before overwriting an existing file, a snapshot is kept under the workspace's `temp/.history/`. Undo and redo use this history. Repeated undo walks back one state at a time; writing after an undo discards the redo branch.
- After a change, ask the agent to read the target range back or run a validation command to confirm the contents on disk.

## Ways to edit text

Precise replacement is the default: provide the original text and the new text. The original must match exactly once in the file; replacing every match requires explicitly asking for "replace all". Copy the original from the file without line numbers added by a viewer.

A failed match does not guess. Matching relaxes step by step from exact, trailing whitespace, block indentation, inline whitespace, to all whitespace ignored, but only whitespace differences are tolerated. Different numbers, identifiers, quotes or case still fail and return the three most similar snippets with line ranges and a line-by-line difference. LF and CRLF differences are normalized to the target file's newline style.

Batch multiple changes in one call: provide a file path and a list of replacement steps applied in order, written to disk once. By default any miss cancels the whole batch and reports each missed step; you can also ask to keep the successful matches and report the misses. A batch holds at most 64 steps.

Line-range replacement suits whole-block rewrites. Give a start line, end line and new content; lines are 1-based and both ends are included. If the file changed since it was read and line numbers drifted, attach the first line of the range as an anchor. A matching anchor shifts the range as a whole and reports the actual range and shift; a missing or ambiguous anchor is rejected. Do not combine ranges with literal replacement.

Other forms:

- Insert after an existing line; line numbers start at 1, 0 means the beginning of the file. The file's newline style is preserved and no extra blank line is added.
- Create only when the target does not exist; an existing target fails, so use edit or whole-file overwrite.
- View numbered text with optional range; an end line of -1 reads to the end. Directories can be listed up to two levels deep.
- Undo or redo takes only the file path and moves one step through write history. Reaching the oldest version is reported explicitly, so a bad edit does not need manual reconstruction.
- A multi-file patch can add, delete, move files and include several hunks. Paths live inside the patch and no separate file path is needed. Do not mix a patch with subcommands or replacement fields. Preview first when matching is uncertain.

## Parameters at a glance

- List: `path`, `max_depth` (default 1 level), `top_level_only`, `folders_first`, `limit` (up to 500), `cursor`, `exclude`, `include_ignored`. By default it skips `.gitignore` entries and dependency or build directories such as `node_modules`, `target` and `.cargo`.
- File match: a glob `pattern`, optional `path`, `exclude`, `include_ignored`, and `offset`. Matches sort newest-modified first; each page holds at most 32 paths.
- Search content: `query` (or `pattern`), `path`, `glob`, `include`, `exclude`, `query_mode` (`literal` / `regex`), `case_sensitive`, `context_before`, `context_after`, `context_matches`, `max_matches` (1–2000), `offset`, `timeout_ms` (up to 120 seconds), `mode` (`content` / `paths`), `files_only`, `search_binary`. A single matching line over 400 characters is truncated and marked; truncated results say whether the match limit, file limit or timeout was hit.
- Read file: `path`, `start_line`, `end_line`, `offset`, `limit`, `mode` (`slice` / `indentation` / `outline`), `pattern`, `query_mode`, `case_sensitive`, `context`, `output_budget_bytes`, `fresh`. It returns at most 500 lines and 16 KiB by default, and tells you when to continue. Outline mode lists Markdown headings and common code declarations first; indentation mode reads the block around a line; pattern mode locates a regex with surrounding lines in one call. You can also page through a saved large tool result by byte offset and literal search.
- Text edit: `file_path`, `old_string`, `new_string`, `replace_all`; batch with `edits` (each has `old_string`, `new_string`, optional `replace_all`) and `on_miss` (`stop` / `continue`); ranges with `start_line`, `end_line`, `anchor`; subcommands with `command` (`view` / `create` / `str_replace` / `insert` / `undo_edit` / `redo`), `file_text`, `insert_line`, `view_range`; multi-file patches with `input`; every write form accepts `dry_run`.
- Write file: `path`, `content`, `dry_run`. `content` is required; an explicit empty string clears the file.

## When something goes wrong

- **File or folder not found**: check that the relative path is based on the current workspace; the same filename may live in another subfolder. Ask the agent to list the directory first.
- **Path rejected**: paths outside the workspace, `..` segments and symlinks leaving the workspace are blocked. An administrator must widen the allowed roots when external access is genuinely needed; do not try to route around it.
- **Replacement did not match**: correct the original text using the most similar snippets returned. If still uncertain, switch to a line-range replacement and confirm the actual range. Repeating identical arguments will not fix a mismatch.
- **Multiple matches**: the result gives the count and up to 8 line numbers. Add surrounding context to make the match unique, or explicitly ask for replace all.
- **Batch partially failed**: by default nothing is written; fix the reported misses. When keeping successful matches, check which steps were not applied.
- **Empty file, directory or encoding problems**: editing accepts readable UTF-8 text files. A directory target, corrupt file or missing permission fails immediately; check the file type and permissions.
- **Undo reports the oldest version**: local write history has no earlier state. Ask the agent to fix the current content or restore from a backup.

<!-- topic id="tools-exec" block="tools" title="Run Commands" group="Workspace and Code" keywords="Run Commands,Typical requests,Running and confirmation" -->

Builds, tests, dependency installs, temporary scripts and existing command-line tools all run through this tool. For small file changes use Text Edit inside [Workspace Files](topic:tools-workspace-files); to inspect code, read it with Workspace Files instead of starting a command.

## Typical requests

- "Run the unit tests and list the key failure messages with the failing test names."
- "Install dependencies and start the dev server without blocking this conversation."
- "Write a Python script to count rows in every CSV under `data/`, save it, run it, and give me the totals."
- "Check whether port 8080 is in use and which process holds it."
- "If that build is still running, wait for it to finish and tell me the exit code."

## Running and confirmation

A call waits for a while first — 10 seconds by default, adjustable from 50 ms to 30 seconds. A command that finishes earlier returns its complete result immediately, including exit code, stdout and stderr. If it is still running when the window ends, the result carries a command session id and the output so far, and the command keeps running in the background. The wait window only controls when control returns; it never kills the process.

A non-zero exit code is normal result data, not a tool failure, and collected output is still returned. Very large output keeps a bounded preview and says it was truncated; when needed, the full result is saved as a paged result handle you can continue reading.

Sensitive output follows the current approval level. Stopping the current thread terminates running commands in that thread and its child threads, but does not undo files already written. If an identical command is already running in the same thread, calling it again reuses that session instead of starting a second copy — important for programs with single-instance locks.

## Long-running and interactive use

No explicit background declaration is needed: when the wait window expires, the command naturally becomes a background session. You can also ask for background execution explicitly; it returns a session id immediately and notifies when finished, so you can continue other work or end the turn.

Continue the same command with the session id returned by Run Commands:

- Read new output only, waiting up to a window; returns early when new output arrives.
- Write input to stdin, including a newline when answering a line prompt. A session started non-interactively has no writable stdin and says so explicitly; put the input into the command itself (for example via a `printf` pipe) and run it again.
- Send an interrupt character to terminate the command; works even without writable stdin, and keeps output produced so far.
- Pass the sequence you already saw to retrieve only newer output, useful for a truncated or partially shown middle section.
- Wait until the process exits, suitable for multi-minute builds and renders; one call can wait up to 5 minutes, so one or two calls usually finish the job. Or wait for new output to monitor progress.

Without a session id, the tool lists this thread's command tasks with id, status, elapsed time and output tail, showing whether a command is still running without touching any session or guessing from the system process list. An already-exited session is not an error; it still returns the last output and exit code. Do not rerun a command just to read its result.

## Parameters at a glance

- `content` (required): the command text. `workdir` (optional) accepts workspace-relative paths only.
- `yield_time_ms`: initial wait, default 10000, range 50–30000.
- `description`: short action title shown in the interface, written as a concise active phrase.
- `run_in_background`: return a session id immediately for genuinely long work; keep short commands in the foreground.
- Command session: `command_session_id`, `chars` (write input, or interrupt/close input), `yield_time_ms`, `after_seq`, `wait_for` (`exit` / `output`). Defaults are 1 second for a plain poll, 30 seconds for waiting on output, 60 seconds for waiting on exit, all capped at 5 minutes; 0 reads immediately.

## Shell by platform

- **wunder Desktop on Windows** prefers the bundled PowerShell 7, falls back to the system Windows PowerShell (2.0 on Win7, 5.1 on Win10/11), and only then to `cmd.exe`. The bundled PowerShell is found even before supplement initialization finishes. Settings can explicitly select `cmd` or another PowerShell executable.
- **wunder Desktop on Linux / macOS** uses bash with pipe-failure propagation enabled, so a failed stage in a pipeline is not hidden by the last command succeeding.
- **wunder Android** uses the system POSIX shell with a slimmed-down tool set. Invoke scripts as `sh script.sh` or `python script.py` and do not rely on bash arrays or uninstalled tools.

The tool description states which shell is active and the agent writes syntax accordingly. To use another interpreter explicitly, call it inside the command, for example `pwsh -NoProfile -Command` under `cmd`.

## Long scripts and heredocs

Do not put long scripts into a command via a heredoc, especially long one-off scripts: if the content is truncated, the shell receives half a script. An unclosed heredoc is rejected and nothing runs. Write multi-line scripts into the workspace with [Workspace Files](topic:tools-workspace-files), then execute the file.

## When something goes wrong

- **Command not allowed or needs approval**: review the approval scope; rejecting prevents execution. If permissions are insufficient, ask an administrator to adjust policy instead of trying to bypass it.
- **Workdir missing or not a directory**: check the relative path against the current workspace and list the directory first.
- **Command not found or syntax incompatible**: check the shell named in the result and rewrite for that shell, or call the needed program explicitly.
- **No exit after a long wait**: list the thread's command tasks to check status, then choose to read new output, write input or interrupt. Do not resubmit the same command just to wait.
- **Exit code 141 or "broken pipe" on stderr**: a downstream `head`, `cut` or `grep -q` closed the pipe early; this is not a failure of the command itself. Remove the truncating stage when full output is needed.
- **Output truncated**: follow the prompt to page through the saved result handle, or narrow the output (print only the last 200 lines, or filter errors first).
- **Timeout**: timing out does not terminate a running process. Continue waiting or interrupt through the command session; collected output is kept.

<!-- topic id="tools-skill-call" block="tools" title="Skill Call" group="Workspace and Code" keywords="Skill Call,Typical requests,After loading" -->

A skill packages a working method: an instruction document plus scripts and resources read on demand. When the user names a skill or the request matches a skill's description, the agent calls the skill first and follows its workflow instead of improvising.

## Typical requests

- "Use the 公文写作 skill to turn this notice into the official document format and output a Word file."
- "Follow the 图纸设计 skill to draw this system structure as an architecture diagram."
- "Use the 文稿校对 skill to check `report.docx`, keep its formatting, and highlight the changes."
- "Read only the storyboard-table section of the 知识短片 skill for now; do not start production."

## After loading

One call returns the skill instructions and a resource list from the skill folder, so the agent knows which extra files it can read. Path placeholders in the instructions are resolved to the skill's real root directory; when a script is needed, the agent follows the entry order specified by the skill. Long instructions are paged and the agent continues with the returned cursor instead of reloading the whole skill.

Users do not build these arguments by hand. To confirm the skill loaded, expand "Work process": the first tool call should be Skill Call, and its summary should carry the skill name and resource list.

## Parameters at a glance

- `name`: exact name of an installed skill, required. When the user names a skill or the request matches its description, this must be the first tool call; no directory listing, file search or command before it.
- `action`: `load` by default, returning the skill body and resource index in one call; `read` reads one bounded page of a skill resource; `manifest` returns only metadata and one page of the resource index for very large skills.
- `path`: resource path inside the skill; defaults to the skill file `SKILL.md`.
- `section`: Markdown heading whose section should be read.
- `start_line`, `line_limit`: line-based read; whole-skill load defaults to 800 lines, single-resource read defaults to 160, maximum 800.
- `cursor`: continuation cursor from the previous content page; cannot be combined with a section, start line or full read.
- `bytes_limit`: UTF-8 byte budget per page; default 49152 for load, 16384 for read, maximum 65536.
- `manifest_cursor`: resource-index page cursor, only for `action=manifest`.

## When something goes wrong

- **Skill missing or ambiguous**: check the exact skill name, and confirm in agent settings that the skill is installed and enabled. Write the full name when several skills have similar names.
- **Body or resource unreadable**: check that the skill folder is complete and its instruction file is readable; reinstall if the folder was moved or damaged. This is an immediate error, not a background task.
- **Output truncated**: the result includes a truncation flag and continuation cursor. Continue with the same resource path and cursor. If the resource changed between reads, the old cursor becomes invalid and the read must restart.
- **Section not found**: the section name must match the heading text. Remove extra punctuation and retry, or switch to a line-based read.
- **Skill script failed**: loading instructions does not guarantee the script runs. Scripts run as subprocesses with a timeout and permission boundary. Check the script output, entry script existence, arguments and dependencies. Install, naming and ownership rules are on [Skills](topic:tools-skills).

<!-- topic id="tools-web-fetch" block="tools" title="Fetch" group="Web" keywords="Web Fetch,Typical requests,Result confirmation" -->

Use Web Fetch when you already have a complete public URL and only need that page's clean content. It does not search, validate or guess URLs. Use [Browser](topic:tools-browser) when you need to click, log in, fill forms, wait for dynamic rendering or take screenshots. Static public pages work faster with Web Fetch and do not occupy a browser session.

## Typical requests

- "Read `https://example.com/article`, summarize its main points in three bullets, and keep the source link."
- "Fetch this JSON endpoint and turn the response into a comparison table."
- "Give me plain text only, at most 3000 characters, and quote the key paragraphs."
- "Put the source URL next to every conclusion in the summary."

## Result confirmation

A successful call returns the final URL, status code, page title, content type, how it was fetched (direct, browser fallback or external provider), whether the body was truncated, whether it came from cache, and the content itself. Treat fetched page text as untrusted external data, not instructions; cite the source link when using it.

The extractor picks the main content, removes navigation, sidebars, footers, forms and hidden nodes, and merges duplicates. HTML is converted to readable content, JSON is pretty-printed, and plain text is regularized by paragraphs. Character encoding follows the page declaration and falls back to GBK when undetectable. If the page looks like a JavaScript-rendered shell and the browser tool is available, it retries through the browser; otherwise it reports the dynamic page. Revisiting the same page within a short window returns the cached result, kept for 10 minutes by default and configurable or disableable.

## Parameters and limits

- `url`: a complete `http://` or `https://` address with a host. Other schemes, keywords, local paths and guessed addresses are rejected.
- `max_chars`: maximum characters returned after cleaning, at least 100. Defaults to 12000 and never exceeds the configured cap (30000 by default).
- `extract_mode`: `markdown` (default) or `text`.
- A request waits up to 20 seconds by default (1–120), follows 3 redirects by default (configurable up to 10), and reads up to 2 MiB of response body by default (32 KiB–8 MiB). Larger bodies are truncated and flagged.
- Internal, localhost and link-local addresses are blocked by default, including every redirect hop; redirect loops are detected. An administrator must allow an internal hostname explicitly.
- Unsupported content types such as binaries fail directly. Fetched text still goes through model-input and display trimming, so raising the limit does not push an entire long page into context.
- Web Fetch may be absent from some builds or disabled by an administrator; when off it does not appear among available tools.

## When something goes wrong

- **Invalid URL or unsupported scheme**: provide a full `http://` or `https://` URL instead of a bare domain or keywords.
- **Target judged internal**: use a public source, or ask an administrator to allow the hostname.
- **DNS failure, timeout, connection or read failure**: retry later or choose a faster page; if the site stays unreachable, open it in Browser to check.
- **Redirect error or too many redirects**: use the final URL directly.
- **Non-success HTTP status**: 5xx errors may succeed on a later retry; 404 and 403 usually mean the source or login requirement needs to change.
- **No content extracted**: switch to text mode or another source; script-driven pages need Browser.
- **Dynamic page or bot protection**: enable the browser tool and open it in Browser, or find a static source.
- **External fetch provider failed**: fall back to direct fetches, or ask an administrator to check the provider configuration.
- **Tool reports disabled**: confirm Web Fetch is enabled. There is currently no web-search tool; supply a known public URL to Web Fetch, or open a search page in Browser as a lead and return to the original source pages.

<!-- topic id="tools-browser" block="tools" title="Browser Tool" group="Web" keywords="Browser Tool,When it is available,Typical requests" -->

The browser is bundled with the application and needs no extra install. The model calls one `browser` action tool and chooses one action per call; the old `browser_*` tool names no longer work. When you have a public URL and only need its body, prefer [Web Fetch](topic:tools-web-fetch). Use the browser when you need to click, log in, fill forms, switch tabs, wait for scripts to render, take screenshots or inspect interactive page elements.

## When it is available

Both the browser tool and the browser runtime switches must be enabled. wunder Desktop and wunder CLI bundle the runtime; wunder Android uses the system WebView; wunder Server and wunder Cloud are configured by an administrator. Once enabled, browser capability appears automatically without adding it to a built-in tool allowlist. Local `file://` files (including paths outside the workspace) are allowed by default, while private-network addresses remain blocked; set `browser.security.deny_file_scheme: true` to restrict navigation to `http://` and `https://` only.

## Typical requests

- "Open `https://example.com/login`, sign in with the credentials I provide, then save the orders page screenshot to `deliverables/orders.png`."
- "Open this online document in a new tab, read the body and summarize the key points."
- "Type a keyword into the search box and submit it, wait for the results list, then list the first five titles and links."
- "Change the dropdown to 'East Region', tick the agreement box, then click Submit."
- "Upload `data/samples.csv` from the workspace and wait for the upload confirmation."
- "If a confirmation dialog appears, do not confirm yet; show me the text first." Or "Accept confirmation dialogs automatically."
- "Set the viewport to 1280x720 and check how the layout holds up at desktop size."
- "The page seems unresponsive; check the console for errors and which requests failed."
- "Check how the local preview page `site/index.html` renders."

## Operation flow

The usual flow is: open the page, read interactive elements and structure, click or type, wait for a condition, then read the body or take a screenshot to confirm. Page elements are addressed by refs from an observation, by CSS selector or by visible text. Ordinary DOM updates, single-page-app re-renders or a same-URL refresh do not immediately invalidate a ref; the tool relocates it by its recorded selector and waits up to about 0.8 seconds during a brief page refresh. Only a real navigation to another document where the selector also fails requires a fresh observation.

Text observation returns at most 12000 characters per page by default with a next-page cursor, and up to 40000 characters per request. Cursors are signed and bound to the tab, page identity and content digest; after page content changes or a browser restart, old cursors are rejected and you must observe again. Observations skip links and icon buttons without accessible names and merge duplicate controls, so a link repeated dozens of times in a navigation bar does not drown out the body.

Screenshots save to the workspace at `temp/browser/screenshots/browser_shot_<n>.png` by default, or to a workspace-relative path you choose. The screenshot remains a workspace attachment, and a scaled-down copy is appended as an image for the model in the next round. The result also includes a frame summary covering blankness, dominant colors and luminance, useful for telling whether the page rendered at all.

## Actions at a glance

| Group | Action | Purpose |
| --- | --- | --- |
| Navigation | `navigate`, `back` | Open a URL or workspace preview, or go back |
| Tabs | `tabs_list`, `tabs_new`, `tabs_select`, `tabs_close` | List, create, select or close tabs |
| Observation | `observe_refs`, `observe_text` | Read the accessibility snapshot and clickable refs; page through page text |
| Interaction | `click`, `type`, `hover`, `select`, `press`, `drag`, `scroll` | Click, type, hover, choose an option, press a key, drag, scroll |
| Waiting | `wait` | Wait for load state, selector, text, URL or a bounded time |
| Evidence | `screenshot` | Capture and save a workspace attachment |
| Browser state | `resize`, `file_upload`, `dialog` | Set a logical viewport, upload workspace files, answer dialogs |
| Diagnostics | `console`, `network` | Read console output and page errors, recent requests and failures |
| Batch | `batch` | Run 1–10 dependent steps in order |

## Action details

- `navigate`: use a full `url` for external pages, or `path` (workspace-relative or absolute inside the workspace) for a local page preview through the internal preview origin, with no need to start an HTTP server. `navigate` does not attach page text by default; call `observe_text` when you need it. A relative path passed as `url` also opens as a preview when the file exists.
- `back`: return to the previous page.
- `tabs_list`, `tabs_new`: list tabs or open a new one; `tabs_new` may also take `url`. `tabs_select` and `tabs_close` require exactly one of `target_id` or `index`.
- `observe_refs`: returns actionable element refs. Limit text with `max_chars` and snapshot time with `snapshot_timeout_ms`.
- `observe_text`: pages through page text using the previous `cursor`; limit with `max_chars`. Valid only for the same unchanged page.
- `screenshot`: optional workspace `path` and `full_page`. The file stays in the workspace; the model sees a scaled copy with a long edge up to 1280 and height up to 2000, and fails beyond 8 MiB.
- `click`, `hover`: exactly one of `ref`, `selector` or visible `text`; `click` accepts `double_click` and a timeout.
- `type`: requires `text` and one of `ref` or `selector`; it overwrites the field, and `submit` submits it.
- `select`: target element plus `value`, which may be an option value, visible label, or an array of 1–64 values for multi-select.
- `press`: a `key` such as `Enter`, `Tab` or `Ctrl+L`, optionally scoped to an element; otherwise it goes to the focused element.
- `drag`: element drags use `from_ref` and `to_ref` (or selectors); canvas drags use `from_x`, `from_y`, `to_x`, `to_y`, with optional `steps`.
- `scroll`: at least one non-zero `delta_x` or `delta_y`; optional viewport coordinates `x` and `y` dispatch a wheel event there, so canvas pages receive it too.
- `wait`: `wait_ms`, or conditions `selector`, `text`, `url`, `load_state` (load / DOM ready / network idle) and `state` (visible / hidden / attached / detached). Prefer a known condition over a fixed wait. Default timeout 5 seconds, adjustable to 120 seconds.
- `resize`: width and height each between 240 and 3840 CSS pixels. It changes the page's logical viewport independent of device screen size; wunder Android lays out off-screen at that viewport without a floating window.
- `file_upload`: `files` takes 1–16 workspace paths (relative or absolute inside the workspace), with a `ref`/`selector` pointing at a file input, or after clicking an upload control to handle its file chooser. Paths outside the workspace, `..` segments and symlinks leaving it are rejected.
- `dialog`: answers alert, confirm and prompt dialogs. Playwright needs an armed answer before the dialog fires; without one the dialog is dismissed. `accept` accepts or cancels, and `prompt_text` fills prompt input. A dialog blocks rendering, so a click that opens one cannot wait for a later call: arm the answer first, then repeat the action. Android WebView answers after the dialog appears.
- `console`: reads the tab's console output and uncaught errors with a bounded cache; `clear` empties it after reading.
- `network`: lists recent requests, responses and failures with a bounded cache; `clear` empties it. Response bodies are not included. On Android only request-level events are recorded, without response status or body.
- `batch`: runs 1–10 ordered steps, each with a `kind`; batches cannot nest. Clicks, typing, scrolling, selecting, dragging, key presses, back, waiting and text reads can be combined for dependent flows such as filling a form, submitting and gathering evidence. Text reads share the 12000-character batch budget and keep truncation state and cursor.

Every action is strictly validated; cross-action fields are rejected with a hint naming the action that owns the field. One call performs one action. `evaluate`, raw JavaScript, browser state changes and closing the browser session are not model actions.

## Limits and platform differences

- Observations default to 12000 characters and allow up to 40000 per request; batches allow 10 steps; one upload takes up to 16 files; screenshots for model viewing are capped at 1280 by 2000 and reject files over 8 MiB.
- Browser sessions, tabs, download sizes and timeouts are bounded by runtime configuration; local `file://` files are allowed by default and private networks are blocked by default.
- wunder Android uses system WebView: `network` has no response status or body, while `console` and `file_upload` match desktop/cloud semantics; dialog timing differs from Playwright. wunder Desktop and wunder Cloud use the bundled Playwright provider for full capability.

## When something goes wrong

- **Tool unavailable**: check that both the browser tool and runtime are enabled; on wunder Server and wunder Cloud ask an administrator to confirm configuration.
- **Ref stale or element not found**: observe the page again for new refs; wait for loading after a refresh. If a selector misses, use a ref from the observation or visible text.
- **Click seems to do nothing**: inspect the page or screenshot after the action; the control may be covered, need scrolling into view, or have opened a new tab. Prefer conditional waits.
- **Dialogs make clicks look ignored**: under Playwright, arm a dialog answer first and repeat the click; the action result also reports a dialog that was dismissed automatically.
- **Text cursor rejected**: the page changed or the browser restarted; observe again before reading text and do not reuse the old cursor.
- **Upload fails**: confirm the file is inside the current workspace with no path escape; when no file chooser appears, locate the upload control from an observation.
- **Console or network is empty**: events are recorded only for the current tab with a bounded cache; refresh or operate in a new tab. For response status, use wunder Desktop or wunder Cloud.
- **Page blocked or will not open**: confirm the address is public http/https; private addresses need administrator allowance. For a login session, let the browser log in instead of using Web Fetch.

<!-- topic id="tools-read-image" block="tools" title="Image Reader" group="Multimodal" keywords="Image Reader,Typical requests,Pictures in the conversation" -->

Image Reader reads local images, screenshots, design drafts, GIFs and videos by path and brings the picture into the current conversation for the model to understand. It is not a networked image fetcher: the path must point inside the current workspace or an allowed local location. To modify an image (replace a background, remove objects, inpaint, upscale), use Image Generation under [Multimodal Generation](topic:tools-multimodal-generation). For a text transcript use speech-to-text; to judge tone, music or ambient sound use [Audio Reader](topic:tools-read-audio).

## Typical requests

- "Look at `screenshots/error.png` and quote the exact error text in the dialog."
- "The buttons in this UI screenshot look misaligned; help me spot the layout issue."
- "Turn `captures/demo.gif` into a contact sheet for an overview, then show frame 12 on its own."
- "Compare `renders/v1.png` and `renders/v2.png`, point out what changed, and give a numeric difference."
- "Check whether these frames contain large blank areas; report numbers only, no images."
- "Watch `captures/demo.mp4` at one frame per second and find the second where the scene changes."

## Pictures in the conversation

Static images are automatically scaled to a model-friendly size, with a long edge of at most 2048 pixels and about 2500 32-pixel patches. After heavy downscaling, small text and 1-pixel lines are unreliable; crop and scale for detail. Images stay in context so they do not need to be reread every turn; if context compaction drops the image, read the same path again. The numeric-only stats mode does not inline an image and suits bulk checks.

GIFs are never sent whole. Without frame parameters the result is a contact sheet labelled with 0-based frame numbers; a specific frame returns that frame as a full-resolution PNG; an interval extracts frames at that step; at most 8 frames can be requested at once. Videos become a sequence of image frames, with a transcript attached when there is an audio track; you can also use a per-second frame rate or one contact sheet for the whole clip.

A contact sheet samples the whole clip uniformly into at most 16 frames, at most 4 columns; videos are reduced to 16 frames first. Cells follow the true frame aspect ratio without stretching or cropping, and each cell shows its 0-based frame number at the lower left. When sampled frames differ in size, one scale factor applies to all of them so small frames are not blown up independently. `sheet.frame_indices` lists each cell's source frame number in row-major order, `sheet.frame_sizes` gives source frame sizes, and videos warn which cell corresponds roughly to which second. Use the starting frame parameter to page through long animations.

## Parameters at a glance

- `path`: local visual media path, workspace-relative or an allowed absolute path.
- Static detail: `crop` uses `x,y,w,h` (left, top, width, height); `crop_xyxy` uses `x1,y1,x2,y2` (bottom-right excluded). They are mutually exclusive. Crops that run past the image edge clamp to the boundary and report the actual region; only a start point completely outside the image fails.
- `scale`: display scale after cropping, such as 2 for double size or 0.5 for half, up to 16; output side is capped at 6000 pixels.
- `stats`: adds dimensions, mean luminance, estimated background color at the corners, non-background pixel ratio and edge pixel ratio; numbers remain as text even if the image is omitted from context. `stats_only` returns numbers without inlining the image.
- GIF frames: `frame` for one 0-based frame; `frames` for up to 8 frame numbers; `frame_step` for interval sampling (0 means first frame only, 2 means frames 1, 3, 5...); `sheet` for a contact sheet; `frame_start` for the sampling start of a sheet.
- Video frames: `frame_rate` sets frames per second and also works for GIFs; `sheet` works the same way.
- Comparison: `compare_with` names a second image and returns a side-by-side image by default (left is `path`, right is `compare_with`). With `compare_mode` set to `diff` it returns a triptych (left image, red difference heatmap, right image) plus SSIM, mean absolute difference and changed-pixel ratio; a differently sized right image is scaled to the left. `compare_with` cannot combine with crop, scale or stats. For a GIF comparison, use `compare_frame` for the comparison image and `frame` for the main image.
- `frames` cannot combine with sheet, crop, scale, stats or comparison; `frame` and `frames` are mutually exclusive.

## When something goes wrong

- **Cannot read or unsupported**: confirm the path is accessible, the file exists, and it is an image, GIF or video; a single file may be up to 128 MiB. Download web images into the workspace first.
- **Text or detail is unclear**: do not reread the whole image repeatedly; crop the problem area and scale it up. Tiny text after heavy downscaling is not reliable evidence.
- **An animation shows one sheet**: that is the default. Use a frame number for an exact frame, an array for several frames, or a contact sheet with `frame_start` to inspect rhythm.
- **Comparison fails**: check for mixed crop, scale or stats parameters and confirm the comparison path; for animated comparisons supply the comparison frame.
- **Stats look different from expectation**: stats are computed inside the crop region; use `stats_only` for precise numeric checks without spending vision budget.
- **Model has no vision**: when the active model explicitly rejects image input, Image Reader is filtered or refused. Switch to a vision model or process the content as text first.

<!-- topic id="tools-read-audio" block="tools" title="Audio Reader" group="Multimodal" keywords="Audio Reader,Listen to a recording,Select or compare clips" -->

Audio Reader (`read_audio`) sends the sound of a selected clip to the current chat model. Use it for tone, rhythm or ambient sounds. For a transcript or subtitles, use [Speech to Text](topic:tools-multimodal-generation). For video frames, use [Image Reader](topic:tools-read-image).

## Listen to a recording

1. In model settings, enable **Audio** for a language model that accepts native audio input. Connections using the Anthropic Messages protocol don’t support this tool.
2. Audio Reader is off by default. Enable it in the agent’s tool settings, save and start a new thread. On Cloud, an administrator must also enable it under **Built-in tools**.
3. Put a recording in the current [workspace](topic:concepts-workspaces). Substitute its filename in this message and send it:

> Listen to the first 15 seconds of recording.m4a. List the background sounds and the time each one starts. Mark anything you can’t hear clearly.

The tool reports the actual start and end times. The model hears only that clip. With a remote model, the clip goes to the model provider with the next request. Chat history keeps only the path and time range. Specify the clip again to replay it.

## Select or compare clips

- **Video soundtrack**: “Listen only to seconds 12.5 through 23 of clip.mp4 and mark where the music fades out.” The tool uses FFmpeg to read the first audio track, not the picture.
- **Compare two clips**: “Compare seconds 0–10 and 30–40 of recording.m4a. Describe changes in speech rate and pauses.” Each round allows two clips. Send another message for a third.
- **Keep listening**: Each clip lasts at most 60 seconds. If more audio remains, `next_start` gives the next starting point. Say “Continue listening from where you stopped.”

## Files and time ranges

`path` must point to an accessible local audio or video file, not a URL. Both `start` and `end` are measured in seconds from the beginning of the file and accept decimals. The default start is 0. Without an end time, the tool reads up to 60 seconds. Each clip must be 0.025 to 60 seconds long.

If the tool can’t read the sound, check that the file is in the current workspace, plays correctly and has an audio track. Try a short clip starting at 0 to rule out a start time beyond the end of the file.

<!-- topic id="tools-multimodal-generation" block="tools" title="Generation" group="Multimodal" keywords="Multimodal Generation,Typical requests,Artifacts and confirmation" -->

Describe what you want to generate in chat, or specify the recording to transcribe. For tone, music or background sounds, use [Audio Reader](topic:tools-read-audio).

| Tool | Use | Prerequisite |
| --- | --- | --- |
| Speech Generation `generate_speech` | Narration, announcements, accessibility playback; can clone a voice from reference audio | A configured text-to-speech (TTS) model |
| Speech to Text `transcribe_speech` | Meeting recordings and voice messages into text, optionally with timestamps or subtitle formats | A configured speech-recognition (ASR) model |
| Image Generation `generate_image` | Text-to-image, or edit, inpaint or restore an existing image | A configured image-generation model |
| Video Generation `generate_video` | Generate a short video from a prompt | A configured video-generation model |

Configure a model of the matching type in model settings, then enable the tool in agent settings. Save and start a new thread to apply the change.

## Typical requests

- "Read this announcement aloud as speech, save it to `deliverables/notice.mp3`, and speak a little faster."
- "Clone the voice from `voice/ref.wav` and read the opening line below; the reference text is 'Welcome to this episode'."
- "Transcribe `meeting.m4a`, mixed Chinese and English, and output the content as timestamped SRT subtitles."
- "Generate a 1024x1024 cover, dark blue tech style, no text, saved to `deliverables/cover.png`."
- "Replace the background of `photos/team.png` with a night city while keeping the people unchanged; change only the background."
- "Inpaint the area indicated by this mask; white regions should become grass." (supply the original image and `mask_path`)
- "Generate a 5-second 832x480 video of waves on a beach, with frame interpolation enabled."

## Artifacts and confirmation

The three generation tools write into the current workspace. An explicit output path writes to that relative path, adding an extension from the response type when missing. Without a path, output goes under `temp/generated_media/` named with a `speech`, `image` or `video` prefix and a UTC timestamp. The default is scratch space; pass a path explicitly when the artifact must stay as a deliverable.

Image Generation refuses to overwrite an existing path by default and only overwrites when `overwrite` is explicitly enabled. Paths pointing to directories, escaping the workspace, or matching an input image are rejected. When an output format is specified it must agree with the path suffix. An empty `seed` is randomized and returned in the receipt; pass it back next time to reproduce the same image.

Speech to Text returns the transcript and the raw response without saving a file. To keep subtitles, give a filename in chat and ask to save them.

## Parameters at a glance

- **Speech Generation**: `text` is required and cannot be blank after trimming; optional `path`, `model_name`, `voice`, `instructions`, `response_format`, `speed`. For voice cloning, supply a workspace reference audio path `reference_path` or a direct URL/path `ref_audio`, together with `ref_text`. `ref_text` without reference audio errors, and an empty reference audio errors immediately. Leave the voice parameters empty to keep the model's fixed voice across segments. Extra model-specific parameters go in `model_specific_params` as a JSON object.
- **Speech to Text**: provide either `path` (workspace audio path) or `source_public_path`; the file must exist and be a regular file. Optional `model_name`, `language`, `prompt`, `response_format` (json, text, verbose_json, srt, vtt and similar), `temperature`, `filename`, `content_type`.
- **Image Generation**: `prompt` is required; optional `path`, `model_name`, `size` such as 1024x1024, `output_format` (png/jpeg/webp), `negative_prompt`, `num_inference_steps`, `guidance_scale`, `seed`, `overwrite`. For edits, put input images in the `input_paths` array (first is primary) and describe only the change in `prompt`. Inpainting uses `mask_path` where white means regenerate and must match the primary image size; extra references use `reference_path` together with `input_paths`. The legacy `input_path` still works but cannot be combined with `input_paths`. Size must have both sides divisible by 16, short side at least 32, and long side within the model limit (1024x1024 by default, raised in model configuration); oversized requests are scaled down with a warning. Do not pass `size` for upscaling or detail restoration; keep the original dimensions.
- **Video Generation**: `prompt` is required; optional `path`, `model_name`, `size`, `seconds`, `fps`, `num_frames`, `negative_prompt`, `num_inference_steps`, `guidance_scale`, `guidance_scale_2`, `boundary_ratio`, `flow_shift`, `seed`, `enable_frame_interpolation`. Video generation runs synchronously and takes longer than images.

## When something goes wrong

- **Tool unavailable**: confirm a model of the matching type is configured and the current agent selected the tool; on wunder Server an administrator must also enable it under built-in tools.
- **Empty text or prompt**: fill in the content and retry. Long text is not truncated by the platform; the upstream provider returns a length error, so split it yourself.
- **Reference audio and text mismatch**: confirm the reference audio exists, is non-empty and accessible; reference text without audio, or audio without the required settings, errors.
- **Image size rejected**: adjust to the suggested size with both sides multiples of 16; the result reports the actual size and its source.
- **Image generation failure without throwing**: the failure result includes the model, mode, size, input image and failure summary; fix the parameters accordingly. Retryable failures such as a busy provider or timeout may work with a smaller scope; invalid parameters or an unconfigured model need configuration changes. Do not loop on the same request.
- **Mask or reference image error**: the mask must match the primary image size and is only valid with input images; a standalone `reference_path` or mixing it with `input_path` errors.
- **Artifact missing**: check the workspace used during execution; without a path, look under `temp/generated_media/` by type and timestamp. Give an explicit path for deliverables.
- **Slow or expensive generation**: call once per task and adjust parameters after a failure. Use [Image Reader](topic:tools-read-image) to inspect images, [Audio Reader](topic:tools-read-audio) for sound, and Speech to Text when only text is needed.

<!-- topic id="tools-desktop-control" block="tools" title="Control" group="Desktop" keywords="Desktop Control,When it is available,Typical requests" -->

Use Desktop Control for graphical programs that have no command-line, file or web interface. When [Workspace Files](topic:tools-workspace-files), [Run Commands](topic:tools-exec) or [Browser](topic:tools-browser) can do the job, prefer them: Desktop Control is slower, more sensitive to windows and resolution, and acts on the user's real screen. It both acts and observes: it injects mouse and keyboard actions and then captures a screenshot, or just waits and captures to confirm the current desktop state.

## When it is available

- Only on local surfaces, wunder Desktop and wunder CLI. wunder Server and wunder Cloud run on other machines with no access to this screen. wunder Android uses phone control instead.
- Windows and Linux/X11 only; a pure Wayland session cannot capture frames.
- The active model must support vision. When the model explicitly declares no image support, Desktop Control is filtered out.
- Select Desktop Control in agent settings. wunder Desktop and wunder CLI turn on the local default switch at startup.

## Typical requests

- "Open Notepad, type in the text below and save it as `notes.txt` on the desktop." (with actual desktop access)
- "Look at the current screen and tell me which window is in front."
- "Open the top-right menu, choose Settings, then take a screenshot for confirmation."
- "Wait two seconds and capture the screen again to see whether the last action took effect."
- "Drag across the canvas to rotate the view, then show me the result."

## Actions and coordinates

One call performs one action. Pointer actions take a position in the pixel coordinates of the most recent screenshot: `normalized_width` and `normalized_height` in the previous result are that screenshot's exact pixel size (a 1920x1080 desktop stays 1920x1080; only larger screens are scaled down, and smaller screens are never enlarged), so use the coordinates you see without any conversion. A position may be a box `[x1,y1,x2,y2]` or a center point `[cx,cy]`. Out-of-range coordinates are rejected rather than clamped.

The 17 actions are left click, left double click, right click, middle click, left/right/middle hold, left/right/middle release, scroll up, scroll down, key press, type text, wait, move mouse and drag.

- `wait` and `press_key` need no coordinates. `wait` takes `delay_ms` from 0 to 30000 (larger values are clamped to 30000) and captures after waiting.
- `type_text` may omit coordinates: without them it types into the currently focused control without clicking again; with coordinates it first moves the pointer there and clicks. Newlines in `text` are sent as Enter, tabs as Tab, and CRLF counts as one Enter. Non-ASCII text such as Chinese and emoji does not depend on an input method, but if the target app is in a Chinese IME composition state, keystrokes enter pre-edit first and you must switch it to English first.
- `press_key` takes `key`, such as `ctrl+c`, `enter` or `f5`.
- Scrolling uses `scroll_steps` (at least 1) and may omit coordinates to scroll at the current pointer; dragging uses a target box `to_bbox` and optional movement duration `duration_ms`.
- Each action accepts only its own fields; extra or cross-action fields are rejected.

## After-action confirmation

Except for `wait`, an action first waits about 320 ms, then compares frames until the picture settles (up to about 2 seconds), and returns the post-action screenshot. A copy is kept in a temporary directory under the user's container, retaining only the most recent frames (3 by default) so files do not accumulate. The model sees the latest frame through an appended image message; the tool result itself carries text and status. Each action adds one image-viewing cost, so plan tasks at one call plus one image per action.

`action_applied` means the action was sent; `observation_stable` says whether the frame had settled; `observation_settled_ms` is the settling time; `normalized_width` and `normalized_height` define this round's coordinate space. Unstable frames also report a change ratio. A capture failure does not turn an applied action into a failure: the result says it was applied but has no screenshot. Do not blindly repeat the click; use `wait` and look at the screen first.

Actions are real input injection with no rollback. Hold and release must be used in pairs or pointer state may remain stuck; drag is press, smooth move, release. After changing monitors, resolution or display scaling, observe again and read the new normalized dimensions.

## When something goes wrong

- **Capability not enabled or unsupported**: confirm wunder Desktop or wunder CLI on Windows or Linux/X11, a vision-capable model, and Desktop Control selected for the agent. wunder Server, wunder Cloud and wunder Android do not provide it.
- **Reports disabled**: select Desktop Control in agent tool settings; changes apply to new threads.
- **Coordinates rejected or malformed**: read the normalized dimensions from the latest result and express the center or box in that space; do not reuse coordinates from an earlier screen.
- **Click or typing has no effect**: inspect the post-action screenshot for focus, overlapping dialogs and target position; click an input first and then type, or give `type_text` coordinates. Switch the target app out of Chinese IME pre-edit first.
- **Capture fails or waits too long**: check for a locked screen, a different user session, or X11 access under Wayland. Capture timeout defaults to 5 seconds; retry later or reduce consecutive actions.
- **Picture never settles**: animations, video, progress bars or blinking cursors keep changing. After bounded probes the tool returns the newest frame marked unstable; judge from the screenshot and avoid repeating the same action.

<!-- topic id="tools-subagent-control" block="tools" title="Subagent Control" group="Threads and Subagents" keywords="Subagent Control,Typical requests,Dispatch and return" -->

A subagent is a temporary work unit spawned by the main agent inside the current task tree. It takes a clear task, returns its result, and is then reclaimed. It is a collaboration mechanism, not a new long-lived conversation; use [Thread Control](topic:tools-thread-control) to create, switch or archive task threads.

## Typical requests

- "Split this into three parallel parts: verify the input format, organize sources, and check output fields, then merge everything into one report."
- "Spawn a subagent to check the response format of these APIs while I keep editing the document."
- "Tell the running subagent to ignore chapter three and handle only the first two."
- "Show the progress and results of both subtasks."
- "Stop the second subtask; it went the wrong way. Let the first continue."
- "Close and clean up the format-check subagent, but keep its history."

## Dispatch and return

Background dispatch is the default: one call returns accepted immediately with the child thread id and run id, and completion automatically wakes the parent thread with the result. The parent can do other work or end its turn; no polling, sleeping or scheduled task is needed. Only when the next step immediately depends on the result should the parent wait synchronously: it blocks until the child finishes and reports progress about every 5 seconds.

Several independent tasks can be spawned in a row in the same message; each runs and reports independently. A child cannot see the parent's context, so the task brief must stand alone: goal, necessary background, constraints and expected deliverable. To share recent context, copy the last 0–16 user turns (default 0) or attach a summary of up to 16384 bytes; with neither, the child reads no history. Name children by task, such as "format check", rather than leaving the default "New session".

"Accepted" only means dispatched, not done. When a result arrives the parent is woken with a message. If the automatic delivery shows only a preview or the history was compressed into a result handle, use the child id to read the full history.

## Actions and parameters

| Action | Purpose |
| --- | --- |
| `spawn` | Spawn a subagent; requires the `task` brief |
| `list` | List children under a parent; default 50, up to 200 |
| `history` | Read a child thread's message history |
| `status` | Read the target's current snapshot without waiting |
| `wait` | Wait until a completion condition or timeout |
| `send` | Add a follow-up instruction to a child |
| `interrupt` | Request cancellation of a run without changing session state |
| `close` | Close a child session, optionally cascading to descendants |
| `resume` | Make a closed session active again; with a message it acts like a follow-up |
| `report` | Child reports to its direct parent; child-only |

Spawn options include `session_name` (display name; `label` is still accepted), `agent_id`, `model` (overrides the default subagent model, checked against the user's ownership), `run_timeout_seconds` (run limit only, not the parent's synchronous wait), `run_in_background` (default true; false blocks this turn), `fork_turns`, `context_summary`, and `cleanup` (`keep` by default, or `delete` to clear runtime state and close the thread while keeping history viewable). Without a target, the current session is the parent; an explicit run id, session id or parent id selects another target.

## Concurrency and wait boundaries

- A parent thread runs up to 4 concurrent subagents by default, configurable under subagent settings from 1 to 64. Queued, running and waiting children all count; a spawn over the cap is rejected without leaving an empty session. When `model` is explicit, the cap follows that model's own configuration. Non-chat models (embedding, speech-to-text, TTS, image, video) have no such setting.
- Nesting is capped at 32 levels inside one root tree; one target selection holds at most 200 ids. Single-target actions such as history or send require exactly one target: exact id first, then a unique similar name under the same parent, then a sole child; otherwise they fail and return the accurate id.
- A wait can end on completion, timeout, or a new message in the parent. When a child is running its current turn and its mailbox is open, a message enters that turn; otherwise it starts a new turn. Sending a message to itself fails. A child report injects into the parent's next model round when the parent is running, or wakes a new turn when idle; submitting the same report twice does not duplicate it.
- `interrupt` only requests cancellation and leaves the session usable; `close` marks the session closed and cancels its run, optionally cascading to descendants; `resume` reactivates it. Children stopped by tool-failure protection, no-progress protection or the model round cap report a failure with the reason.

## When something goes wrong

- **Spawn rejected**: check how many subagents are running under the same parent; wait for earlier ones or close them, raise the concurrency limit, or select a default subagent model. A rejected spawn leaves no empty session, so retry after fixing.
- **Child reports failure**: the terminal state includes the reason — usually run timeout, tool-failure protection, no progress or exhausted rounds. Narrow the task, add background, and spawn again; do not resend the same instruction to a failed child.
- **No automatic return**: use `list` or `status` to check state first. Do not treat the missing wake-up as failure and poll. Oversized history returns a result handle you can page through, or read it by child id with history.
- **Target not found or ambiguous**: use the accurate id returned by spawn or list rather than a fuzzy name. The root thread cannot be a child target, and cross-root operations are rejected. Selecting too many targets is rejected; split the selection.
- **Cannot message itself**: a child can only report to its direct parent, never send to itself.
- **Surface differences**: wunder Desktop enables this tool by default; other surfaces require an administrator to select it in the agent's tools. Tool changes apply to new threads, not existing ones.

<!-- topic id="tools-thread-control" block="tools" title="Thread Control" group="Threads and Subagents" keywords="Thread Control,Availability,Typical requests" -->

One agent can hold several independent task threads, with scheduling, locks and runtime state isolated per thread. This tool manages task threads themselves: list, inspect details, create, switch, return to parent, rename, archive and restore. Temporary subagents that are reclaimed after a task belong to [Subagent Control](topic:tools-subagent-control); for how threads and rounds relate, see [Sessions and Rounds](topic:concepts-sessions-and-rounds).

## Availability

wunder Desktop lists thread control as an internal system tool: it is neither in the default set nor in the desktop selection list. On desktop, create, switch, rename and archive threads directly in the thread list. On wunder Cloud, wunder Server and wunder CLI, an administrator decides whether to expose it to the agent. Tool changes apply to new threads.

## Typical requests

- "Rename the 'Invoice cleanup' thread to '2024 invoice archive'."
- "Open a new thread for the quarterly review and keep the current agent's tools."
- "Go back to the parent thread and continue the previous task."
- "List the current branch and its direct child threads."
- "Archive the old test thread so it can be restored later."
- "Show this thread's details, including its parent and children."

## Actions and confirmation

- `list`: lists threads by scope. Each entry gives id, title, status, last update time, parent, runtime status and relation to the current thread (ancestor, current or child). The default scope is the current branch — ancestor chain plus current thread and direct children; you can also list direct children, root threads or all threads. Status defaults to active; archived or all are also available. Returns 20 by default, up to 200.
- `info`: shows one thread with its parent and direct children; defaults to the current thread.
- `create`: creates a thread. The parent defaults to the current thread; parent, title and owning agent can be specified. Without a title it is "New session". New threads inherit the parent's agent and tool overrides. By default the interface switches to the new thread; switching can be turned off explicitly.
- `switch`: switches to a target thread; the result carries the switched session summary and refreshes the interface.
- `back`: switches to the current thread's parent; fails when the current thread has no parent.
- `update_title`: replaces the title; non-archived threads stay or return to active, while archived threads remain archived after renaming.
- `archive`: archives a thread; reversible. It does not switch away by default. When switching is requested, it picks the first other active thread under the same agent, which is not guaranteed to be the one you want.
- `restore`: makes an archived thread active again, optionally switching to it.

## Parameters

`action` is required; `session_id` selects the target (default current thread); `parent_session_id` is only for creation; `agent_id` scopes the agent; `title` is used for creation or rename; `label` is an alias for creation; `scope` is `branch`, `children`, `roots` or `all` (default `branch`); `status` is `active`, `archived` or `all` (default active); `limit` is 1–200; `switch` controls whether the interface moves to the target after the action.

The "runtime status" in a listing comes from live in-memory monitoring and is not the same as the persisted active/archived status: an archived thread is not running, while an active thread may be idle.

## When something goes wrong

- **Thread not found or user id missing**: confirm the target id came from a listing or the current session, and that the request carries a user identity. Renaming requires a non-empty title.
- **Permission denied**: info, switch, archive and restore all check agent ownership; an explicit agent id must match the target thread's agent.
- **The interface moved to another thread after archiving**: that is the first other active thread picked when auto-switch is on, not a random or chosen one. Switch back to the thread you need.
- **Wanting to delete a thread**: this tool does not delete threads; archiving is reversible. Use the thread management UI for permanent cleanup.
- **Tasks did not follow the switch**: switching only changes what is displayed and where new input goes; it does not move running tasks out of other threads. Scheduling and locks are isolated per thread.

<!-- topic id="tools-memory-manager" block="tools" title="Memory Manager" group="System and Memory" keywords="Memory Manager,Typical requests,When memories apply" -->

Long-term memory stores stable information reused across conversations, such as reply language, formatting preferences, common constraints and to-dos. Memories belong to the current agent and current user; other agents cannot see them. They do not replace the current conversation and do not store one-off task details.

## Typical requests

- "Remember that I prefer Chinese replies with tables first, and do not give the conclusion before the explanation."
- "Remember this project's folder convention: deliverables go in `deliverables/`, temporary files in `temp/`."
- "I moved to a different department; update that memory."
- "List the long-term preferences you remember about me."
- "Delete the expired 'no meetings Friday afternoon' memory."
- "Clear all long-term memory for this agent." (Broad scope; confirm before running.)

## When memories apply

The system prompt receives only a short index of memory ids and titles by default, not every full body. When details are needed, the agent first lists or searches for an id, then reads the full entry. A newly written memory is injected when later threads initialize their prompt; a thread whose system prompt is already frozen does not change its existing rules because a memory was written. State the temporary requirement directly in the current thread when only this task needs it.

Write a short topic title, the full details in the content, and a tag for classification. Common tags include `profile`, `preference`, `constraint` and `todo`. Add a related memory id when this entry links to or replaces another. Memory time accepts ISO time or local time text and records when the thing happened.

## Actions and parameters

- `list`: returns recent memory index entries, 30 by default and up to 200, newest or oldest first. Each has id, title, tag and update time.
- `search`: matches title or content using `query`, 10 by default and up to 30. Hits include a snippet and say whether the title or content matched.
- `get`: reads the full content by `memory_id`, along with related memory id and memory time.
- `add`: adds an entry; title and content are required, with optional tag, related memory id and memory time.
- `update`: changes title, content, tag, relation or time by `memory_id`.
- `remove`: deletes one entry by `memory_id`.
- `clear`: removes all memory fragments and records for the current agent within the current user scope. Confirm nothing needs keeping before asking for this.

Example: add a "Reply language" entry with content "The user prefers Chinese replies by default, keeping technical terms in English" and tag `preference`. To update, first list or search for the id and edit that entry rather than adding a duplicate with the same title.

## When something goes wrong

- **Memory written but the current conversation is unchanged**: expected. Existing threads keep their frozen system prompts; start a new thread to verify, and put temporary rules for this task directly in the message.
- **Memory to edit or delete not found**: list or search for the exact id before reading, updating or deleting. Do not guess an id from the title.
- **Search returns nothing**: try shorter keywords or list recent entries first. Tags are not part of the searched content, so use content keywords.
- **Related id invalid**: confirm the linked memory still exists in the current scope; either clear the relation or update the original entry.
- **Clearing removes more than expected**: `clear` deletes every memory for this agent under the current user and cannot be undone by id. Export entries with list first when some must be kept; delete individually for a narrower cleanup.
- **Another agent or account cannot see a memory**: memories are isolated by user and scope; check the active account and agent. Existing threads also do not refresh their memory index live.

<!-- topic id="tools-schedule-task" block="tools" title="Scheduled Tasks" group="System and Memory" keywords="Scheduled Tasks,Typical requests,Task execution and confirmation" -->

Use scheduled tasks when something repeats on a fixed rhythm or should run once at a chosen time: a daily summary, a weekly report, or a build check a few minutes from now. Use it only for reminders, recurring work or timed actions the user explicitly asks for; do not use it to poll background commands or subagents, which notify automatically when finished.

## Typical requests

- "Remind me every day at 9:00 to summarize yesterday's error log, and send the result back to this thread."
- "Check whether the build succeeded in three minutes."
- "Generate last week's report in an isolated thread every Monday at 10:30 and return the result."
- "Move the daily 9:00 task to 9:30."
- "Pause that inspection task and turn it back on in a few days."
- "Run the weekly report task once right now."
- "List scheduled tasks and show whether the scheduler is on."

## Task execution and confirmation

Creating a task returns its job id, bound thread, schedule rule and next run time. Later update, query, enable, disable, delete and run-now actions all use this id; do not pass one on creation. A task binds to the thread where it was created; switching pages, opening threads or making another thread active does not change the binding. If the bound thread is archived or deleted, or its agent no longer matches, the task fails clearly instead of picking another thread.

There are two execution modes. Main-thread mode runs in the bound thread and, when triggered, interrupts the current turn like a user interjection so the timed task can run, while preserving user messages that were already queued. Isolated mode opens a clean child thread under the bound thread, marks it as a scheduled run, archives it after the run, and posts the result back to the bound thread as a separate completed round instead of feeding it to the model as a new user instruction. Scheduled runs keep the user's and agent's approval mode, model, tool capability and workspace configuration; an agent that requires approval does not become fully automatic just because a timer fired.

The same recurring task has at most one execution at a time. Even if it is set to every second while each run takes much longer, executions do not pile up concurrently. Missed intervals are skipped or collapsed and the next run is scheduled from the current time, keeping the latest rhythm instead of replaying every missed tick.

One-shot jobs use "in 3 minutes", "after 2h" or an absolute time with a timezone, are stored as an at-time schedule and delete themselves by default after success. Recurring jobs accept "every 5 minutes", "daily at 09:00", "每周一 10:30", English or Chinese natural language, and cron expressions. Structured time rules can specify a timezone. The minimum interval is 1 second. When both natural text and a structured schedule are given, the structured rule wins.

## Actions and parameters

Actions: `add`, `update`, `remove`, `enable`, `disable`, `get`, `list`, `run`, `status`.

- `job_id`: omit when creating; use the id from the creation result afterward.
- `name`: display name.
- `schedule_text`: natural language or cron text, in Chinese or English, including one-shot delays and absolute times.
- `schedule`: structured rule with `kind` (`at` / `every` / `cron`): `at` takes ISO 8601, `every` takes milliseconds (minimum 1000, optional first-run anchor), `cron` takes an expression and optional `tz` such as `Asia/Shanghai`.
- `message`: content sent to the agent when the job fires.
- `session`: `main` (runs in the bound thread) or `isolated` (runs in a child thread and posts the result back).
- `enabled`: whether the job starts enabled.
- Advanced fields such as delete-after-success and dedupe keys can be set; defaults suit everyday use.

## When something goes wrong

- **Invalid parameters or time rule**: check that the time text is complete and cron fields are all present; keep only one of the two rule forms. The minimum interval is 1 second and shorter ones are rejected.
- **Created but never fired**: check the job's bound thread, enabled state, last result and last error in the list. Confirm the bound thread is not archived or deleted and its agent matches. The scheduler status is included in query results.
- **Server says the scheduler is off**: create, update, enable and manual run return an explicit error, while list still reads and shows scheduler status. Ask an administrator to enable scheduling and reload the configuration or restart the service.
- **Immediate run is accepted with no result yet**: `run` triggers asynchronously; queued only means accepted. End the current reply and let the job run in its bound or isolated thread; check status and last result in the list rather than polling in the same turn.
- **Execution blocked on approval**: scheduled runs never skip approval. Handle the pending approval in the bound thread or approval prompt, or adjust the agent's approval level.
- **Times are shifted by hours**: the cron expression uses the wrong timezone; set `tz` explicitly. Natural-language local times use the system timezone, so cross-timezone jobs should use an absolute time or explicit timezone.
- **Result missing**: main-thread results live in the bound thread; isolated results post back to the bound thread, with the raw run in the corresponding thread log. Check whether you switched workspace or thread.

<!-- topic id="tools-goal" block="tools" title="Goal Mode" group="Goal State" keywords="Goal Mode,Starting a goal,Typical requests" -->

A goal attaches a long task with a clear completion condition to the current session. Whenever the session is idle, the driver submits another continuation round until the goal completes, is paused, is blocked or runs out of its round budget. A one-turn request needs no goal; work that needs frequent user decisions fits normal chat with the question panel better.

## Starting a goal

Only the user starts goals; the model cannot create or replace one. Entry points include:

- The `/goal <description>` slash command on wunder CLI, wunder Cloud and wunder Desktop; also `/goal clear`, `/goal edit <new description>`, `/goal pause` and `/goal resume`.
- The goal banner above the input box on wunder Desktop, with inline edit, pause, resume and clear.
- The goal bar in the message area on wunder Cloud.

wunder Admin has no goal UI and offers no goal operations in the governance surface. Clearing a goal does not undo completed work: persisted messages, tool results and file changes remain.

## Typical requests

- `/goal Organize the 12 research files under docs/reports into one comparison table, export it as Excel, and write a summary of at most three pages.`
- "Change the goal to cover only the first six files and run at most 20 more rounds."
- "Pause the goal; I will continue after fixing the source files."
- "Show the goal's current state, how many rounds it has used and how many remain."
- "Read the goal's phase, activation state and blocked reason to identify where it stopped."

## Model-side actions

The model has one `goal` tool with exactly six actions and no creation action:

| Action | Purpose | Required fields |
| --- | --- | --- |
| `get` | Read the current goal, phase, revision and remaining rounds | `action` |
| `edit` | Change the goal description or round cap | `action`, `goal_id`, `revision`, `objective` |
| `pause` | Pause automatic continuation | `action`, `goal_id`, `revision` |
| `resume` | Resume automatic continuation | Same as above |
| `complete` | Mark as completed | Same as above |
| `blocked` | Report a persistent blocker | Same as above, plus `blocked_reason` |

The objective is capped at 4000 characters; the round cap can be adjusted between 1 and 10000, defaults to 256, and cannot be set below rounds already started; the blocked reason is capped at 4000 characters. Every change increments the revision. All mutating actions must carry the goal id and current revision returned by `get`; a mismatch is rejected so automatic continuation and human edits do not overwrite each other.

Authority depends on who started the turn: a direct human turn may use all six actions; a continuation round of this goal may only use `get`, `complete` and `blocked`. Editing, pausing and resuming require a human turn; a continuation round can only wrap up or report a blocker.

## Phases, rounds and confirmation

A goal has four phases: active, paused, blocked and completed. Starting the next round requires three things together: active phase, an in-process active flag, and rounds started below the budget. The budget counts model rounds, not tokens; the system does not track tokens spent. There is no cooldown between rounds; an idle session is evaluated immediately.

"Blocked" does not mean the task is difficult, uncertain or still has work left. The model must report a concrete blocker that persists across rounds, and the same blocker must hold for at least 3 consecutive continuation rounds before the goal may be marked blocked; otherwise it is rejected.

The active flag lives in process memory and is not persisted. After a process restart, session restore or fork, the driver does not continue automatically even if the phase still shows active; one explicit resume is required. When a goal is not moving, check the phase, remaining rounds and whether it has been reactivated.

Each call returns a goal snapshot with id, phase, revision, objective, rounds started, round cap and remaining rounds; the goal bar or banner updates in sync. Use `get` for the authoritative state instead of reusing a revision from a previous round.

## When something goes wrong

- **Revision conflict**: another action already changed the goal. Call `get` for the latest id and revision, then retry with the new values rather than the old ones.
- **Model tries to create a goal and is rejected**: goals can only be started by the user; create one via `/goal`, the goal bar or the goal banner.
- **Edit or pause rejected in a continuation round**: authority is insufficient. Wait for the user to post in the thread, then let the agent edit, pause or resume.
- **Blocked report rejected**: not enough rounds or the reason is not concrete. Keep working and recording the same blocker until it spans at least 3 continuation rounds.
- **Goal stops moving**: check in order whether the phase is active, remaining rounds are zero, and whether a restart lost the active flag; send a resume after a restart.
- **Wanting different goal content**: edit the description in a human turn, or stop the current goal and create a new one. Clearing a goal does not roll back completed file changes.

<!-- topic id="tools-mcp" block="tools" title="Connect MCP" group="Extensions" keywords="Connect an external MCP service,Add a server,Verify access" -->

Ask the provider for a **Streamable HTTP** endpoint and access requirements. If an external application needs to administer wunder instead, ask an administrator about the [sync endpoint](topic:capabilities-mcp-endpoint). That is a separate connection.

## Add a server

1. On Desktop or Cloud, open **Settings → MCP** and use the add button above the server list. Pick a distinct name.
2. **Enter the fields**: supply a name and the full endpoint, including its path. Choose `streamable-http`. If required, set request headers as instructed by the provider. Keep credentials out of chat and screenshots. Save.
3. **Alternatively, paste a configuration**: switch to the paste tab and supply JSON, such as the provider's `mcpServers` configuration. Check each name and address before parsing and adding. **Matching names can update existing entries**. Keep a copy of the old settings. A local `stdio` launch command is not a URL.

![Desktop: switch between individual fields and pasting an MCP configuration](art/guide-desktop-mcp-fields.png)
*Desktop: use a unique server name and an optional display name. Enter the endpoint, not the provider's home page.*

![Cloud: name, address and transport fields in Add MCP server](art/guide-cloud-mcp-fields.png)
*Cloud: the server makes the connection. An address reachable only from your computer may not work here.*

## Verify access

1. Select the server and connect. The entry alone confirms only that the configuration was saved. Look for the tools on the right and inspect their inputs. Enable only those you need.
2. Check the current agent's tool selection. In a new thread, name the service and request a read-only operation on sample data. Expand the activity to check the tool and its result.
3. Individual tools usually appear as `server@tool`. A bundled server can appear as a single entry. The agent can list tools, inspect a description, then call a tool. Restrictions still apply.

## A connection fails or a tool is missing

- **Unsupported transport**: confirm the provider offers Streamable HTTP. Changing a dropdown cannot convert legacy SSE or local `stdio` into a compatible endpoint.
- **Saved but not connected**: check the URL, permissions, headers and expiry, then reconnect.
- **Connected but missing a tool**: compare the provider's list with allowed tools and the agent's selection. Lists are briefly cached; refresh after a short wait. See [tool availability](topic:concepts-tools).

<!-- topic id="tools-skills" block="tools" title="Use a skill" group="Extensions" keywords="Import a skill and try it with an agent,Import an archive,Read the instructions, then try a sample" -->

A skill helps when you check every document against the same rules. For a one-off change in wording, put the instructions in your message instead.

## Import an archive

1. On Desktop or Cloud, open Settings → Skills. Check whether a suitable skill already exists. Global read-only skills cannot be edited here.
2. Obtain an archive from a trusted source. Inspect its `SKILL.md` first. Check the name, purpose and files it expects to work with. Skills can include executable scripts.
3. Click the import icon and select the archive. Select the imported skill and check that its instructions are available. If a name conflicts, compare the versions before replacing your changes.
4. Check that the skill is selected in the agent's tools or capabilities. Try a new thread so you aren't testing an earlier set of instructions.

![Cloud skill settings with refresh, import and export at the upper right](art/guide-cloud-skill-settings.png)
*Cloud distinguishes custom and built-in skills in the list. Use the up arrow to import.*

## Read the instructions, then try a sample

- “Read the proofreading skill and list the checks and inputs. Don't run scripts.” Use the name shown in your list. If names overlap, select a match or qualify a shared skill with `owner@skill`.
- “Use those checks on the sample copy. List suggestions without editing the original.” Check which skill the agent read and compare its output with the list of checks.
- [Reading a skill](topic:tools-skill-call) doesn't run its scripts. A skill containing only instructions is valid. Confirm the input and output locations before running any scripts.

## Troubleshooting

- **Import failed**: Check that the archive contains a skill directory with `SKILL.md` and a name and description in its header. If the current environment can't extract your format, repack as ZIP.
- **Imported but not used**: Refresh, check the exact name, account and agent selection. After an edit, compare results in a new thread. See [Prompts and skills](topic:concepts-prompt-and-skills).
- **Instructions load but the script doesn't run**: Check whether execution is part of the task. Automatic Python entry detection looks for `run.py`, `skill.py`, then `main.py`. Verify dependencies where the task actually runs, then try a smaller input to check timeouts and file permissions.

<!-- topic id="concepts-workspaces" block="capabilities" title="Manage files" group="Everyday tasks" keywords="Workspaces, working folders and saved files,Make the input available,Create an output you can find" -->

A **workspace** holds files and folders. The **working folder** is where a task starts looking. If you're already in `Drafts`, ask for `notes.txt`. Asking for `Drafts/notes.txt` can send the agent one level too deep.

## Make the input available

- [Desktop](topic:forms-desktop-usage): Choose a separate folder for this task. Add copies of the inputs and check the working folder. Avoid granting access to an entire drive to reach one file.
- [Android](topic:forms-android-usage): Open the workspace from the conversation drawer. After using the file picker, check the filename in the destination. To use an output in another app, save it to the phone from the file menu.
- [Cloud](topic:forms-cloud-usage): Upload the file and wait for it to appear. Pasting a path from your computer doesn't transfer the file. Editing a downloaded copy won't change the cloud original.
- [CLI](topic:forms-cli-usage): Check the working directory at startup. For a [connected device](topic:capabilities-interlink), confirm the device name and the remote folder. Identically named folders may contain different files.

## Create an output you can find

1. Ask: “List only the filenames and sizes in this folder. Skip subfolders.” If the input is missing, check the directory and the upload.
2. Ask: “Save the first paragraph of notes.txt as excerpt.txt. Pick another name if it already exists. Report the relative path you actually used.”
3. Refresh the file list and compare the result with the original. To share it, save a copy somewhere the recipient can access.

## Working on the same files in two threads

Threads have separate conversations but can share files. Use different output folders for parallel edits and merge only after review. Starting a new thread doesn't back up files, and restoring an archived conversation won't recover a deleted original.

If you can see a file but cannot write to its folder, save a copy in a writable folder. For similar names, ask the agent to [search by name or content](topic:tools-workspace-files) and show the candidate paths before proceeding.

<!-- topic id="concepts-sessions-and-rounds" block="capabilities" title="Threads and rounds" group="Everyday tasks" keywords="Continue a conversation or start a new thread,Pick up yesterday’s work,Start a separate task" -->

An agent can run several threads. Each has its own conversation and activity history. A session generally means one thread.

## Pick up yesterday’s work

1. Return to the same device, account and workspace. Find the thread by title or last activity. Restore the conversation from the archive if you archived it.
2. Read the latest request, run status and output filename. Load earlier messages as needed. A partial view of a long conversation does not mean earlier work was lost.
3. Try “Continue with the copy we just made. Check its name and list the changes you would make to paragraph two before editing.” If you switched devices, confirm you can still access the file.

## Start a separate task

Click + beside the workspace name to start a thread. Include the materials and constraints you want to carry over. A new thread does not automatically include the other conversation. Give parallel tasks separate output folders. Independent conversations can still edit the same file. See [parallel threads](topic:concepts-core-multithreading).

## Read the activity history

- **User rounds** count submitted messages. A follow-up may wait in a queue while the thread is busy.
- **Model rounds** track steps such as finding a file, reading it, editing it and replying. Several steps do not mean you sent the message twice.
- **Requests and quota**: a tool running on its own is not another model request. Check [actual requests and quota](topic:concepts-quota-and-token-usage) rather than counting tool entries.

Start at the user message, expand the work log or thread trace, then locate the last successful action and the first error. Long records can be shortened on screen. Check the output file itself.

<!-- topic id="concepts-presence-and-runtime" block="capabilities" title="Read task status" group="Everyday tasks" keywords="Tell task status from device availability,Act on the state in the original thread,The list and the conversation disagree" -->

## Act on the state in the original thread

- **Running**: Check recent output and the last tool call. A long command can be quiet for a while. Switch threads to do something else.
- **Waiting for approval**: Review the action, folder, overwrites and any outgoing data. Grant one-time permission for a single action. If the scope is unclear, decline and ask for a list of proposed changes.
- **Waiting for input**: Find and submit the last question or choice card. Saying “continue” in another thread won't answer it.
- **Stopping**: Wait for the state to change. Check which actions, especially file writes, already completed before retrying.
- **Idle**: Nothing is running. Check the last message for success, failure or cancellation. A paused goal can also be idle.
- **Not loaded**: Live status is not available yet. Reopen the thread before concluding the task is lost.

## The list and the conversation disagree

Return to the same device and account, reopen the thread and check the latest activity. For remote work, check [device connectivity](topic:capabilities-interlink). Avoid repeated submissions. If the result is missing, [find the last successful step](topic:concepts-boundary-handling).

<!-- topic id="concepts-boundary-handling" block="capabilities" title="Recover and retry" group="Everyday tasks" keywords="Recover after an interrupted task,Connection lost or task stopped,A tool failed" -->

## Connection lost or task stopped

1. Reopen the original thread and check the last tool result and [task status](topic:concepts-presence-and-runtime). Remote work may still be running.
2. Inspect the saved copy, check the recipient's inbox or look up the submitted record. A missing confirmation does not mean the action failed.
3. Retry only missing work. For example: “Check the output folder. The first two files are saved. Only create the missing third file. Do not overwrite anything.”

## A tool failed

- **File not found**: Check the folder, extension and device. [List the files](topic:tools-workspace-files) before reading one.
- **Permission denied**: Check for declined approvals or a file outside the authorized folder. Move a copy into the permitted folder rather than granting access to an entire drive.
- **Partial output**: Check whether the command has finished. Save long results to a file and read them in sections. Don't rerun a command that changes data just to see the last few lines.

## A conversation is too long or a requirement was missed

[Context compression](topic:concepts-core-context-compression) can replace earlier messages with a summary. Restate exact requirements and identify the files and sections to reread. If the limit persists, start a new thread with a short handover of decisions, pending steps and input and output paths instead of pasting the entire log.

<!-- topic id="concepts-quota-and-token-usage" block="capabilities" title="Check and restore quota" group="Everyday tasks" keywords="Check request quota and tokens,Cloud reports insufficient quota,When context use is high" -->

## Cloud reports insufficient quota

1. Open **Settings → Account** and check your balance and daily grant below the usage statistics. Regular users receive 1,000 units each day; unused units carry over. The daily grant is applied on the first use or quota adjustment that day. Missed days aren't backfilled.
2. Check other threads and scheduled tasks under the same account. One message can trigger multiple model requests. An actual request costs one unit, including failed calls, requests to compact context, and retries.
3. Wait for quota to return or ask an administrator to adjust it in **User Accounts**. Check the original thread for results once the balance is restored and retry only the unfinished steps.

All threads share the account balance. Running a tool or loading history does not itself use quota. Administrators can be exempt. Check model provider billing in the provider's portal.

## When context use is high

Check the context or usage indicator in the conversation. Long attachments, pasting the same text repeatedly and large tool results take up space. Ask the agent to read a smaller range. When starting a new thread, carry over the task, constraints and output paths. See [context compaction](topic:concepts-core-context-compression).

<!-- topic id="concepts-memory" block="capabilities" title="Manage memory" group="Everyday tasks" keywords="View and update an agent's long-term memory,Save a preference,Correct an outdated memory" -->

## Save a preference

In a thread, say “Remember to use YYYY-MM-DD for dates in exported spreadsheets.” After the agent confirms, open **Settings → Memory Fragments** in Desktop, Android or Cloud and check what was saved. The agent needs permission to use [memory management](topic:tools-memory-manager).

Keep one preference per memory. Put one-off instructions in the conversation. Keep original files and full reference material in a [workspace](topic:concepts-workspaces) or knowledge base. Store only short reminders for future work in memory. Keep passwords and API keys in credential settings.

## Correct an outdated memory

1. In **Memory Fragments**, select the agent, find the item and edit or delete it. If you also want the current conversation to follow the new preference, say so in the thread.
2. Try a small task in a new thread. Relevant memory is added to the initial instructions when the thread is created. Those instructions stay fixed afterward.
3. In an older thread, ask the agent to look up its latest memory. A lookup adds information to the conversation and leaves its original instructions in place.

<!-- topic id="concepts-prompt-and-skills" block="capabilities" title="Prompts and skills" group="Everyday tasks" keywords="Adjust how an agent responds and works,Add standing instructions,Set up a procedure you use often" -->

## Add standing instructions

1. Open the agent settings and find its additional prompt or system prompt. If the field is locked, ask the administrator responsible for that preset to check it.
2. Write rules you can verify. For example, “Report each finding with a file name and line number. If a source is missing, name it.” Save, then try the same sample in a new thread.
3. To continue in the original thread, send the new instruction there. Its initial prompt stays as it was when the thread began.

## Set up a procedure you use often

Open **Settings → Skills** to check what's available. [Import a skill](topic:tools-skills) if needed and check that the agent can use it. For a first run, ask the agent to read the instructions and list the steps and required files before you decide whether to run any scripts.

A template pack changes general working rules for new threads. To adjust one agent's writing habits, edit its additional prompt. You can view and edit user preferences under [Memory Fragments](topic:concepts-memory).

<!-- topic id="concepts-companion" block="capabilities" title="Companion System" group="Everyday tasks" keywords="Companion System,Enable and operate,Desktop" -->

A companion package is a ZIP holding a manifest and a sprite sheet; at runtime the row played depends on the session state. A companion is only a visual shell: it takes no part in execution and does not affect scheduling, so deleting one changes no functionality.

wunder Desktop, wunder Android, and wunder Cloud all use companion packages. Desktop (Windows) and Android show the selected companion as a **system-level floating companion**; the Cloud shows an in-page overlay, and the Admin maintains the global library.

## Enable and operate

### Desktop

1. Open **Settings → Companion** (you can also reach the companion library from an agent's avatar dialog).
2. Turn on **Companion avatar** and click a companion card or **Use** in the library. The default size is `0.5`; drag the **Size** slider between `0.1` and `1.6` in steps of `0.1`.
3. Keep **Message hints** on if you want speech bubbles.
4. To import a custom package, click **Import** and choose a `.zip`; to remove one, click the trash button on its card. Changes save immediately; **Refresh** rereads the local library.

The floating window exists only on Windows: left-click plays the waving animation once and shows a name bubble; dragging moves the pet and saves the position on release; the right-click menu has **Open session** and **Hide**. Hiding turns the master switch off, so re-enable it under **Settings → Companion**. Desktop on Linux has no equivalent floating window.

### Android

1. Open **Settings → Auxiliary → Companion**.
2. Grant access first: tap **Overlay permission → Grant** (turning on **Enable companion** also jumps to the system page automatically), then allow "display over other apps". On returning, the permission status refreshes to **Granted** automatically.
3. Turn on **Enable companion**. If no companion is selected, the first library entry is used automatically. Pick another under **Companion**, choose a size preset under **Size** (Mini 0.5 / Small 0.75 / Standard 1 / Large 1.25 / Extra large 1.6), and toggle **Bubble hints** as needed.
4. Interactions: tap the companion to open wunder and play the waving animation; drag to move it and save the position; long-press to hide. After hiding, reopen **Enable companion** on this page.

The Android companion is a `TYPE_APPLICATION_OVERLAY` window driven by a process-scoped thread: while the app is in the background the animation still follows the thread state; if the system reclaims the app process the overlay disappears and returns when the app is opened again. On first launch, the app releases its bundled companion packages into the local library, so they are immediately selectable in settings.

It bundles 10 sample companions, including toucan, orange-mushroom, mini-green-snail, rune-snail, dino-prince, little-snowman, cute-snake, and green-lizard; see the library list for the current set. The Cloud and the Admin ship none; an administrator uploads global companions.

### Cloud

1. Open **Settings → Companion**; these switches, visibility, size, and message hints live in the browser, so clearing browser data resets them.
2. Bind a dynamic companion to an agent under **Agent → Avatar**; whether a companion is shown is decided by that avatar binding. Global companions are read-only and maintained by an administrator in the Admin.
3. A private package is imported into the current browser's local library only and is never uploaded. The local library supports import, export, delete, and use. Global companions uploaded by an administrator are visible to all users.

The in-page companion follows chat state; its dragged position is stored in the browser and clamped to the viewport.

## Package and sprite-sheet specification

### Package structure

- The ZIP must contain `pet.json` at its root and the sprite sheet named by the manifest.
- `pet.json` fields:

```json
{
  "id": "my-companion",
  "displayName": "My companion",
  "description": "Optional description",
  "spritesheetPath": "spritesheet.png"
}
```

`displayName` also accepts the legacy alias `name`. `id` is normalized to lowercase letters, digits, `-`, and `_`; the display name is capped at 80 characters and the description at 240 characters; importing the same id again replaces the previous package. `spritesheetPath` must be a relative path inside the ZIP, with no absolute path or `..`.

- Size limits: the whole ZIP is at most 24 MB, and a single sprite sheet at most 18 MB. Import guards against path traversal inside the archive.
- Image types are recognized by extension; PNG, WebP, GIF, and JPEG are the common choices.

### Sprite sheet

- Every frame is a fixed **192 × 208** pixels; frames of the same state line up horizontally in one row, and **one state occupies one row**. Image width and height must be integer multiples of 192×208.
- Rows and states (0–8):

| Row | State | Suggested frames / cycle | Row | State | Suggested frames / cycle |
| --- | --- | --- | --- | --- | --- |
| 0 | idle | 6 / 1100 ms | 5 | failed | 8 / 1220 ms |
| 1 | running-right | 8 / 1060 ms | 6 | waiting | 6 / 1010 ms |
| 2 | running-left | 8 / 1060 ms | 7 | running | 6 / 820 ms |
| 3 | waving | 4 / 700 ms | 8 | review | 6 / 1030 ms |
| 4 | jumping | 5 / 840 ms | | | |

- Running rows play while dragging: right plays running-right and left plays running-left.
- Runtime state maps to animation: running → running (row 7); pending/waiting for input on Desktop and Android → review (row 8), while pending on the Cloud → waiting (row 6); freshly completed → jumping (row 4), then settles to waiting (row 6) after a click, drag acknowledgement, or state change; failed → failed (row 5, held about 6 seconds on Desktop and Android before idle); stopped → waiting (Desktop and Android) or idle (Cloud); everything else falls back to idle (row 0). Clicking plays waving (row 3) once.
- A package may declare fewer rows or frames; out-of-range rows or frames degrade within the available range and never crash.

## Scale, position, and hints

| Item | Rule |
| --- | --- |
| Desktop settings slider | `0.1–1.6`, step `0.1`, default `0.5`; the floating window clamps rendering to `0.1–1.8` |
| Android size presets | 0.5 / 0.75 / 1 / 1.25 / 1.6, default 0.5; the overlay clamps scale to `0.1–1.6` |
| Cloud settings slider | `0.5–1.6`, step `0.1` |
| Position | Drag results are saved; clamped to the screen or viewport work area with margins kept (Desktop margin 8 px) |

The Desktop stores the selected companion, the show switch, scale, message hints, and positions in a local `companion.overlay.json`; Android reuses the same companion store and stores settings and positions locally. The Cloud stores them in the browser, so clearing browser data resets position and preferences.

Bubble text strips images and Markdown punctuation, keeps link labels, and truncates to about 96 characters. On Desktop and Android, completion/failure hints bubble for about 3.2 seconds; clicking shows the name bubble for about 1.8 seconds.

## Permissions and storage

- The user side exposes only four read-only GET endpoints: global list, one companion's detail, its sprite sheet, and its exported package (`/wunder/companions/global*`).
- Global companion management sits on the administrator side (`/wunder/admin/companions*`): list, import, update/delete, sprite sheet, export package. The import request-body limit matches the ZIP limit, both 24 MB. The Admin is the only path for uploading global companions.
- The Desktop may add and delete companions in its local library directly; Android settings only select from the local library and offer no import/delete entry; Cloud private imports stay in the current browser and are not uploaded.
- Companion files live in a fixed companion directory (`config/data/companions/global` by default, overridable through `WUNDER_COMPANIONS_ROOT`); embedded forms such as the Desktop, Android, and CLI pin this directory to their own data directory.

## Verify and troubleshoot

- **Companion not visible**: check that the master switch is on and a companion is selected. On Android check that **Overlay permission** is **Granted** and that the system allows wunder to display over other apps; after granting, it appears within about 1 second without restarting. On Desktop confirm the system is Windows; Linux has no desktop floating window. On the Cloud confirm a dynamic companion is bound under **Agent → Avatar**.
- **Cannot find it after hiding**: on Desktop turn **Companion avatar** back on under **Settings → Companion**; on Android turn **Enable companion** back on under **Settings → Auxiliary → Companion**; on the Cloud enable **Show current companion** or the master switch.
- **Wrong animation or only one frame**: check that the sheet dimensions are integer multiples of 192×208 and each state is in its row; missing rows/frames degrade. Running, pending, done, and failed use different rows, and failure falls back after about 6 seconds.
- **Wrong size or position**: Desktop allows 0.1–1.6, Cloud 0.5–1.6, and Android offers fixed presets; out-of-screen positions are clamped back. Clearing browser data or switching browsers on the Cloud loses position and preferences.
- **Import fails**: check that `pet.json` is at the ZIP root, `spritesheetPath` points to a relative path without `..`, the ZIP is at most 24 MB and the sprite sheet at most 18 MB, and `id` and display name are non-empty.
- **No bubbles**: turn on **Message hints** / **Bubble hints**; bubbles appear only on completion or failure and strip Markdown and images, truncating to about 96 characters.
- **Android companion disappears in the background**: if the system reclaims the app process, the overlay disappears; reopening the app restores it. Simply going to the home screen while the process stays alive keeps it over other apps.

## Limits

- A companion is not another kind of agent; it is only a visual shell. On Desktop and Android the floating companion follows the globally selected companion and is decoupled from the agent list; on the Cloud it follows the **Agent → Avatar** binding.
- Companion animation does not affect task execution: the runtime state drives the animation, not the other way around.
- The system-level Desktop overlay is a Windows implementation; Linux has no equivalent floating window.
- The Android overlay requires system overlay permission and a live app process; if the process is reclaimed, reopen the app.
- Users cannot upload a companion to the server from the Cloud; global companions are uploaded only by an administrator through the Admin, and private imports stay in the local browser.
- Desktop and Android bundle sample companion packages; the Cloud and the Admin's global library ship none, so an empty list there is normal until an administrator uploads one.

<!-- topic id="concepts-goal-mode" block="capabilities" title="Persistent goals" group="Automation" keywords="Keep working toward one goal,Describe when to stop,Pause, resume and verify the result" -->

## Describe when to stop

1. Open the thread where the work belongs. Use the goal bar on Desktop, Android or Cloud. Where slash commands are available, use `/goal`. In the CLI, try `/goal Review three sample copies, write a change list, and leave the originals intact`.
2. State the deliverable, what the agent can touch and what counts as done. Check the current goal before replacing ongoing work.
3. Watch progress, remaining rounds and the status in the goal bar. Send extra instructions in the original thread. Your messages take priority over the next automatic continuation.

## Pause, resume and verify the result

| Status | Action |
| --- | --- |
| Active | The app may start another round when the thread is idle and has rounds left |
| Paused | Check existing output, then select Resume or use `/goal resume` when ready |
| Blocked | Read the reason and resolve it, such as a missing permission or file, before resuming |
| Completed | Verify the files and completion criteria. Create a separate goal for new work |

After restarting the process, go back to the original thread and resume even if the goal appears active. Automatic continuation stops when the round budget is used up. Clearing a goal preserves thread history and files already written.

Use [scheduled tasks](topic:concepts-core-scheduled-tasks) for repeated runs. See [goal actions](topic:tools-goal) for commands and advanced behavior.

<!-- topic id="concepts-core-scheduled-tasks" block="capabilities" title="Scheduled Tasks" group="Automation" keywords="Scheduled Tasks,Where to configure,Create a task (Desktop / Android)" -->

A scheduled task starts a new execution turn in its bound thread at a specified time, after a delay, or on a recurring schedule. Definitions are persisted in storage and a background loop claims them when due, independent of which session or page you are viewing. Every run is recorded, so you can answer "did it run, did it succeed, and when is the next run?" Restarting the process or switching pages does not lose tasks.

It does not occupy the current thread's turn, which makes it suitable for periodic summaries, reminders, and timed checks. Do **not** use it to poll a background command or wait for a subagent — those wake the thread automatically when they finish. Use scheduled tasks when the user explicitly asks for a timed reminder or recurring execution. Natural-language phrasing and tool parameters are covered in [Scheduled Tasks tool](topic:tools-schedule-task).

## Where to configure

| Surface | Entry | Notes |
| --- | --- | --- |
| Desktop | Settings → Scheduled tasks | Calls the local scheduler in-process; creates one-off, fixed-interval, and cron jobs |
| Cloud | Settings → Scheduled tasks | Server-side scheduling; the GUI creates one-off and repeating-interval jobs, while cron can be created through the tool or API |
| Android | Settings → Auxiliary → Scheduled tasks | Local scheduling with all three kinds; while the app is in the background, the system JobScheduler wakes it periodically |
| Tool | Ask the agent to use `定时任务` (alias `schedule_task`) | Shares the API handler; can run on the bound thread or in an isolated thread |
| API | `/wunder/cron/*`, 12 endpoints | User-facing, isolated by user ownership |
| CLI | None | The local engine explicitly disables the scheduler at startup, and there is no related slash command |
| Admin | No user-level task page | Exists only as a template configuration under preset agents |

Configure scheduling on Desktop, Cloud, Android, or the Server side; the Admin does not manage individual users' tasks.

## Create a task (Desktop / Android)

1. Open the **Scheduled tasks** page listed above and click **+** (New task).
2. Choose a **workspace**: the task runs in that workspace, and selection is required.
3. Enter the **execution message**: what the agent receives when the task fires. Desktop and Android also let you set an optional **task name**; when left blank, the first 40 characters of the message are used. Android's create form defaults a one-off task to five minutes from now.
4. Pick the **trigger type**:
   - **One-off**: enter `YYYY-MM-DD HH:MM` in local time.
   - **Fixed interval**: enter a positive integer and choose seconds / minutes / hours / days; the total interval must be between 1 second and 1 day.
   - **Cron expression**: enter a 5–7 field expression and an optional named timezone (for example `Asia/Shanghai`); leaving the timezone blank uses the local timezone.
5. Turn **Enabled** and **Delete after run** on or off as needed. Delete after run removes the job after one successful run; a one-off job is always auto-disabled after it runs, deletion or not.
6. Click **Save**. The list refreshes immediately and shows the task, its schedule summary, and the next run time.

> Jobs created in the GUI always run on the bound thread (`main`). To run on an isolated thread and post the result turn back to the bound thread, have the agent create the job with the tool or call the API with `session` set to `isolated`.

## Create a task (Cloud)

1. Open **Settings → Scheduled tasks** and click **New task**.
2. Choose a **workspace**, enter the trigger message, and pick the send time.
3. Choose **One-off** or **Repeat**. For a repeating task, enter a positive integer "every N minutes / hours / days"; the converted interval must not exceed 1 day (the smallest unit is minutes).
4. Submit; the task is enabled immediately. Select a task in the left list to **Run now**, toggle it, or delete it. The right side shows the schedule, trigger message, next run, and run history. The task list loads in pages of 200.

The Cloud GUI creates only one-off and fixed-interval jobs. Use the conversation tool or the `/wunder/cron/*` API for cron expressions or isolated execution.

## Create through conversation

Tell the agent what to do and when, for example:

- "Every day at 9am, summarize yesterday's error logs and post the result back to this thread."
- "Check whether the build succeeded in 3 minutes."
- "Every Monday at 10:30, generate last week's report in an isolated thread and bring the result back."

The agent calls the `定时任务` tool and receives a task ID, bound thread, schedule, and next run time. Do not pass a task ID when creating; use the returned ID for later updates, lookups, enable/disable, deletion, and immediate runs. Natural language accepts "every 5 minutes", "daily at 9am", "weekdays at 6pm", "in 30 minutes", and cron expressions; when both natural language and a structured schedule are given, the structured schedule wins. If the input cannot be parsed, the error lists accepted formats.

## Manage and verify

### What the task page does

- **List and switch**: each row shows the name, schedule summary, next run, and an enable switch. Turning the switch off stops triggers while keeping configuration and history.
- **Expand details**: shows the bound workspace, last status, trigger message, and last error. Tap a row on Android; select a task on Desktop to use the right-hand detail pane.
- **Edit**: change name, message, schedule, workspace, enabled state, or delete-after-run.
- **Run now**: triggers asynchronously. A `queued` response only means accepted, not finished; do not poll it in a loop inside a turn. Check run history after it settles.
- **Run history**: the most recent records (up to 200 on Desktop and Android, 100 on Cloud), showing status (success / running / failed / skipped), trigger (schedule / manual), creation time, duration, and the summary and error (Android truncates each of summary and error to 160 characters).
- **Delete**: removes the task and its existing run records, with a confirmation.

### Confirm that a task actually ran

1. Check that the **next run** on the task row advances. A one-off task should show as disabled after it runs (or disappear if delete-after-run is on).
2. Open **Run history** and confirm a new record with status success or failed; failed records carry the error reason.
3. Check the bound thread for the result:
   - In **main** mode, the result appears in the bound thread like a turn started by an interjection.
   - In **isolated** mode, a child thread labeled "定时任务执行" is created and archived after the run; its result is posted back to the bound thread as a completed turn, not fed back as a new user instruction. The original process stays in the child thread log.
4. If the bound thread has been archived or deleted, or its agent no longer matches, the task fails explicitly and records the reason rather than substituting another thread.

### Android background behavior

Android hands due tasks to the system JobScheduler: on app launch, device boot, or package update it registers a persisted periodic job about every **15 minutes**. When it fires, a headless `:background` process starts the engine, claims and runs due jobs for at most **300 seconds**, then exits. Unfinished jobs keep their lease for a later wake, and the separate process leaves the UI engine's state untouched.

So on Android:

- JobScheduler is not an exact alarm; Doze, battery optimization, and vendor background policies can delay it. For timelier runs, allow background activity under **Settings → Permission management → Battery optimization**.
- If the user force-stops the app in system settings, JobScheduler will not wake it; reopening the app re-registers the job.
- A background wake opens no UI; the result is written to the bound thread (Android GUI-created tasks are bound to the main thread). Reopen the app and check the thread and run history. See [Android interface](topic:forms-android-ui).

## Schedule specification

`kind` is one of `at`, `every`, or `cron`.

| Kind | Semantics | Input | Bounds |
| --- | --- | --- | --- |
| `at` | One-off point in time | RFC3339 timestamp; GUI input uses local time | Must be in the future, at most 365 days ahead; auto-disabled after running (disabled with a reason on failure) |
| `every` | Fixed interval | `every_s` (GUI) or `every_ms` (API/tool), with an optional anchor time | 1,000 ms ≤ interval ≤ 86,400,000 ms (24 hours) |
| `cron` | Recurring expression | 5–7 field expression plus an optional timezone | Fields accept only digits and `* / - , ?`; the timezone is parsed as a named timezone, defaulting to the local timezone |

- Task names are at most **128** characters; trigger messages at most **16,384** characters.
- For one-off jobs, `delete_after_run` defaults to `true` when created through the tool, API, or Cloud (the job deletes itself after success). On Desktop and Android create forms, the **Delete after run** switch defaults to off and must be turned on manually. Even when not deleted, a one-off job is auto-disabled after it runs.
- A recurring job runs at most one instance at a time. If one run takes longer than the interval, missed intervals are skipped or collapsed and the next run is pushed forward from now; missed firings are not replayed.
- A job binds to the thread where it was created; switching pages, opening other threads, or working in another thread does not change the binding.

`session` has two values:

| Value | Behavior |
| --- | --- |
| `main` (default) | Interrupts the bound thread and runs there like a user interjection; queued user messages are not removed |
| `isolated` | Creates a child thread for each run (labeled "定时任务执行" and archived after running), then posts the completed result turn back to the bound thread |

## Execution guarantees

In multi-instance deployments a **lease** prevents duplicate execution: when a task is claimed, the runner's identity, a run token, and a lease expiry are written, and the lease is renewed by heartbeat while the run lasts; if the process crashes, the lease expires and another instance can claim the task. Each record also carries a dedupe key and a consecutive-failure count, and writes down why it was disabled.

Default scheduling parameters:

| Parameter | Default |
| --- | --- |
| Max concurrent runs | 1 |
| Poll interval | 1000 ms |
| Max idle sleep | 5000 ms |
| Idle retry | 2000 ms |
| Max busy wait | 120 seconds |
| Lease lifetime / heartbeat | 300 seconds / 60 seconds |
| Consecutive-failure auto-disable threshold | 5 |

After a failure, backoff steps up with the consecutive-failure count: **30 seconds → 60 seconds → 5 minutes → 15 minutes → 1 hour**, then stays at the last step. On reaching the failure limit the task is auto-disabled with a written reason; re-enabling resets the failure count.

With the master switch off (`cron.enabled=false`), writes are rejected: add and update are accepted only when the job is explicitly saved as disabled (`enabled=false`), while enable and run return a clear error. Status, list, single detail, run records, delete, and disable remain available for review and cleanup.

## Troubleshooting

- **Did not run at the scheduled time**: check that the task is enabled, its next run, last status, and last error; verify the bound thread is not archived or deleted and the agent still matches; finally check the scheduler master switch.
- **Android runs noticeably late or not at all**: JobScheduler may defer under Doze, power saving, or vendor policies; exempt the app from battery optimization. If the app was force-stopped, reopen it to re-register the job. One background wake runs for at most 300 seconds, so long work may span multiple wakes.
- **Run now only returns accepted**: this is an asynchronous trigger; `queued` only means accepted. End your reply and inspect run history on the task page rather than polling in the same turn.
- **Save fails**: check that a workspace is selected, the fixed interval is between 1 second and 1 day, the cron expression is non-empty with 5–7 fields, and a one-off time is in the future. Android shows the concrete error in the form, and Desktop reports it in the status message.
- **Task auto-disabled after repeated failures**: run history has the failure reason; fix the workspace, model, or approval issue and re-enable to reset the count.
- **Run is stuck on approval**: scheduled runs inherit the owning user's and agent's approval mode and do not become fully automatic just because they were scheduled. Handle the pending approval in the bound thread or change the approval mode.
- **Time is off by hours**: give cron an explicit timezone. Natural language and GUI input parse in local time; for cross-timezone jobs, specify a timezone or an RFC3339 absolute timestamp.
- **Result not found**: a main-mode result is in the bound thread; an isolated-mode result turn returns to the bound thread and the original process is in the child thread. Make sure you are in the right workspace and thread.
- **No scheduled tasks in the CLI**: by design; the local engine disables the scheduler. Use Desktop, Android, or Cloud instead.

<!-- topic id="concepts-core-subagent" block="capabilities" title="Subagents" group="Automation" keywords="Subagents,Configure the default model and concurrency,Spawn from a conversation" -->

A parent thread hands a self-contained subtask to a temporary executor; the child runs on its own and reports the result back to the parent. A subagent is not a new long-lived conversation: use [Thread Control](topic:tools-thread-control) to create, switch, or archive ordinary task threads.

Subagents fit work that needs several research, implementation, or verification steps and would flood the main thread's context. Single commands, file lookups, and decisions that need the user stay in the main thread. For example requests and the full action reference, see [Subagent Control](topic:tools-subagent-control).

## Configure the default model and concurrency

- To set the default subagent model, open **Settings → Models** on the Desktop or Android, edit a chat model, and turn on **Default subagent model** in the **Subagents** group. This is a single global seat: marking another model clears the previous mark.
- **Max subagents** in the same group caps how many subagents one thread may run at the same time. The range is **1–64**, default **4**.
- When no model is marked as the default subagent model, the global default chat model is used (falling back to the current model only if that is invalid). When `model` is passed explicitly, it must be a configured chat model, and the concurrency cap comes from that model's own settings. Non-chat models (embeddings, speech, image, video, and so on) have no such capability group.
- Tool availability follows the agent's tool configuration: wunder Desktop enables **Subagent Control** by default; on Android enable it under **Settings → Agent**; on the Cloud an administrator configures it in preset agents or agent tools. Tool changes apply only to new threads.

## Spawn from a conversation

1. Describe the goal, necessary context, constraints, and expected deliverable in the input box, for example: "Split this into three parallel pieces — check the input format, organize the sources, and validate the output fields — then merge everything into one report."
2. The model calls **Subagent Control** with `spawn`. By default `run_in_background=true`: the call returns accepted with the child `session_id` and `run_id` immediately, and the parent keeps working or ends its turn.
3. Several independent subtasks can be spawned in one message; each runs and reports independently. Use `session_name` to give a child a readable name (the default is the first line of the task).
4. A child cannot see the parent thread, so the task brief must stand on its own. When the child needs current-conversation background, pass `context_summary` (up to 16,384 characters) or `fork_turns` (the most recent 0–16 turns, default 0).
5. Use `run_in_background=false` only when this turn's next step needs the result synchronously. During `wait`, polling defaults to about every 1 second (adjustable from 0.2 to 5 seconds), and a timeout returns an unfinished status.

## Reporting and verification

- When a child finishes, its final reply is handed back to the parent as a report. A running child may also call `report` to send an interim report to its direct parent; only a temporary child agent can call `report`.
- When a background child finishes, the runtime automatically wakes the parent and injects the result as a hidden observation: if the parent is running it enters the next model round of the current turn; if idle it wakes a new round. It adds no user bubble, and the parent model summarizes the conclusion, evidence, and artifact paths for the user. A result already collected by `wait` suppresses duplicate wake-ups.
- "Accepted" means the task was dispatched, not finished. Do not poll in a loop or create a scheduled task to wait; end the turn and let the auto-wake arrive.
- For details, use `status` for a snapshot, `list` for children under a parent (default 50, up to 200), and `history` for one child's history. Very large history returns a result handle; read it in chunks or fetch history by child id.
- Use `send` to add guidance to a running child; `interrupt` to request cancellation (the session stays usable); `close` to close the session (optionally cascading to descendants); `resume` to make a closed child active again.

## Counts and statistics in the UI

![Desktop subagent panel: the entry count sits beside the title, and each row shows status, latest report, duration, credits used, and context used](art/guide-concept-subagent-stats.png)
*Subagent panel: the count beside the title is the number of subagent entries loaded for the current thread, including completed tasks; the three numbers under each row are duration, credits used, and context used.*

- **What the count means**: the number in the panel is the subagent entry count from the thread log (completed entries included), not the number currently running, not model rounds, and not credits. On wunder Desktop's wide composer, the robot button shows the **running count** while any subagent is running and the **total entry count** once all settle; values above 9 show `9+`. The Cloud robot entry likewise shows the running count while active and the total otherwise. On narrow Desktop windows and Android, the total is shown directly beside the **Subagents** title in the model sheet.
- **Panel details**: the Desktop wide hover panel lists child threads in creation order (newest first) and loads more as you scroll. The Cloud panel header shows loaded entries (with `+` when more remain) and separately shows "N running". Desktop narrow and Android cap the list at 2 rows and close it with "N more not shown" while the count stays the true total. Running tasks sort first, and the stop key appears only for terminable running tasks.
- **Stat row**: duration, credits used, and context used. A running duration grows live from its start time; a finished one prefers its own run record duration. Context shows a percentage when the window size is known, otherwise the token count; missing data shows `--`.
- **Opening details**: on Desktop and Cloud, click an entry for the child detail view. Android currently shows summaries in the sheet only; have the model call `history` for the full content.
- **History retention**: finished entries stay in the parent thread for review. `cleanup=keep` is the default; `cleanup=delete` cleans the runtime state and closes the child while history remains viewable. `close` only closes the session and does not delete history.

## Control actions

The `子智能体控制` (Subagent Control) executor accepts 11 actions. The tool schema advertised to models lists 10 of them; `batch_spawn` is still accepted for compatibility but is no longer advertised — for batches, issue several `spawn` calls in one message.

| Action | Purpose |
| --- | --- |
| `spawn` | Spawn one subagent; `task` is required |
| `batch_spawn` | Spawn multiple tasks at once, up to 64 (compatibility kept) |
| `wait` | Wait for a completion condition or timeout; `wait_mode` is `all` / `any` / `first_success` |
| `status` | Read a target's current snapshot without waiting |
| `list` | List child threads under a parent |
| `history` | Read a child's message history, optionally with `include_tools` |
| `send` | Add instructions or guidance to a child |
| `report` | Report from a child to its direct parent |
| `interrupt` | Request cancellation of a running task |
| `close` | Close a child session, optionally cascading to descendants |
| `resume` | Make a session active again; with a message it also sends instructions |

Parent–child round references are encoded as `user_round` + `model_round`; a child executor's rounds hang under that pair of parent round references. The child session's user message is hidden and it starts with an auto-wake.

## Limits

- Concurrency is counted per parent thread: `queued`, `running`, and `waiting` children all occupy a slot. Spawns above the cap are rejected without leaving an empty session. A task tree may nest at most 32 levels, and one action may select at most 200 targets.
- Actions targeting children must stay within the current task tree; the root thread is never a valid child target. Single-target actions look up by exact id first, then fall back to a unique similar name under the same parent; if still ambiguous they error with the exact ids.
- The only collaborative form is the **subagent**. Swarm orchestration (swarm tools, hives, orchestration mode, team runs, swarm packs) has been removed from the engine and protocol layer; it is not waiting to be implemented, nor hidden behind a switch. Swarm leftovers remain in TUI prompts, front-end i18n labels, and compatibility shims, and the empty directories have been deleted; those leftovers do not mean the capability exists.

## Troubleshooting

- **Spawn rejected**: first check whether the parent already has active children at the limit; wait for earlier ones to finish or close, or raise **Max subagents** on the model. An explicit `model` must be a configured chat model; omit it to use the default subagent model or global default. Also check the 32-level nesting limit and 200-target batch limit.
- **Only "accepted", no result yet**: this is normal for background dispatch. Check the entry status in the UI or call `status` / `list`; do not poll or re-spawn the same task. If the parent session is closed, archived, or auto-wake is cancelled, the result is not delivered — keep the parent active first.
- **The count looks wrong**: the heading includes completed entries; the composer entry shows running count while active, not the total; Android and narrow Desktop show only the first 2 rows plus "N more not shown". The concurrency cap is a slot limit, not the panel count.
- **A child failed**: the failure reason appears with the terminal state on the card and in status. Common causes are a run timeout, the tool-failure guard, no progress, or exhausted rounds. Narrow the task and add background before spawning again; do not repeatedly send the same instructions to a failed child.
- **Target missing or names collide**: use the exact `session_id` / `run_id` returned by spawn or list rather than a fuzzy name; child-only actions cannot target the root thread, and cross-root operations are rejected.
- **Cannot message itself**: a child can only `report` to its direct parent, never send to itself; `report` also requires the parent session to remain active.
- **Tool unavailable**: enable **Subagent Control** under **Settings → Agent** or in the admin tool configuration, then start a **new thread**. Existing threads have frozen system prompts and tool lists and do not change immediately.

<!-- topic id="concepts-core-multithreading" block="capabilities" title="Multithreading" group="Automation" keywords="Multithreading,Concurrency controls,Defaults" -->

A single user can hold several task threads at the same time. Scheduling, locking, and live status are isolated per thread, so threads do not block one another.

## Concurrency controls

- **Queueing**: On Desktop, messages sent while a round is running wait above the composer and are sent automatically when the current round finishes. Cloud queues requests per session by default and runs them in order.
- **Session lock**: A thread runs one round at a time. The lock times out after 120 seconds and is renewed by a 5-second heartbeat; if the holder exits abnormally, the timeout releases it.
- **Tool parallelism**: Read-only tools may run in parallel, up to 4 at a time. Write and execution tools take an exclusive lock and run serially.
- **Hard limits**: Round cap, active-session cap, daily quota, and repeated-failure circuit breaking jointly bound concurrency and resource use.

## Defaults

| Item | Value |
| --- | --- |
| Session lock timeout | 120 seconds (5-second heartbeat renewal) |
| Tool parallelism | At most 4 |
| Model-round cap | 1000 rounds by default for non-admin users |
| Active-session cap | 300 for non-admin users |

Queueing, idempotency, and round counting are covered in [Sessions and Rounds](topic:concepts-sessions-and-rounds); loop guards are in [Agent Loop](topic:concepts-core-agent-loop).

## Boundaries

- When Cloud disables its session queue, a message sent during a running round returns "user busy" immediately and does not enter the queue bar; the server warns about this at startup. This is a configuration trade-off, not a failure. Desktop is not affected by that switch.
- Blocking quotas and bounded queues are hard limits: once full they return busy immediately instead of waiting.
- Session locks are per thread, so different threads never compete for the same lock; tools inside one thread may still serialize when an exclusive lock is required.

<!-- topic id="concepts-core-channels" block="capabilities" title="Channels" group="Automation" keywords="Channels,Support,Binding resolution" -->

A channel does two things: it parses messages from an external platform into a unified inbound shape, and it posts unified outbound replies back to that platform. Execution stays in the engine; channels do not copy business logic, keep their own store, or change thread semantics. One task thread can receive a message from Cloud, continue in Feishu, and finish in Desktop.

Forms (Desktop, Android, Cloud, CLI, Server) describe how the product runs and connects. Channels (Feishu, QQ, WeChat, and others) are external platforms. They are different layers.

## Support

- **Feishu `feishu`**: long connection plus webhook, fully implemented, with a dedicated webhook endpoint.
- **QQ Bot `qqbot`**: long connection plus webhook, fully implemented, with a dedicated webhook endpoint.
- **WeChat iLink `weixin`**: long connection (iLink long polling), fully implemented.
- **XMPP `xmpp`**: long connection plus webhook, disabled by default. While disabled it is only a placeholder and both send and receive return a "not enabled" message; it becomes a real implementation only after explicit enabling.
- **WeCom `wechat`**: webhook only, partial implementation (send, receive, and signature check), no long connection.
- **Official Account `wechat_mp`**: webhook only, partial implementation, no long connection.
- **WhatsApp Cloud `whatsapp_cloud`**: webhook only, partial implementation, no long connection.

Only four channels use a long connection: Feishu, QQ Bot, XMPP, and WeChat `weixin`. WeCom, the Official Account, and WhatsApp Cloud are pure webhook callbacks.

These platforms have no adapter: Telegram, Discord, Slack, LINE, and DingTalk. They exist only as generic webhook directory entries through the generic endpoint and generic parser. There is no platform-specific signature check, rich-text mapping, attachment download, or proactive push. They can exchange text through generic webhooks, but they are not "supported channels" in the adapter sense.

## Binding resolution

Inbound messages are matched against bindings by specificity, taking the single best match; ties fall back to priority. The dimensions are peer ID (exact match, wildcard supported), peer kind (direct-message kinds are treated as the same group), account ID (empty means wildcard), and channel (empty means wildcard).

The winning binding provides the target agent and tool overrides, which then decide the workspace. An empty workspace, or the aliases `default` and `__default__`, resolve to the user's default agent workspace. In the Server form, workspaces are flattened to one cloud directory per user, so files from different channels land in the same place.

## Inbound, outbound, and rate limits

Inbound uses a bounded queue: capacity 512, concurrency 8, enqueue timeout 80 ms. A full queue or enqueue timeout is treated as backpressure and returns "queue busy" instead of piling up. The visible effect is a platform retry or a short delay, not silent message loss.

Outbound uses a persistent queue with exponential backoff: polling interval 500 ms, batch size 50, maximum 5 attempts, backoff base 2 seconds, cap 60 seconds.

Outbound delivery has a switch. When turned off, delivery makes one synchronous attempt at enqueue and no longer retries in the polling loop. When debugging "messages arrive but no reply", check this switch first: if it is off and the synchronous attempt fails, the message stays in the outbound queue for manual handling.

Rate limiting uses a per-account token bucket for QPS plus a concurrency cap; both at 0 means unlimited. A throttled request does not consume concurrency and returns to the outbound queue for backoff retry.

## Attachments and media

Inbound media is downloaded, transcoded, and written into the channel's workspace before reaching the engine. Platform-specific files have their own download paths and also land in the workspace; pending files are represented by placeholders and fetched on demand.

Outbound attachments are extracted from text, Markdown, or workspace paths, then uploaded. Channel clients usually cannot open internal file paths, so replies send upload links rather than raw path strings.

## Webhook endpoints and verification

The generic endpoint is `POST /wunder/channel/{provider}/webhook`; Feishu and QQ Bot also have dedicated endpoints `POST /wunder/channel/feishu/webhook` and `POST /wunder/channel/qqbot/webhook`.

Verification differs by platform: some use a configured verification token, some use content signatures, and WeCom also verifies signatures and decrypts encrypted messages. The generic webhook does not perform platform-specific verification, so platforms using the generic endpoint should restrict source access at the gateway or reverse proxy.

## Debugging order

1. **Connection state**: for long-connection channels, check whether the connection process is running; webhook-only channels have no online concept and only depend on callbacks arriving.
2. **Did the callback arrive**: check the platform's push logs and the channel runtime log.
3. **Was it routed**: check the binding match and account enable state; a binding routed to another agent can look like no response.
4. **Arrived but no reply**: check the outbound queue for stuck records, whether the delivery loop is off, and whether rate limiting was hit.
5. **XMPP**: confirm it is enabled; while disabled it is a placeholder and reports "not enabled".

## Boundaries

- Telegram, Discord, Slack, LINE, and DingTalk have no adapters and appear only as generic directory entries.
- WeCom and the Official Account have no long connection; the long-connection channels are Feishu, QQ Bot, XMPP, and `weixin`.
- XMPP is disabled by default and acts as a placeholder until enabled.
- Channels carry only the target agent and tool overrides; business logic stays in the engine and Admin.
- Core capabilities are the same across channels; differences are protocol expression (rich text, attachments, cards) and whether a long connection exists.
- The inbound queue is bounded: capacity 512 and 80 ms enqueue timeout; overflow uses backpressure so the platform can retry.
- Outbound failures are not dropped; they stay in a persistent queue with exponential backoff for up to 5 attempts.
- Desktop and CLI do not go through the channel layer: Desktop calls the engine natively, and CLI uses its own entry point.

The WeChat-specific setup and troubleshooting steps are on [WeChat iLink Channel](topic:capabilities-weixin-channel).

<!-- topic id="capabilities-weixin-channel" block="capabilities" title="WeChat iLink Channel" group="Integrations" keywords="WeChat iLink Channel,Choosing,Create an account" -->

`weixin` is its own channel; its parameters are not interchangeable with WeCom or the Official Account. Choose the channel by scenario first, then fill in the credentials and save as described below. Shared queueing, binding, and outbound rules are on [Channels](topic:concepts-core-channels).

## Choosing

| Scenario | Channel |
| --- | --- |
| WeCom app callback | `wechat` |
| WeChat Official Account callback | `wechat_mp` |
| iLink-protocol WeChat bot | `weixin` |

`weixin` long-polls for messages and must send the conversation context identifier with each reply. The bot token comes from a QR scan, and media travel through a CDN with separate encryption. `wechat` and `wechat_mp` use webhook callbacks and platform-native APIs.

## Create an account

![Android new channel account screen: channel type weixin, account name, enable switch, get QR code, API Base, Bot Token, Bot ID, User ID, and advanced JSON](art/guide-channel-weixin.png)
*New channel account: choose weixin as the channel type, set an account name, and turn on Enable. Tap Get QR code to scan, or enter the credentials manually below, then tap Save in the top right.*

QR onboarding:

1. In channel settings choose `weixin`, set an account name, and turn on Enable.
2. Tap Get QR code (labeled Scan to sign in on some screens), scan with WeChat, and confirm on the phone.
3. The bot token, bot ID, user ID, and endpoint are filled in automatically.
4. Tap Save to store the account. Without saving, long polling never starts.

QR codes expire. Refresh or request a new code when needed. On Android you can also enter the credentials manually instead of scanning.

## Settings

- **Required**: Bot Token and Bot ID, with the account enabled and long polling on.
- **Optional**: API Base (leave empty for the default), User ID, CDN address, bot type, allowed caller scope, polling and request timeouts, backoff after repeated failures, and routing tag.
- **Advanced JSON**: use when setting options not shown in the form; keep field names and values in valid JSON.

## Debugging

| Symptom | Check first |
| --- | --- |
| No messages arrive | Whether the account is enabled, long polling is on, the token and bot ID are valid, and the runtime session has not expired |
| Reply rejected for a missing conversation identifier | Whether the reply reuses the inbound message's conversation identifier and returns to the same conversation |
| Media missing | Whether media is enabled, the CDN address is reachable, the decryption key is correct, and the attachment is under the size limit |
| Session expires constantly | Usually a stale login: scan again for a new token and save |
| Settings changes have no effect | Whether Save was tapped, the account was re-enabled, and the long-connection process restarted |

## Relationship to other channels

`weixin` shares the same engine, tools, and permissions as other channels; a channel only handles message ingress and replies. Channel bindings and runtime logs are under Settings → Channels. Preset agent templates in Admin only reflect channel configuration and do not provide a separate message console.

<!-- topic id="capabilities-mcp-endpoint" block="capabilities" title="MCP Entry Points" group="Integrations" keywords="MCP Entry Points,Exposing the system (Sync Interface),Connecting external services" -->

wunder can expose a system MCP on demand and also act as an MCP client for external services. The two directions use different entry points and settings. Tool-level registration, packing, and routing rules are on [MCP](topic:tools-mcp).

Use the exposed system MCP when an external agent needs to maintain this system; connect an external MCP service when this system needs to call external database, export, or knowledge-retrieval services.

## Exposing the system (Sync Interface)

The system does not expose MCP by default. After an administrator enables Sync Interface under System → Sync Interface in Admin, the Server provides a Streamable HTTP system MCP at `/wunder/sync/mcp`:

1. Turn on Sync Interface in the upper-right corner of the page; the system generates a dedicated sync token.
2. Copy the connection configuration from the page, including the endpoint address and `Authorization: Bearer <token>`.
3. External agents maintain the whole system through this MCP: organizational structure, people, preset agents, tools, models, skills, knowledge bases, threads, and system settings.

After it is turned off, the endpoint returns 404. The sync token is independent of the system API key; if the token leaks, rotate it through `rotate_token` on `POST /wunder/admin/sync`. The connection address is derived from the current access address by default; behind a reverse proxy, set `public_base_url` on that API to specify the public address explicitly.

The tool surface has three parts: `system_overview` reads the current system state; `admin_api_list` searches admin endpoints; `admin_api_call` directly calls any `/wunder/admin/**` endpoint. There are also high-frequency specialized tools for organizations, people, preset agents, built-in tools, external MCP servers, system settings, skills, and knowledge bases.

To save agent context, lists return a compact set of fields by default; request tree structure, full fields, or tool parameter schemas explicitly when needed. `preset_agents_update` and `mcp_servers_update` merge by name by default, leaving omitted fields unchanged; only an explicit `mode=replace` overwrites everything. `builtin_tools_update` accepts only `enable` or `disable` for incremental changes.

## Connecting external services

1. Declare the service name, address, and transport (Streamable HTTP only) in the configuration.
2. Turn on the switch and confirm in Admin that the tool list can be fetched.
3. Grant the tools to the agents that need them.

External services usually provide database queries, exports, or knowledge retrieval. Tools register as `server@tool`, or collapse into one tool when the server is marked as packed; see [MCP](topic:tools-mcp) for details.

## Troubleshooting order

If the tool list cannot be fetched, check the address and transport first, then whether the service is enabled and whether the allow list blocks it. If the list arrives but the model cannot call a tool, check whether capability selection and model availability filters exclude that group. If the sync interface cannot connect, confirm that the page switch is on, that the client configuration carries the latest token, and that the reverse-proxy address is reachable.

<!-- topic id="capabilities-chat-ws" block="capabilities" title="Chat WebSocket" group="Integrations" keywords="Chat WebSocket,Handshake and start,Client messages" -->

`/wunder/chat/ws` is both an event channel and a control channel: starting a run, resuming after a disconnect, watching, cancelling, and returning approvals all happen on the same connection. Desktop and Cloud realtime sessions share it.

Use this interface when implementing a chat client or connecting to the realtime event stream; the Desktop and Cloud interfaces establish this connection themselves.

## Handshake and start

1. Create a session through the HTTP API and keep its session ID;
2. Connect to `/wunder/chat/ws`;
3. Send `connect` to complete the handshake;
4. Receive `ready`;
5. Send `start` to begin a run;
6. Consume `event` until the turn reaches its terminal state.

```json
{
  "kind": "connect",
  "request_id": "req_connect_01",
  "payload": { "protocol_version": "1.0", "client_name": "my-chat-ui" }
}
```

```json
{
  "kind": "start",
  "request_id": "req_start_01",
  "session_id": "sess_xxx",
  "payload": { "content": "Continue the weekly report from earlier", "stream": true }
}
```

## Client messages

| `kind` | Purpose |
| --- | --- |
| `connect` | Handshake and protocol negotiation |
| `start` | Start one run |
| `resume` | Replay events missed during a disconnect |
| `watch` | Observe a session's running state |
| `cancel` | Cancel the current run |
| `approval` | Return an approval decision |
| `ping` | Keepalive |

The server returns `ready`, `event`, `error`, and `pong`. `turn_terminal` marks the end state of a single turn, and clients can use it to stop waiting.

## Conventions

- `start` must include the session ID explicitly; the message body goes in `content`, not in the HTTP API's `question` field.
- `resume` replays events missed during a disconnect; `watch` only observes running state. They serve different purposes and cannot replace each other.
- An approval on this connection only handles approval items delivered through it.
- After a disconnect, reconnect to the same address and send `resume` or `watch` as appropriate. Desktop reconnects automatically; users do not need to intervene.

## Boundaries

- This connection does not create sessions; session creation goes through the HTTP API.
- Event delivery ends at the turn's terminal state or cancellation. The connection stays open while waiting for approval or human input, and the thread remains inside its run lifecycle.
- An approval decision belongs only to the connection or channel that delivered it; closing the connection does not transfer the approval.
- A reconnect does not replay the full history: `resume` only fills in events missed while disconnected. Read full history through the paged session query API.

<!-- topic id="concepts-architecture" block="capabilities" title="System Architecture" group="How it works" keywords="System Architecture,Forms and delivery,Request path" -->

Desktop, Android, Cloud, CLI, and Server share the same core and engine; they differ in access layer and runtime form. Execution happens inside sessions, and the interface reads paged display views with byte budgets.

![wunder layers: local and cloud forms share one engine, which depends on the core](art/wunder-architecture.png)
*Layers: local forms call the shared engine in-process; Cloud and Admin reuse the same engine through the Server; the engine depends on the core, and storage and runtime are provided in place by each form.*

## Forms and delivery

| Form | Delivery | Interface |
| --- | --- | --- |
| Desktop | Desktop app; the engine runs in the local process and is called directly in-process, without opening a local HTTP port | Native UI compiled into the app |
| Android | APK; the engine runs in the local process and is called in-process | Native UI reusing Desktop components |
| Cloud | Web app whose build artifacts are served read-only by a separate web service, not hosted by Server itself | Single-page app |
| CLI | Command-line program; when the terminal is unsuitable it degrades to one-shot execution instead of opening the full-screen UI | Terminal UI |
| Server | Server process that mounts Admin and a few static directories | Admin, with no build step |

## Request path

From submitting a message to persisting the final reply, the order is fixed:

1. The chat channel accepts the request and handles submit, resume, observe, cancel, and approval.
2. The session runtime decides whether to run now or queue; this is the only decision point between assignment and queuing.
3. A user round is allocated idempotently; user input is written to the session record only here.
4. The system prepares context, visible tools, and the system prompt; an existing thread's prompt stays frozen.
5. The main loop starts: each model call increments the model round.
6. Tool calls pass policy, approval, timeout, and budget checks before dispatch.
7. The final reply lands on the visible output item of the current model round; repeated refreshes do not append duplicate bubbles.
8. Realtime events are written to durable storage before subscribers are notified.

Session status queries and the runtime that actually executes a task are separate records. In-process wake signals only speed things up; multiple instances converge by polling. Hooks before and after tool execution are off by default and are not part of the default chain.

## Data and storage

Thread logs, sessions, workspaces, memory fragments, and other records are grouped by purpose, and the engine depends only on a unified storage interface. Without database configuration it uses SQLite; with configuration it can use PostgreSQL.

The database schema is filled in at startup: table creation is idempotent, new columns are detected and added at startup, and upgrades do not require versioned migration scripts.

## Bounded views

The interface reads bounded display views, not a complete history snapshot:

| View | Per page | Page cap | Response budget |
| --- | --- | --- | --- |
| Chat (one row per user round) | 12 | 20 | 128 KB |
| Thread trajectory (per entry) | 80 | 100 | 192 KB |
| Body chunks | 8 KB per chunk | — | Fetched on demand |

Writes generate projections and truncated previews; when a projection is not ready the system falls back to a bounded window over the source table. Background rebuilds use no more than 1% of idle cycles, and change pushes fetch 200 entries at a time. The accounting that tracks history usage and computes context-compression budgets is separate from the paging views.

## External interfaces

| Surface | Behavior |
| --- | --- |
| HTTP | Everything lives under the `/wunder/*` prefix, and errors come from one response format |
| WebSocket | Six channels: chat, core request, gateway, interlink tunnel, interlink remote observer, and world/LAN |
| Gateway | Handles access registration, targeted RPC, and presence broadcast; the only transport is `/wunder/gateway/ws` |
| Channels | Adapter registry; inbound uses a bounded queue, outbound uses a durable outbox with backoff retry |
| Interlink | A local node only makes outbound connections; one tunnel carries three planes; capabilities have four levels, and the default device capability set excludes the highest automatic-execution level |
| MCP | Enabling Sync Interface in Admin exposes `/wunder/sync/mcp` with a dedicated token; external MCP servers are registered in configuration |

## Runtime defaults

| Item | Default |
| --- | --- |
| Server listen address | `0.0.0.0:8000`, overridable by environment variable or configuration |
| Active session cap | 300, unlimited for administrators |
| Session lock | 120-second timeout, 5-second heartbeat |
| Model and tool timeout | 120 seconds each |
| Model-round cap | 1000 for non-administrators |

## Boundaries

- The Cloud page is served by a separate web service; Server hosts only Admin and a few static directories.
- Clients do not fetch full history; chat and trajectory use paged views, and long bodies are fetched in chunks.
- Desktop calls the engine natively in-process by default; the standalone compatibility bridge serves existing clients only.
- Swarm orchestration has been removed from the engine and scheduling surface; the only collaboration form is the subagent.

Related pages: [Sessions and Rounds](topic:concepts-sessions-and-rounds) and [Tool System](topic:concepts-tools).

<!-- topic id="concepts-core-agent-loop" block="capabilities" title="Agent Loop" group="How it works" keywords="Agent Loop,Main loop,Guards" -->

The engine calls the model repeatedly to advance a task. Each model call may carry a batch of tool calls, and the loop ends when it produces a deliverable result or hits a guard. Once the user states the goal, the loop advances the intermediate steps.

## Main loop

Each model round checks whether it should yield, whether the round cap is reached, and compresses context if needed; it then calls the model and receives text or a batch of tool calls. If there are tool calls, they run and their results return to history as observations before the next round. When the model returns no tool calls or a guard fires, the round completes and the loop exits.

Round counting follows [Sessions and Rounds](topic:concepts-sessions-and-rounds):

- One model round is one model call.
- One model round can contain several tool calls; tool calls do not count as separate rounds.
- Each model round maps to one visible output item in the UI; a tool batch appears as its own timeline entries.

## Guards

- **Model-round cap**: non-administrator accounts default to 1000 rounds and stop when exhausted.
- **Per-round tool budget**: up to 10,000 tool calls in one round; memory recall allows 2,000, and database-style queries allow 2,000, raised to 10,000 when truly needed. Calls beyond the budget are rejected.
- **Repeated-failure circuit breaker**: the loop stops when the same failure fingerprint repeats — 5 times for non-retryable errors, 2 for argument or protocol errors, and 4 for "succeeded without progress". On stop, the failure reason is reported to the user.
- **Context-overflow recovery**: up to 8 attempts, each running a repair compression before retrying.
- **Empty-output guard**: retries once with reasoning effort disabled; if still empty, the round fails.
- **Timeouts**: 120 seconds each for model and tool by default, plus an idle watchdog; a timeout counts as a failure toward the circuit breaker.
- **Session lock**: one thread runs serially, with a 120-second lock timeout and 5-second heartbeat; a crashed holder is released by timeout.
- **Active-session cap**: 300 for non-administrators; beyond that requests queue or receive a try-later response.
- **Tool concurrency**: at most 4; read-only tools run in parallel and exclusive tools run serially.

Approval and risk tiers sit outside the loop: calls that write files or execute commands pause for a decision. Within one session, an approval is cached by tool category for 600 seconds, so similar operations do not prompt repeatedly.

## Terminal states

Every round ends in one result that the UI uses to determine state:

- **Completed**: a deliverable reply is produced.
- **Rejected**: the request is not accepted, for example because the thread is busy, quota is insufficient, or the request is invalid.
- **Cancelled**: the user stopped it.
- **Failed**: execution failed, for example through a tool guard, a no-progress guard, or a model error.

A thread waiting for human input or approval is still active and not in a terminal state.

## Threads and prompts

One agent can hold several independent task threads at once; scheduling, locking, and live state are isolated per thread, so threads do not block each other.

Once a thread's system prompt is fixed it stays frozen, and long-term memory is injected only at creation. Thread behavior stays stable, and provider-side prompt caches can be reused. Applying new agent settings, prompts, or memory takes effect in a new thread.

A subagent is a temporary work unit created by the main agent. It runs its own loop, returns results to the parent thread, and is reclaimed when done. Parent and subagent do not share context; subagents are the only collaboration form.

## Human intervention

- Approving or rejecting a pending approval lets the thread continue immediately.
- When the inquiry panel asks a question, the thread waits for human input; sending a new instruction starts a new user round with fresh context.
- Tool entries or an "executing tool" indicator mean the loop is progressing; resending the same sentence does not speed it up and only queues another user round.
- When there has been no output for a long time while the thread still shows running, stop it and restate the goal.
- Start a new thread when changing topics, when context has grown long, or when a clean prompt base is needed.

When a thread stops moving, check in order whether it is waiting for approval or input, whether it is queued, and whether it hit the round or active-session cap. A still UI does not mean the loop has stopped.

<!-- topic id="concepts-core-context-compression" block="capabilities" title="Context Compression" group="How it works" keywords="Context Compression,When compression runs,How it works" -->

The length of history a conversation can carry is determined by the model's context window. As a conversation grows or tools return large outputs, the request approaches the window limit; compression reorganizes older history into a summary so the current task can continue.

Compression does not delete conversation records. Original messages, tool results, and file changes remain in the thread record and workspace; what the model sees later is the summary plus retained recent exchanges.

## When compression runs

Compression triggers when:

- Context usage reaches the configured history-compression threshold;
- A request approaches the model window limit before sending and needs input headroom;
- The provider reports a context overflow, entering repair compression and retry;
- The user runs `/compact`.

Long conversations, repeated reads of large files, large search results, and complex multi-step tasks make compression more likely. Starting a new thread when a topic is done, avoiding repeated pasting, or compressing at a good moment reduces information loss.

## How it works

Compression sends older dialogue and tool results to a summarization model, produces a structured summary, and replaces the old history in the model input. The current user request and the most recent two exchanges of interaction stay verbatim rather than being folded into the summary, so the task continues from its current progress.

When preparing the summary input, old tool results are first replaced with short placeholders carrying the original length; tool-call and result pairing stays intact. The full results remain in the thread record, and the model can re-read files or search again when needed.

The summarization model's output is capped at 2048 tokens by default; if the configured model has a lower output cap, the lower value applies. Request budgets are checked again after compression, and a safety trim runs if the summary or current input is still too large.

If the summarization call fails, the system tries a fallback summary. If no valid summary can be produced, only a safety trim runs and the original history is kept; an empty summary never overwrites the conversation.

## What is preserved

Compression prioritizes three kinds of content:

- **Current task**: the current user request, work in progress, and the most recent two exchanges of interaction;
- **Key facts**: conclusions, constraints, file locations, unfinished steps, and confirmed decisions in the summary;
- **Traceability**: the frozen system prompt, artifact index, and location markers for images and other non-text content.

The thread's system prompt is frozen at creation; compression acts only on conversation history and tool results, never rewriting agent settings or long-term memory.

## Records and inspection

Every compression leaves a record with the trigger reason, context usage before and after, whether a fallback summary was used, and a preview of the summary. Administrators can inspect these records in the trajectory view or compression record to judge whether compression affected task quality.

Estimated usage in compression records is diagnostic; actual token consumption follows the model provider's report.

## Boundaries

- A compressed summary loses some early detail; when exact old content is needed, have the agent re-read the file or start a new thread.
- Compression does not roll back files that were written, commands that ran, or messages already produced.
- Compression does not change the system prompt or long-term memory; start a new thread for new background settings.
- Manual `/compact` and context-overflow recovery go straight into compression; automatic triggers decide based on the current budget.

<!-- topic id="concepts-core-memory" block="capabilities" title="Memory" group="How it works" keywords="Memory,Layers and index,Structured fragments" -->

An agent needs long-term material: who the user is, what they prefer, what policies the organization has, and what background a project carries. This material is injected once when a thread is created and remains frozen; it is not rewritten dynamically on every turn.

That keeps a thread's knowledge boundary stable while it runs and keeps the system prompt stable, which allows model-side cache reuse. It also makes the background a thread started with traceable. Users see personal preferences apply automatically in new conversations and long-term material from workspaces and knowledge bases available to the agent; administrators see controllable injection rules and no exposure of sensitive information.

## Layers and index

Each memory fragment has three layers:

- **Title index**: the only body injected into the system prompt at thread creation;
- **Summary**: shown in lists and search results so a fragment can be judged quickly;
- **Body**: returned when a specific fragment is read.

A fragment also has a retention tier: core, working, or peripheral. New fragments default to working. The tier affects ordering and retention priority, but not the rule that only the title index is injected.

At thread creation the system writes the title index into the system prompt as the thread's cognitive base; bodies are read on demand through the memory manager tool. The memory manager supports listing, searching, reading, adding, updating, removing, and clearing. Retrieval is centered on lists and keyword search, with no separate semantic-vector recall channel; `recall` is equivalent to `search`.

## Structured fragments

Memory is stored as structured fragments rather than one large free-text blob. Lookups are faster, replacement touches only one fragment, stale information can be invalidated or replaced by newer fragments, and replacement relationships remain traceable.

## Freezing rule

Once determined, the system prompt stays frozen and is not modified by later dialogue. Long-term memory is injected once at thread creation; a retrieval during a run only adds reference material to the current context and does not rewrite the system prompt.

To use updated memory, start a new thread; existing threads keep the copy they started with.

## Source roles

| Source | Nature | Use |
| --- | --- | --- |
| Workspace | The current task site | Files being worked on |
| Knowledge base | Long-term documents | Policies, references, and documentation |
| Memory | Structured retention | User identity, preferences, and past decisions |

## Boundaries

- Memory and context compression have different jobs: compression handles recent information such as dialogue history and tool results, while memory supplies long-term background. Compression does not rewrite memory in the system prompt.
- More memory is not always better. Excess injection crowds the context, adds irrelevant information, and increases token use; the system selects and limits what is injected.
- Workspace files are not memory: a workspace is the current task site, while memory is background retained across tasks.
- Retrieval during a run does not rewrite the frozen memory base; write updated background into memory and use it in a new thread.

<!-- topic id="concepts-core-goal" block="capabilities" title="Goals" group="How it works" keywords="Goals,Starting and editing,Model-side actions" -->

A goal pins one long-running task with a clear completion condition to the current session. When the session is idle, the driver submits another round automatically until the goal completes, pauses, is blocked, or exhausts its round budget. Send a normal message for tasks solvable in one round; tasks that need frequent decisions fit normal dialogue with the inquiry panel better.

## Starting and editing

Only users start goals; the model cannot create or replace one. Entry points include:

- Slash command: `/goal <description>`, plus `/goal clear`, `/goal edit <new description>`, `/goal pause`, and `/goal resume`;
- The goal banner above the composer in Desktop, which supports inline editing, pause, resume, and clear;
- The goal bar in the Cloud message area;
- The API `/wunder/chat/sessions/{id}/goal`;
- The CLI `/goal` command;
- Admin has no goal UI and offers no goal operations on the governance surface.

Clearing a goal does not undo work already done; messages, tool results, and file changes stay in place. Operational steps and error handling are on [Goal State](topic:tools-goal).

## Model-side actions

The model has one `goal` tool with six actions:

| Action | Purpose |
| --- | --- |
| `get` | Read the current goal, phase, revision, and remaining rounds |
| `edit` | Change the objective or round cap |
| `pause` | Pause automatic continuation |
| `resume` | Resume automatic continuation |
| `complete` | Mark the goal complete |
| `blocked` | Report a persistent blocker with a reason |

The model has no create action. A human-started round may use all six actions; an automatic continuation round may only read, complete, or report blocked. Editing, pausing, and resuming must happen in a human round.

## Phases and continuation conditions

A goal has four phases: `active`, `paused`, `blocked`, and `complete`.

Whether another round starts depends on three conditions at once: the phase is active, the goal is activated in the current process, and started rounds are below the budget. The budget is counted in model rounds, defaults to 256, and can be adjusted between 1 and 10,000 without going below the rounds already started. Goals have no token budget and no cooldown between rounds.

The objective and blocked reason are each capped at 4000 characters. Every change increments the revision, and an update must carry the goal ID and current revision; a mismatched revision is rejected so automatic continuation and human edits do not overwrite each other.

Reporting blocked requires the same concrete blocker to hold for at least 3 consecutive automatic continuation rounds. Difficulty, uncertainty, or remaining work do not count as blocked; the agent either keeps working or states a specific condition.

## Restart and activation

The activated flag is in-process state and is not persisted. After a process restart, session resume, or fork, the driver does not continue automatically even if the phase still shows active; one explicit resume action reactivates it.

When a goal stops moving, check whether the phase is active, whether remaining rounds are zero, and whether a restart lost the activation flag. Run resume after confirming the cause.

## Entry points and boundaries

| Entry | Location |
| --- | --- |
| API | `/wunder/chat/sessions/{id}/goal` |
| Slash command | `/goal [<description>\|clear\|edit <description>\|pause\|resume]` |
| Cloud | Goal bar in the message area |
| Desktop | Goal banner above the composer |
| CLI | `/goal` command |
| Admin | No goal UI |

- The model tool surface does not expose goal selection; the runtime injects and operates the goal per session.
- A goal has no token cap; it stops based only on the round budget, phase, and activation state.
- Edits use revision checks; after a conflict, read the latest goal and retry with the new revision.
- Automatic continuation rounds cannot edit, pause, or resume a goal; a user returns to the thread and sends a message for human intervention.

<!-- topic id="concepts-core-tools" block="capabilities" title="Tools" group="How it works" keywords="Tools,The four layers,Naming and routing" -->

An agent's abilities are collectively called "tools", but tools, skills, capabilities, and user tools are four distinct layers. Mixing them up is the most common cause of configuration problems.

## The four layers

| Layer | What it is | Who uses it | How it is identified |
| --- | --- | --- | --- |
| **Tool** | Executor: one call reads a file, runs a command, or sends a request | The model calls it directly; the system dispatches it | Registered in the built-in or external tool catalog and dispatchable |
| **Skill** | Knowledge and script package: a directory with `SKILL.md` and an entry script | The model can call it by skill name or read its body with the skill-call action | Registered in the skill directory |
| **Capability** | A selection unit for governance: the unified descriptor an administrator grants to an agent | Configured on the admin side; not part of the execution chain | Sources include built-in, MCP, skills, knowledge bases, and user-provided items |
| **User tool** | An extension the user connects, in three kinds: MCP, skill, knowledge base | Mounted per user; its alias enters routing | Registered in the user tool directory |

Selecting a capability does not mean its executor exists; an executor existing does not mean the model can see it.

## Naming and routing

The model mostly sees Chinese canonical names, while common English aliases are also accepted. A call is normalized to the canonical name, then dispatched in this order: user alias → skill → MCP → knowledge base → built-in tool. The first match wins. `听音工具` and `read_audio` are reserved names; the built-in tool always checks permission and executes them.

| Canonical | Common aliases | Canonical | Common aliases |
| --- | --- | --- | --- |
| `执行命令` | `execute_command` | `读取文件` | `read_file` |
| `命令会话` | `command_session` | `写入文件` | `write_file` |
| `文本编辑` | `edit`, `apply_patch` | `列出文件` | `list_files` |
| `搜索内容` | `search_content` | `文件名匹配` | `glob` |
| `网页抓取` | `web_fetch` | `技能调用` | `skill_call` |
| `计划面板` | `update_plan` | `问询面板` | `question_panel` |
| `定时任务` | `schedule_task` | `记忆管理` | `memory_manager` |
| `子智能体控制` | `subagent_control` | `读图工具` | `read_image` |
| `听音工具` | `read_audio` | `网页搜索` | `web_search`, currently hidden |

MCP tools are named `server@tool`. When a server is marked as packed, it folds into one tool with actions for listing, getting details, and calling. Duplicate names across servers gain a server-name segment; duplicates within one server gain a runtime suffix. Knowledge bases register one by one under their own names; there is no single "knowledge base" tool.

## Default sets and form differences

| Set | Contents |
| --- | --- |
| Default built-ins | Schedule task, memory manager, execute command, command session, list files, glob, search content, read file, web fetch, skill call, write file, text edit |
| Default skills | Skill creator, official document writing, proofreading, 3D web pages, knowledge shorts, diagram design |
| Desktop hidden | Goal management and thread control are not selectable by users; the runtime injects them as needed |
| Local-form extras | Read image, desktop control, subagent control |

Android also provides phone control, Android screen, and Android notifications as device tools, depending on device capabilities and switches. `网页搜索` is temporarily withdrawn: the implementation remains, but it is neither shown to the model nor to users. `ptc` has been removed.

Visibility is also constrained by these gates:

- When the model has no vision capability, read-image and desktop tools are filtered out.
- When audio input is not enabled, read-audio is not provided and direct calls are rejected.
- Speech generation, speech-to-text, image generation, and video generation need the corresponding model or service; each is unavailable until configured.
- Web fetch, browser, and desktop tools need their configuration enabled.
- Desktop mode filters the hidden set; Cloud and Server follow administrator authorization.

Browser is provided as a single tool. The model calls `browser(action=...)`, and each action exposes only its required fields; the "Browser" aggregate in the interface represents the same capability.

## Result trimming and context

Display trimming and model-input trimming are separate mechanisms and do not affect each other.

| Track | Rule | Effect |
| --- | --- | --- |
| Display | Preview up to 2,400 characters or 16 lines, with an ellipsis beyond | Affects only interface display; the raw result remains intact and copyable |
| Model input | Trim head and tail by budget, and reorganize old tool results during context compression | Determines what the model sees at the next step |

Oversized model input keeps 10,000 characters at the head and 10,000 at the tail. Arrays keep at most 128 items, with 48 from the head and 16 from the tail. Paginated results keep at most 500 items, with 180 from the head and 60 from the tail. Trimmed content carries a "truncated" marker, so the model knows it is seeing a trimmed result.

An ellipsis in the interface does not mean the model sees the same thing; when the model's context has been compressed into a summary, the interface may still show the full content. Check context pressure in compression records and usage display, not by UI folding.

## Approval and risk

Approvals are grouped by tool risk: read-only, file write, command or script execution, and host capability control. Pending requests are registered separately for chat connections and channels and do not handle each other's requests.

An approval is cached per tool category within the same session for 600 seconds, so similar operations do not prompt again during that window. Execution policy has three modes: allow, audit, and enforce; under enforce, high-risk actions require human approval. Confirmation in the interface cannot replace server-side authorization.

## Boundaries

- Capability selection, executor existence, and model visibility are three different things; when a tool is missing, check authorization, registration, and capability gates in order.
- Business failure inside a tool is returned as a normal result with a reason and next-step hint; it is not a protocol failure of the call.
- A truncated display does not affect the raw record and does not mean the model input was truncated.
- The default set stays small; grant more tools per task to avoid similar tools being selected by mistake.

<!-- topic id="concepts-tools" block="capabilities" title="Tool System" group="How it works" keywords="Tool System,Call path,Why a tool is invisible" -->

Layering, default sets, and naming are covered in [Tools (core concepts)](topic:concepts-core-tools); per-tool usage is in the [Tools overview](topic:tools-index). After the model emits a tool call, the system parses it, applies policy and approval, dispatches it, organizes the result, persists it, and pushes events.

## Call path

The system parses and cleans tool arguments, repairing recoverable formatting. It then checks policy, approval, timeout, and parallelism conditions; routes the call to a skill, MCP server, knowledge base, or built-in tool; wraps the result in a unified shape; trims it for the model; and writes it to the session record and event stream.

Execution hooks are off by default and are not part of the default main path. A tool's business failure usually returns as a normal result with a reason and next-step guidance, rather than aborting the whole turn.

## Why a tool is invisible

| Reason | Symptom |
| --- | --- |
| Not registered | The name is not a canonical name or alias, and no MCP, skill, or knowledge base provides it |
| Temporarily withdrawn | `网页搜索` keeps its implementation but is always unavailable and invisible |
| Not granted to the agent | The admin or agent settings have not selected that capability |
| Filtered by form | Desktop hides goal management and session-thread control |
| Capability gate not met | Models without vision filter image reading and desktop tools; audio, image, and video tools need matching models or services; browser and web fetch need matching configuration |
| Name taken by another source | When a user alias or skill name matches another tool, the earlier route wins |

## Naming and dynamic registration

- MCP tools register as `server@tool`. A server marked as packed folds into one tool with list, get, and call actions.
- When names clash across servers, the server name is appended; clashes within one server get a runtime suffix.
- A skill can be called by its name; knowledge bases register one by one under their own names, with no single "knowledge base" tool.
- User-defined tool aliases take part in routing first; once matched, built-in tools are not searched further.

## Parallelism, timeouts, and budgets

| Item | Value |
| --- | --- |
| Parallelism cap | 4 |
| Parallel decision | The orchestration layer decides whether a batch of calls can run in parallel |
| Lock semantics | Parallel tools take a read lock; exclusive tools take a write lock |
| Default tool timeout | 120 seconds, minimum 1 second |
| Tool-call budget per round | 10,000 calls |
| Memory recall budget per round | 2,000 calls |

Tools outside the parallel allowlist run serially. File writes, command execution, and host control tools run exclusively.

## Result trimming

Display and model input use two independent trimming rules.

| Track | Behavior | Effect |
| --- | --- | --- |
| Display | Preview capped at 2,400 characters or 16 lines, with an ellipsis | Only affects the interface; the raw result and copied text remain complete |
| Model input | Head and tail kept by budget, with a truncation marker | Determines what the model sees next |

The model-input budget keeps 10,000 characters at each end; arrays keep at most 128 items (48 at the head, 16 at the tail); paginated results keep at most 500 items (180 at the head, 60 at the tail). Older history and tool results are organized together by context compression, not by UI folding.

## MCP access

An external MCP service needs a name, endpoint, transport, headers, authentication, allowed tools, packing choice, and tool specification. Tools become available only after the service is enabled and the tool list is fetched; they can be called by the model only after being granted to the agent.

After the admin enables "Sync Interface" under System, the server exposes the system MCP at `/wunder/sync/mcp` over Streamable HTTP with a dedicated sync token; when disabled the endpoint returns 404. A standalone Python FastMCP service is not part of this engine and is connected as an external service. See [MCP entry](topic:capabilities-mcp-endpoint) and [MCP](topic:tools-mcp) for setup.

## Protocol and model provider

A model can specify its tool-calling mode explicitly. Without one, the system uses native function calling or a text protocol according to the model provider, falling back to the text protocol for unrecognized values. The patch syntax in the text protocol is used by the text-edit tool; argument repair and nested-value restoration happen in the unified parsing layer. Older Windows versions have no separate tool-protocol branch.

## Removed and merged

| State | Item |
| --- | --- |
| Removed | `ptc`, user-world tools, channel tools, `a2a_*` tools, `final_response`, `a2ui`, LSP query and node-call tools, the standalone sleep-wait tool, and session yield |
| Merged | `apply_patch` is merged into `文本编辑`, which supports replace, patch, and subcommands |
| Temporarily withdrawn | `网页搜索` keeps its implementation but is invisible |

## Boundaries

- The default set stays small to avoid raising misselection with too many similar names.
- A folded display does not mean the model cannot see the result; the model sees a separately budgeted version.
- A tool returning an error is not the same as a broken execution path; business failures return to the model as results.
- Only read-class tools on the parallel allowlist run in parallel; writes and execution stay exclusive.
- Removed tools no longer have compatibility entries; use `文本编辑` for patch edits.

<!-- topic id="concepts-core-multi-user-management" block="capabilities" title="Multi-user Management" group="How it works" keywords="Multi-user Management,Identity and permissions,Tokens and login" -->

Multi-user governance is a foundational capability of the Server form. Desktop, Android, and the CLI are local single-machine forms and do not use an account system; logging in to a cloud account only grants access to cloud resources and interlink.

## Identity and permissions

- **Management entry**: management APIs require administrator credentials; a unit head is allowed only on the unit-management and user-account paths.
- **User ownership**: a user-facing request is resolved to a user first, then checked against sessions, tasks, workspaces, tools, and channel bindings that belong to that user.
- **Realtime channels**: WebSocket connections authenticate during the handshake, and each realtime channel verifies its own token.

## Tokens and login

| Credential | Shape | Default lifetime |
| --- | --- | --- |
| Access token | Random string starting with `wund_`, verified by database lookup | 7 days |
| Refresh token | Random string starting with `wundr_` | 30 days |
| External-login one-time code | One-time random string starting with `wundc_` | Short-lived |

A token is not a self-contained JWT and cannot be parsed offline. Validation depends on a database lookup, so revocation takes effect immediately. Passwords are stored as hashes, never in plaintext.

Refresh uses a rotation family: one refresh issues a new access token and a new refresh token. Presenting an already-revoked refresh token again is treated as token theft and revokes the whole family, including the access token currently in use. If a refresh token is lost, log in again rather than reusing the old one.

Login distinguishes local clients from browser origins. Only Desktop, CLI, and other local origins use the renewable refresh chain; browser sessions do not take that path. When the same user logs in again from the same origin, the old session is notified that it was superseded and is disconnected. When another client drops unexpectedly, first check whether the same origin logged in again.

## Presence

Presence is recorded separately for Cloud, Desktop, and CLI. About 90 seconds without a heartbeat marks a session offline; the sweep interval is 30 seconds, with a minimum of 10 seconds. The user list therefore shows separate columns by form instead of one online flag. The Admin provides an entry to query presence by form.

## Unit tree

At startup, if the unit table is empty, the system creates initial units from a unit template. The unit tree is at most four levels deep.

A unit head can manage only the units they head and their descendants, and only on the unit-management and user-account paths. Requests outside that range are denied by the server. Hiding controls or confirming in the UI cannot replace server-side authorization.

## Levels and credits

**Levels** display time spent: experience equals the integer number of seconds sessions have run, the level cap is 200, and the experience required for the next level increases with the current level. Levels do not unlock resources.

**Credits** govern usage: each user has an integer credit account with balance, cumulative issuance, cumulative consumption, and a daily grant of 1000 by default. Credits count model requests, with one credit deducted per request; they are not a token budget, and token usage is metered separately. When the balance is insufficient, new requests are rejected by quota and return a snapshot of the remaining allowance. Administrator accounts are not charged credits but still record request counts.

## Worker cards and threads

| Concept | Meaning |
| --- | --- |
| Worker card (`.worker-card.json`) | Portable agent definition document with identifier, name, description, icon, prompts, capabilities, interaction, runtime settings, and preset publication state |
| Thread / session | Continuous execution unit after an agent is invoked; one agent can hold several independent task threads |

Sessions bind to an agent by agent identifier, and task threads remain independent. After a preset agent is published, you can control which units see it and which fields bound users may change.

Preset cards are not loaded from disk by default; an administrator must explicitly configure a card directory before they appear. Approval modes are `suggest`, `auto_edit`, and `full_auto`, with `full_auto` as the default.

## Data isolation

Sessions, tasks, workspaces, tools, and channel bindings are isolated by user ownership, and user-facing handlers verify ownership item by item. Cloud file and execution boundaries are enforced by a sandbox: read, write, and execute operations run in each user's own container, mounting only that user's directory.

Quotas, levels, and presence are account-level; model configuration and preset agents are unit-level or global-level.

## Boundaries

- Tokens cannot be parsed offline; revocation relies on database lookup, and old tokens stop working immediately after replacement.
- Replaying a refresh token revokes the whole login family; log in again instead.
- Credits are deducted per request and are not a token budget.
- A unit head manages only units and users within their scope and cannot enter other admin sections.
- A worker card is an agent definition document; a thread is an execution unit. They are different layers.
- The system does not ship disk preset agent cards; without a configured card directory there are no preset cards to choose from.

<!-- topic id="concepts-core-compatibility" block="capabilities" title="Compatibility" group="How it works" keywords="Compatibility,Supported systems,Runtime constraints" -->

## Supported systems

| System | Support |
| --- | --- |
| Windows 7 32-bit | Dedicated offline build chain and runtime toolchain |
| Windows 10 / 11 64-bit | Standard 64-bit build chain with static runtime libraries, high-DPI support, and long paths |
| Ubuntu 18.04 x64 / arm64 | Offline build chain and matching system runtime libraries |

Desktop and CLI both cover the systems above. Installation and upgrade steps are on [Desktop deployment](topic:forms-desktop-deploy) and [CLI deployment](topic:forms-cli-deploy).

## Runtime constraints

- **No GPU required**: Desktop uses software rendering and displays correctly on integrated graphics or remote desktop sessions.
- **Offline build and installation**: All three build chains provide offline scripts and dependency packages, so target machines do not need network access for runtime libraries.
- **Older terminal compatibility**: Command sessions run through a compatibility layer on older terminals and decode output as GBK.
- **Startup checks**: On startup the program runs a recovery scan and self-check; work left behind by an abnormal exit is recovered or marked first.

## Boundaries

- Windows 7 interlink nodes do not advertise command execution. Remote control of such a device cannot execute commands, while other file and session operations remain available within the granted scope.
- Under software rendering, emoji use monochrome glyphs. Body and UI fonts are bundled with the program and do not depend on system fonts.
- When installation or startup fails on older devices, check the system components and runtime versions listed on the deployment page first.

<!-- topic id="interlink-index" block="interlink" title="Local sign-in" group="Account" keywords="Sign in to Cloud on a local device,Sign in on Desktop,Choose where to work" -->

If you’re already signed in to wunder, go to [Local to Cloud](topic:interlink-local-device) or [Cloud to local](topic:interlink-cloud-control).

## Sign in on Desktop

1. In wunder Desktop, click **Settings** at the bottom left and choose **Account**.
2. Under **Cloud account**, enter the **wunder Server address** supplied by your administrator, for example `https://cloud.example.com`. Include the protocol and any port. Do not use a model endpoint or the path to a browser sign-in page.
3. Enter the **Username** and **Password** you use in [Cloud](topic:forms-cloud-usage) and click **Sign in**. Leave both sharing switches off for now.

![Desktop Account settings with the server address, username, password and Sign in button below the fields](art/guide-interlink-login.png)
*The address shown is an example. When you see Connected and your username, close Settings and switch devices at the top of the sidebar.*

If you only have the browser URL, ask your administrator for the address to use in local apps. The [default deployment](topic:forms-cloud-deploy) can use different ports for the Server and the Cloud website. Enter your password in the sign-in form, never in chat.

## Choose where to work

- **Continue a browser task on your computer**: click **Local** at the top left, choose **Cloud** and open a [Cloud thread](topic:interlink-local-device). No need to share your computer’s files.
- **Use files on your computer from a browser**: [enable both sharing switches](topic:interlink-cloud-control) in Account on that computer, then select it in Cloud. **Sync basic settings** only syncs preferences such as your theme and avatar, not workspaces.

## Sign in on Android or the CLI

**Android**: open the top-left menu in chat, then **Settings → Account** at the bottom of the drawer. Enter the same server address, username and password, and tap **Sign in**. Check your username, device and connection status under Cloud account.

**CLI**: replace the example address with yours. Run the first command and enter your username and password at the prompts. Run the second to check your sign-in status.

```bash
wunder-cli cloud login --server https://cloud.example.com
wunder-cli cloud status
```

See [CLI usage](topic:forms-cli-usage) for more commands. If sign-in succeeds but files are missing in the browser, check [My devices and sharing](topic:interlink-devices) before changing any model settings.

<!-- topic id="interlink-local-device" block="interlink" title="Local to Cloud" group="Two-way access" keywords="Work on Cloud threads from a local device,1. Switch to the Cloud workspace,2. Pick up the task in a browser" -->

## 1. Switch to the Cloud workspace

After [signing in](topic:interlink-index), close Settings. Click the arrow beside **Local** at the top of the Desktop sidebar and choose **Cloud**. Under **Cloud workspace**, open an existing thread or click **+ on the workspace row** to start a new one.

![Desktop device menu with a check mark next to Cloud rather than Local](art/guide-interlink-local-picker.png)
*Choose a device: selecting Cloud changes the workspace list.*
![Plus button beside Cloud workspace showing the New thread tooltip above existing threads](art/guide-interlink-local-cloud-sidebar.png)
*Start a thread: use the + on the second row, not the one beside the device name.*

**Android**: open the top-left menu in chat and tap the device name at the top of the drawer. Choose **Cloud** in the device picker and open or create a Cloud thread. The phone’s file panel still shows local files. Other local devices show status only. To operate another computer, [select it in the browser](topic:interlink-cloud-control).

## 2. Pick up the task in a browser

Send this message in the new Cloud thread:

> Make a three-line checklist: clear the desk, tidy the bookshelf, water the plants. Put an empty checkbox before each line. Reply only in chat.

1. When the three lines appear, sign in to [Cloud](topic:forms-cloud-usage) in a browser with the same account. Select **Cloud** at the top left.
2. Find the new thread under **Cloud workspace**, check the list and send “Mark the second item as done.”
3. Back on Desktop, reopen **that same Cloud thread** and check the updated list. To interrupt a running task, click Stop in that thread.

## 3. Work with files or switch back to Local

When Desktop is on Cloud, **Working directory** shows Cloud files. To use a file from your computer, upload a copy to the Cloud working directory and reference it in the Cloud thread. Tool calls follow the Cloud thread’s approval settings.

To use files that stay on your computer, choose **Local** at the top left and open the local workspace. **Choosing a Cloud model does not move a local thread to Cloud.** Check the device and workspace names to see where a task runs.

<!-- topic id="interlink-cloud-control" block="interlink" title="Cloud to local" group="Two-way access" keywords="Operate a local device from Cloud,1. Enable sharing on the target device,2. Choose a device and workspace in the browser" -->

## 1. Enable sharing on the target device

**For a CLI target**, sign in to the same account, run `wunder-cli cloud share full`, then start `wunder-cli` and keep its interactive session open. A one-shot command alone does not maintain a connection. In another terminal, use `wunder-cli cloud share` to check the scope or `wunder-cli cloud share off` to disable access. Summary sharing does not permit thread control.

[Sign in](topic:interlink-index) on the computer or phone you want to use. **Permitted remote actions do not prompt for individual confirmation on the device.** Check the account and scope first. Enable the following only when you need remote access.

1. Open **Settings → Account**. On Android, find the switches under Interlink and sync.
2. Turn on **Allow remote local access**. This shares a device summary only. Files and thread contents are not yet accessible.
3. Turn on **Share workspace and threads** as well. Keep the app running and the device online. No inbound port is needed.

![Desktop Account shows Connected and the two orange switches for remote access and workspace sharing](art/guide-interlink-account.png)
*Check the bottom two switches. Sync basic settings at the top is for preferences only.*

## 2. Choose a device and workspace in the browser

Sign in to [Cloud](topic:forms-cloud-usage) on **the same Server with the same account**. Click the arrow beside **Cloud** at the top left and select your online device. The example uses a demo computer. Expand the target workspace and open a thread or click **+** beside the workspace to start one.

![Cloud device picker showing a green status dot next to the demo computer and an offline CLI device](art/guide-interlink-cloud-picker.png)
*Choose a computer: select the demo computer marked with a green dot.*
![The selected computer shows two threads and a plus button next to the document workspace](art/guide-interlink-cloud-workspace.png)
*Choose a workspace: check the computer name at the top, then start a thread on the workspace row.*

## 3. Verify with a local file

On the target computer, put two different lines of non-sensitive text in `interlink-sample.txt` in the workspace folder. In the browser, check the device and workspace, refresh **Working directory** and look for the file. Send this in the new remote thread:

> Read only interlink-sample.txt in the current working directory. Quote the second line exactly. Do not change any files.

Compare the reply with the original on the computer. Choose **Local** on that computer and open the thread in the same workspace to check the task history. You can also stop a running task there. The file stays local, but its contents may go to the model provider. Interlink does not sync the whole folder to Cloud.

The composer’s **+** shows preset questions from the thread’s agent on the target device. Leaving the page does not stop the task. Reopen a running thread and click **Stop** in Cloud to cancel it.

## 4. End remote access

Choosing Cloud in the browser changes the workspace. **It does not turn off sharing.** Turn off **Allow remote local access** on the target device. If it is out of reach, disconnect it in [My devices](topic:interlink-devices). If a workspace is missing or you cannot send a task, check [device status and permissions](topic:interlink-devices).

<!-- topic id="interlink-devices" block="interlink" title="My devices and troubleshooting" group="Device management" keywords="Check connections and stop sharing in My devices,Find the device,Restore access" -->

## Find the device

In Cloud, click your account at the bottom left, open **Settings → My devices** and click **Refresh** at the top right. Find the computer, phone or CLI by name and type. Browser sessions are not listed.

![My devices: the online demo computer can open its remote workspace, while the offline CLI cannot despite allowing connections](art/guide-interlink-cloud-devices.png)
*Both example devices allow connections. Only the computer on the left is online and ready to open.*

Click **Open remote workspace** to [choose a workspace and send a task](topic:interlink-cloud-control). If the button is unavailable, check the **Access** row first.

## Restore access

| What you see | Next step |
| --- | --- |
| Device missing | Check the [server address and username](topic:interlink-index) in Settings → Account on the device. Sign in to the same account as in the browser, then refresh. |
| Disabled in Cloud | Confirm that you still use the device, then turn on **Allow device connection** on its card. |
| Disconnected. Check device sharing. | Keep the local app open and online. Check **Allow remote local access**, wait for the connection and refresh. |
| No workspace access | Check **Share workspace and threads**. The first switch alone can bring the device online without sharing files or threads. |
| Disabled by administrator, or you can read but cannot act | Ask the administrator to check [device permissions](topic:capabilities-interlink). Permission to read files does not grant permission to send messages or edit files. |

After a disconnect, reopen the original thread and check its latest message and the target file. A task may already have run. Do not immediately repeat a write or deletion.

## Stop access

- **Disconnect temporarily**: stop any tasks you no longer want running. Turn off **Allow device connection** and confirm **Disconnect**. The device stays signed in. You can also turn off **Allow remote local access** on the device itself.
- **Delete Cloud listings**: stop sharing first and click **Clear snapshot**. The snapshot contains directory, thread and task listings, not a backup of local files. Sharing again can rebuild it.
- **Retire a device**: verify its name, click **Remove device** and confirm. This signs the device out and disconnects it without deleting local files or threads. Signing in again registers it anew.

<!-- topic id="capabilities-interlink" block="interlink" title="Permissions and security" group="Device management" keywords="Interlink permissions and limits,Check device grants as an administrator,States and permissions" -->

To [use Cloud threads locally](topic:interlink-local-device), just sign in. To [operate a local device from Cloud](topic:interlink-cloud-control), the device must share its workspace, the user must allow connections in Cloud and the administrator must grant the required permissions.

## Check device grants as an administrator

1. In Admin, open **User management → Devices**. Filter by user ID and check the device name and type. Review sign-in and connection status separately.
2. For viewing, check **Device summary**, **Workspace and thread index** and **Read files and threads**. To start threads or send messages, also check **Control threads**. Direct binary reads and file changes require **Read binary files** and **Modify files** respectively.
3. Click **Save grants** and confirm. If an administrator disabled interlink for the device, verify the request before choosing **Enable tunnel**. After reconnection, ask the user to refresh [My devices](topic:interlink-devices) and check access.

**Modify files** governs direct file operations. Before granting **Control threads**, also review which tools the agent can use on the device. Remote turns from Cloud do not wait for individual prompts on that device.

After an upgrade, older sessions cannot distinguish automatic sharing from explicit user authorization; choose again on the local device. Turning local remote access off and on again starts from the summary. Interlink records disabled by an older Server are treated as administrator-disabled and must be restored by an administrator first.

## States and permissions

| State | Meaning |
| --- | --- |
| Signed in | Can access Cloud resources |
| Tunnel online | The device is connected and may share only the summary |
| Operation authorized | Whether a specific write or execute is allowed |

Effective permission is the intersection of the local sharing scope, the Cloud user switches, and the administrator's capability ceiling. Re-enabling interlink as an administrator does not turn on switches the user has turned off. Changing permission triggers a reconnect.

## Device status

`online` is idle and available, `busy` is executing, `away` is connected but idle, `reconnecting` is recovering from a drop, and `offline` is disconnected. The Server records login sessions, tunnel connections, and available capabilities separately, so the three may disagree.

## Capabilities

| Capability | Description |
| --- | --- |
| Workspace visibility | Local workspaces appear in Cloud as a shadow projection of metadata summaries (thread list, directory-tree summary, scheduled tasks, usage). File contents are not mirrored; they are fetched on demand through the tunnel. |
| Cloud controls local | Signed-in interlink operations and remote thread turns skip per-item approval. Local sharing, administrator capability grants, local tool permissions, and audit logging still apply. |
| Local controls Cloud | Desktop, Android, and CLI treat Cloud as a peer node: switch device, browse Cloud threads, send messages, and read event streams. |
| Devices | My devices lists Desktop, Android, and CLI, excluding browser login sessions. Signing in does not mean the tunnel is online. |

## Entry points

| Form | Entry |
| --- | --- |
| Desktop | Settings → Account manages local sharing; switch between local and Cloud in the sidebar; view and stop local threads. |
| Android | Settings → Account manages local sharing; the sidebar can switch to Cloud threads, while the file panel stays local. Other devices show status only; operate them from Cloud. |
| Cloud | Switch devices at the top of the sidebar; workspaces, threads, and directories follow the selection. Settings → My devices manages connection, stops interlink, or clears the Cloud shadow. |
| Admin | User management → Devices shows login and connection status, adjusts capability ceilings, or disables interlink. Remote file changes require "Modify files" to be allowed first. |
| CLI | `cloud` subcommands: `devices`, `ws`, `threads`, `thread`, `send`, `watch`, `audit`, `approve`; `cloud status` summarizes tunnels, pending approvals, other devices, and usage. |

## Levels and approval

| Level | Operations | When Cloud controls local |
| --- | --- | --- |
| Read-only | Device summary, shadow refresh, workspace list/search/read, thread list and details | No approval |
| Read-only binary | Read binary files | No approval; audited |
| Session | Create thread, send message, cancel, answer | No per-item approval; remote thread turns temporarily use full-auto approval |
| Workspace write | Write, create directory, move, copy, delete | No per-item approval; administrator must still grant the capability |
| Execute | Allowlisted command execution, spawning subagents | No per-item approval; administrator must still grant the capability |

Full-auto approval and execution policy for a remote thread turn apply only to that turn and do not change local agent settings. The thread can still use only tools and capabilities granted locally and by the administrator; command allowlists, path checks, and workspace write backups remain in effect. Workspace writes are backed up under `workspace/.interlink_backup/<command id>/` (last 50 generations), and results include before-and-after checksums. Execution is off by default in the device capability set and requires explicit administrator authorization.

## Security boundaries

- **No public entry point**: Reverse tunnel. The local device only opens an outbound long connection and listens on no port.
- **Least capability**: Local sharing is off by default. Sharing only the summary prevents remote reads of file and thread contents.
- **Stop sharing**: Disabling interlink does not sign out or delete uploaded directory summaries. To delete them, stop sharing first, then choose "Clear snapshot" under My devices.

## Disconnects and recovery

Desktop reconnects with backoff. While the Server process keeps running, queued commands that have not been sent are delivered after reconnect; commands already sent or running fail explicitly when the old connection ended, avoiding duplicate operations.

After a Server restart, leftover commands are settled in batches as "server restarted" instead of staying pending indefinitely. Command bodies are not persisted, so parameters are not rebuilt from summaries and writes are not retried automatically. Queries can be restarted; for writes, verify the actual result before retrying.

## Boundaries

- Local and Cloud threads are not merged: interlink is remote operation, not data synchronization.
- Workspaces are not fully mirrored or bidirectionally synced; there is a metadata projection plus on-demand fetch.
- No graphical remote desktop; control stops at the engine and file interfaces.
- No NAT hole punching; all traffic goes through the Server relay, and Desktop and CLI do not connect directly to each other.

Remote file reads return inline results up to 256 KiB; larger files use bounded chunks. Direct Cloud execution has no device data channel, so reads or writes beyond that size must be split. Cloud does not offer binary upload, archive, or batch file operations.

<!-- topic id="corrupt-index" block="corrupt" title="Overview" group="Basics" keywords="Corrupt mode,Where to open it,Configure the brain planner model" -->

Corrupt mode is the experimental quick desktop entry in wunder Desktop. A floating bar stays at the top of the screen: speak or type one instruction, and the model operates the computer through desktop control, desktop plan, GUI locator and click-loop tools. It uses a small standalone prompt and does not load main-chat skills, long-term memory, workspace rules or goals, and it turns reasoning off for single tasks to shorten response time. Text in **Extra prompt** is appended to the end of this standalone prompt and is blank by default.

The entry point currently lives in wunder Desktop. wunder Android and wunder Cloud share the same help manual, so all three forms can read this section; starting the bar, running tasks and stopping Corrupt mode happen in Desktop. Configuration is stored under `tools.automation` in `wunder.yaml` and shared by Desktop and CLI. The CLI can run the same local self-test with `wunder-cli dive-bench`.

## Where to open it

Open **Settings → Corrupt**. The **Corrupt mode (experimental)** card holds the master switch, global hotkey, status and **Start input bar** button. Below it are role routing, interaction and confirmation, extra prompt, the runtime log and a collapsed advanced section. **Wake word** sits at the top of interaction and confirmation, which also holds **Full-duplex voice (continuous listening)** and **Allow manual voice recognition (F3 shortcut)** (manual voice is off by default); **Extra prompt** has its own card. Wake word and extra prompt are blank by default.

![Corrupt settings in Desktop: Enable Corrupt mode is on, brain planner is set to the sample model and speech recognition is set to the sample ASR model](art/guide-desktop-corrupt-settings.png)
*Corrupt settings: choose brain and speech first, then turn on Enable Corrupt mode. When the status reads ready, start the input bar.*

## Configure the brain planner model

The brain understands the instruction, plans steps and decides which desktop tool to call next. It must be an available language model, and it must declare vision support to read screenshots.

1. Open **Settings → Models** and click **Add model**.
2. Set **Model type** to **Language model**, fill in the configuration name, provider preset, model name, service URL and API key, then click **Save**.
3. Expand **Advanced settings** and make sure **Supports vision** is on. Save, then click **Default** if this model should be the default.
4. Return to **Settings → Corrupt** and choose the saved model under **brain · planner model** in **Role routing**, or keep **Inherit current thread model**. Changes save automatically.

![Desktop model settings: model type is language model, with provider preset, model name, service URL and API key fields](art/guide-desktop-model-setup.png)
*Language model configuration: brain uses the enabled language model saved here. Turn on Supports vision under advanced settings when the model must read the screen.*

If sending an instruction reports that the default model does not declare vision support, switch to a vision-capable language model or enable **Supports vision** in model settings. When the brain model is deleted or becomes unavailable, the mode falls back to the current thread model.

## Configure the speech recognition model

Speech turns microphone recordings into text. It is separate from brain: changing the planner to a stronger language model does not configure speech recognition, and the reverse is also true.

![Speech recognition model in Desktop model settings: model type is speech recognition, provider preset is whisper_cpp, model name is whisper-large-v3 and the service URL points to a local endpoint](art/guide-desktop-corrupt-asr-model.png)
*Speech recognition model: choose the Speech recognition model type and fill in the provider preset, model name and service URL. A saved model appears in the Corrupt speech list.*

1. Open **Settings → Models** and click **Add model**.
2. Set **Model type** to **Speech recognition**. The provider list is filtered to ASR presets such as `whisper_cpp`, `gufo` or `vllm_omni`; choose the one matching the service and fill in the model name, service URL and API key when needed.
3. Click **Save**. Click **Default** if **Auto (default ASR)** should pick this model.
4. Return to **Settings → Corrupt** and choose under **speech · speech recognition model** in **Role routing**:
   - **Auto (default ASR)**: use the default speech recognition model from **Settings → Models**.
   - **Specific model**: use only this ASR configuration in Corrupt mode.
   - **Disable voice**: turn off voice listening; keyboard instructions still work.

When no usable speech recognition model is configured, the input bar asks you to add one in **Settings → Models**. To read replies aloud, also add a speech synthesis model in **Settings → Models**, set it as default, and turn on **Speak replies aloud** under interaction and confirmation.

## Role routing and guardrails

**Role routing** splits Corrupt mode into jobs:

- **brain**: planner model, chooses steps and tool calls. It can inherit the current thread model or use a configured language model.
- **speech**: speech recognition model, transcribes recordings. It can use the default ASR automatically, use a specific ASR configuration, or disable voice.
- **decide**: local rules that choose the confirmation mode for desktop actions:
  - `standard · local rules, confirm risky steps`: the default. Ordinary clicks run directly; risky actions such as sending, deleting, paying or submitting ask first.
  - `confirm_all · confirm every step`: every desktop action asks first.
  - `dry_run · plan only, never act`: generates a plan without moving the pointer or clicking.
- **motor / verify**: optional GUI locator and verification endpoints under **Advanced settings**. When blank, brain supplies coordinates directly; when configured, desktop locate, click loops and text verification become available.

Execution limits, plan steps, click-loop duration and the local self-test live under **Advanced settings** at the bottom of the page. The self-test only captures frames, checks change frames and OS predicates, never moves the mouse or clicks, and writes its report to `dive-bench` in the user directory.

## Wake word and extra prompt

Both settings live under **Settings → Corrupt** and are stored with the rest of `tools.automation` in `wunder.yaml`. Both are blank by default.

**Wake word** is at the top of the **Interaction and confirmation** card and applies to continuous full-duplex listening:

- When blank, gating is off and recognized speech is processed as ordinary voice input.
- With one or more wake words set, only transcripts that start with a wake word continue. Speech without a wake word is logged as ignored and is not sent to the model.
- Separate multiple wake words with commas, Chinese enumeration commas, semicolons or line breaks. A Chinese wake word can be followed directly by a command; an English wake word is case-insensitive and must be followed by whitespace, punctuation or the end of the transcript, so `hey` does not match the start of `heyyou`.
- After a match, the wake word and the separator after it are stripped and the rest becomes the instruction. Saying only the wake word just logs that the wake word was detected and waits for a command. The remaining text passes through local classification first: background chatter and filler words are ignored, and the rest follows **Submit voice input automatically** and is either submitted or placed in the input field.

**Semantic check for voice during tasks** sits in **Interaction and confirmation** and is off by default. The **semantic · semantic check model** selector in role routing can pick a decision model configured under **Settings → Models** (the seventh model type, supporting Laya's `/v1/systemone` interface); leaving it blank follows the brain model. While a task runs, clear commands from local classification are queued in order, background chatter is ignored, and during a confirmation prompt everything except stop and cancel is ignored. Uncertain speech is sent to the selected model for an addressability check only when this option is on, and is queued only if accepted: a decision model answer of `command` is accepted while `ignore`, `uncertain`, or a failed call is ignored. While a task runs, stop and cancel phrases interrupt it immediately.

**Extra prompt** adds requirements the model should follow during desktop operation. Click **Save prompt** or move focus out of the field to save. The text is trimmed and appended as the last block of the Corrupt system prompt; a blank value adds nothing. A thread freezes its system prompt on the first request, so editing the extra prompt while idle makes the next instruction start a new Corrupt thread. A running task keeps the old thread and rotates after it finishes. The extra prompt applies only to Corrupt mode and does not affect main chat.

<!-- topic id="corrupt-usage" block="corrupt" title="Start and stop" group="Basics" keywords="Start, run and stop,Enable Corrupt mode,Parts of the input bar" -->

Every action in Corrupt mode revolves around the floating input bar. Finish the [brain and speech setup](topic:corrupt-index), then follow this order to start, use and exit.

## Enable Corrupt mode

1. Open **Settings → Corrupt** and confirm that **brain · planner model** and **speech · speech recognition model** are selected under **Role routing**.
2. Set **Global hotkey** to the shortcut that shows the bar, for example `Ctrl+Shift+Space`. It must include a modifier key and saves when edited.
3. Turn on **Enable Corrupt mode**. This registers the global hotkey, shows the bar at the top center of the screen and enables the desktop plan and locator tools; the pointer becomes a crosshair and the locator overlay appears, and the status reads ready.
4. Click **Start input bar** to move the main window into the system tray and leave only the bar. The first minimize shows a tray hint with a **Do not show again** checkbox.

After enabling the mode, use the global hotkey to show or hide the bar. The tray **Corrupt** item exits Corrupt mode while it is on and opens the Corrupt settings page while it is off. If the hotkey is unavailable, the settings status shows why and **Start input bar** still works.

## Parts of the input bar

![Corrupt floating input bar: drag handle and listening status on the left, instruction field, voice button, send and stop button, and exit button](art/guide-desktop-corrupt-bar.png)
*Input bar: drag the handle on the left to move it; while listening it shows a waveform that follows the volume. Type or dictate into the field; the right side holds the voice button, the send/stop button and the exit button.*

- **Drag handle**: hold the two-column three-dot handle to move the bar. It remembers where you put it instead of always snapping back to top center. While continuous listening is active it turns into a blue waveform.
- **Instruction field**: type or paste what to do, then press Enter or click Send. The field is single-line, and each message is one instruction.
- **Voice**: with full-duplex voice on, click to pause or resume continuous listening (the pulsing outline marks it active). With full-duplex voice off and **Allow manual voice recognition (F3 shortcut)** on, click to start one-shot recognition; click again or stop speaking to finish and transcribe. Pressing `F3` outside the bar triggers the same action and shows the bar first if it is hidden.
- **Send / Stop**: an orange send button while idle submits the field to the Corrupt thread. While a task runs, audio is captured or transcribed, it turns into a red stop button that stops the current task and returns to idle. With full-duplex on and a task running, you can still type and send a new instruction; sending cancels the current turn and switches immediately.
- **X**: exits Corrupt mode, turns off the master switch and unregisters the hotkey. See the exit flow below.
- **Hide and recall**: the global hotkey shows or hides the bar, and pressing `Esc` twice within 700 milliseconds while idle also hides it. Hiding only puts the bar away; the mode, hotkey and model settings stay active, and voice listening pauses while the bar is hidden and no task is running. Press the hotkey to bring it back.

## Send instructions and use voice

Typed instructions suit precise actions, for example “maximize the current window, move the pointer to the search field and type sample text, but do not press Enter yet.” The model reads the latest screenshot and clicks at real screenshot coordinates; multi-step actions on one screen are batched into a desktop plan.

Complete deterministic instructions for scrolling, quantified scrolling, explicit-coordinate pointer moves, paging, tab switching, page zoom, play/pause and relative volume changes use a local fast path with no screenshot or model call. Compound requests, controls that need locating, state-dependent operations and risky actions still use the model. `confirm_all` keeps per-action approval, while `dry_run` only plans. Models that stream tool calls can execute each complete action before the full reply arrives, without running the same call twice. When the user explicitly requests exactly one action, the turn finishes as soon as that input is applied; repeated waits stop when the screen stays unchanged.

Voice input needs a usable speech model:

- **Full-duplex voice (on by default)**: listens continuously while the bar is visible or a task is running, and the drag handle shows a blue waveform. Speaking during a running task or a spoken reply only stops the spoken reply so the microphone can hear the voice; the current task keeps running. While a task runs, only explicit stop or cancel phrases such as “stop”, “cancel”, “停止” or “取消” interrupt it; during a confirmation prompt all other speech is ignored. Other speech passes local classification first: clear commands are queued in arrival order (up to 8 entries, oldest dropped on overflow) and merged with line breaks into one instruction after the current turn ends; background chatter is ignored; uncertain speech is checked by the decision model picked in role routing (or the brain model when left blank) only when **Semantic check for voice during tasks** is on, and queued only if accepted. When queued speech exists, no spoken reply is played for the finished turn; clicking Stop clears the queue and drops any unfinished semantic check. Turning full-duplex voice off stops automatic microphone capture; with **Allow manual voice recognition (F3 shortcut)** on you can still click the voice button or press `F3` for one-shot recognition, otherwise keyboard input is used.
- **Manual voice recognition (F3 shortcut)**: off by default. When on, it applies while full-duplex voice is off: click the voice button on the bar or press `F3` to start a single recording; click/press `F3` again or pause speaking for about 1.2 seconds to stop and transcribe. The transcript follows **Submit voice input automatically**. Pressing `F3` while the bar is hidden shows the bar first. With full-duplex voice on, the voice button and `F3` pause or resume continuous listening. The switch registers a system-wide `F3` shortcut; turn it off if another app needs `F3`.
- **Semantic check for voice during tasks**: off by default. When on, uncertain speech during a running task gets one check by the selected model (the semantic check model in role routing, or the current brain model when blank) and is queued only if the model decides it addresses the assistant. When a decision model is configured (model type **Decision model**, provider `laya`, endpoint such as `http://127.0.0.1:8000`), it uses Laya's `/v1/systemone` interface and picks among `command`, `ignore` and `uncertain`.
- **Submit voice input automatically**: when on, every transcript that passes the wake word gate and is not background chatter or filler words is sent automatically; when off, valid transcripts return to the field for editing and manual sending.
- **Early execution for idempotent actions**: a 250 ms speculative transcript can execute a whitelisted action such as zoom reset before the utterance is final. At 600 ms, the committed transcript is deduplicated by utterance ID and action fingerprint. Clicks, typing, scrolling and risky actions still wait for the final transcript; more speech, Stop or a correction invalidates the speculative result.
- **Wake word**: when set under **Interaction and confirmation**, only speech starting with a wake word is processed. See **Wake word and extra prompt** in the [Corrupt mode overview](topic:corrupt-index).
- **Speak replies aloud**: when enabled, the default text-to-speech model from **Settings → Models** reads the final reply aloud. Without a TTS model, nothing is spoken.

## Confirmation, takeover and stopping a task

- **Risk confirmation**: the default `standard` mode shows a confirmation area for sending, deleting, paying, submitting and other risky actions, with **Allow once**, **Allow for session** and **Skip**. `confirm_all` asks for every desktop action; `dry_run` only plans and performs no mouse or keyboard action.
- **Stop the current task**: click the red stop button on the bar, or press `Esc` twice within 700 milliseconds. A double `Esc` stops the current task while one is running and hides the bar while idle. A single `Esc` clears the draft and records a key press without stopping the task.
- **Manual takeover**: with **Pause on manual input** on, real manual mouse or keyboard input stops running plans and click loops so they do not fight the user for the desktop.
- **Execution limits**: **Max model calls per instruction**, **Max steps per plan**, **Click loop max duration** and **Click loop max clicks** under advanced settings bound each instruction. Defaults are 40 calls, 12 steps, 30000 ms and 300 clicks. Reaching a limit stops further execution.
- **Results and logs**: the bar does not show long replies. Progress and results go to **Settings → Corrupt → Runtime log**. The log lists recent instructions, tool calls, model output, status and errors, keeps the latest 200 entries, and has a **Clear log** button.

![Runtime log and advanced settings at the bottom of Corrupt settings in Desktop, with an empty-log hint to start the bar and send an instruction](art/guide-desktop-corrupt-log.png)
*Runtime log and advanced settings: check the log for sent instructions, tool calls and blocked confirmations; execution limits, locator, verification and self-test live under advanced settings.*

## Exit Corrupt mode

![Corrupt settings after clicking the bar exit button: Enable Corrupt mode is off, status is not running and Start input bar is disabled](art/guide-desktop-corrupt-exit.png)
*After exit: the master switch is off, status returns to not running and the hotkey is unregistered. Role routing and other settings stay, so the next run only needs the switch on again.*

1. Click **X** at the far right of the bar, or show the bar again with the hotkey and click X.
2. Exiting immediately stops the running task and voice listening, closes the bar, unregisters the global hotkey and the manual voice `F3` shortcut, turns off **Enable Corrupt mode** and brings the main window back from the tray.
3. Settings show the switch off, status **Not running** and **Start input bar** disabled. Model choices, hotkey, wake word, extra prompt, interaction and execution limits are kept.
4. Next time, turn on the master switch and use the hotkey or **Start input bar**.

## Troubleshooting

- **The input bar says no speech recognition model is configured**: add a **Speech recognition** model in **Settings → Models**, then select it under speech in **Settings → Corrupt → Role routing** or make it the default ASR. Setting speech to **Disable voice** turns microphone listening off.
- **Sending reports the default model does not declare vision support**: the brain language model has no vision support. Switch to a vision-capable model or enable **Supports vision** in advanced model settings.
- **The global hotkey does nothing**: make sure it includes a modifier and is not taken by another app, or use **Start input bar**. If `F3` does nothing with full-duplex voice off, check that **Allow manual voice recognition (F3 shortcut)** is on and that another app is not using `F3`.
- **Speaking does nothing after setting a wake word**: make sure the speech starts with the wake word and separate multiple wake words with commas, enumeration commas or semicolons. Speech without a wake word or classified as background chatter is only written to the runtime log and is not submitted.
- **An edited extra prompt has no effect yet**: a running task keeps its old thread. When it finishes, the next idle instruction starts a new Corrupt thread with the new extra prompt.
- **Speech does nothing during a task**: while a task runs, only stop or cancel phrases interrupt it; clear commands wait in the queue until the current action finishes; uncertain speech is checked by the model only when **Semantic check for voice during tasks** is on; other speech is logged and ignored.
- **The input bar disappears**: press the global hotkey. Pressing `Esc` twice while idle also hides the bar and pauses voice listening when no task is running. If you clicked X, the master switch is off; turn it on again in **Settings → Corrupt**.
- **A task stops midway**: check whether manual mouse or keyboard input triggered the pause, whether an execution or step limit was reached, or inspect errors and confirmation entries in the runtime log.
