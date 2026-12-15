---
title: Admin Interface
nav_title: Console panels
summary: Four groups and 20 governance and debugging panels.
updated_at: 2026-12-15
---

# Admin Interface

The admin console is the server's governance and debugging backend for administrators and unit leaders; chat happens in desktop, cloud or CLI. The left sidebar has four collapsible groups, the right side shows the active panel, and logout stays at the bottom.

<img src="/docs/images/guide-admin-overview.png" alt="wunder Admin Internal Status panel and four navigation groups">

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

<img src="/docs/images/guide-admin-updates.png" alt="wunder Admin Online Updates: release directory, published releases and new release entry">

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

<img src="/docs/images/guide-admin-tools.png" alt="wunder Admin Tool Manager: built-in tools plus MCP, knowledge, skills and visibility entries">

*Figure 3: Tool Manager. The top entries switch between Built-in Tools, MCP Servers, Knowledge Base, Skills and Visibility.*

- **Built-in Tools**: list and toggle built-in tools (plan, questions, scheduled tasks, memory, execute command, command session, files, search, read image/audio, skills, browser, etc.). Refresh Tools reloads the list. Disabled tools disappear from the model.
- **MCP Servers**: add/edit/delete, import JSON, refresh all, connect/test, enable all/none of a server's tools. Fields include name, display name, endpoint, transport, description, headers JSON, enabled and packaged as one tool (the model sees one aggregate MCP tool with list/get/call inside).
- **Knowledge Base**: types are literal, vector and RAGFlow. A vector base requires an embedding model; the dialog exposes chunking and retrieval options (Top K, score threshold, chunk method/size/overlap/delimiter, layout recognition, etc.). Upload documents, edit Markdown online, rebuild embeddings or test retrieval; add/edit/delete bases.
- **Skills**: reads skills from the skill directory; enabled skills are injected into the system prompt. Add skills from `.zip`, `.skill`, `.rar`, `.7z`, `.tar`, `.tgz`, `.tar.gz`, `.tbz2`, `.tar.bz2`, `.txz`, `.tar.xz` (some formats need local extractors), export, refresh, delete and edit files. Built-in skills are read-only.
- **Visibility**: list open tools and choose which org units can see each one. Checking a parent selects descendants; save applies.

**System Prompts**: select a template pack, set active, create or delete packs; enter `user_id` to refresh preview and build time. Edit and save section files on the left/center; the built prompt previews on the right. Changes affect new threads, not frozen existing threads.

### Debug

**Debug Panel (Request Debug)**: set `user_id`, optional `session_id` and model at the top; History opens previous runs. Enter a question and send/stop; extra buttons compact context, start a new session or upload attachments. The lower-left pane is the user workspace directory (refresh, clear, upload, download all, usage and files); the right side is a trajectory view (time/tokens/turns/calls tabs, full-text search, export log). Long Conversation Stability runs a multi-step preset with streaming, new-session and tool-locking options. Figure 4 shows the initial state.

<img src="/docs/images/guide-admin-debug.png" alt="wunder Admin Request Debug: question input, workspace files and trajectory view">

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

See [Admin Usage](admin-usage.md) for task workflows, [Admin Deployment](admin-deploy.md) for login and deployment, and [Admin Runtime](admin-runtime.md) for runtime behavior and troubleshooting.
