---
title: Admin Usage
nav_title: Usage
summary: Initialization, governance, releases, debugging and operating limits.
updated_at: 2026-12-16
---

# Admin Usage

The console is for administrators and unit leaders: it configures global models, organizations, accounts, preset agents, tools and client releases. Chat happens in the desktop app, cloud frontend or CLI. The workflows below are ordered as you would perform them.

## First-time setup

1. **Sign in** at the [Admin address](admin-deploy.md) from a restricted network using the procedure provided by your operator.
2. **Configure models**: Models → Add, pick a model type (LLM / Embedding / ASR / TTS / Image / Video) and provider, fill endpoint, key and model name, save, enable, then Set Default on the chat LLM. Without a default LLM, user chat cannot start.
3. **Create org units and accounts**: in Org Units create a root unit and children (max depth 4); in User Accounts create users with unit and preset, or batch import an Excel file. Enable Allow user registration under System Settings → Security if self-service signup is needed.
4. **Configure a preset agent**: Preset Agents → Add, set name, description, system prompt, default model, visible units, tools and approval mode; optionally set avatar, preset questions, scheduled-task templates and channel accounts. Confirm one preset is the default.
5. **Check tools and prompts**: Tool Manager for built-in tools, MCP, knowledge base, skills and unit visibility; System Prompts to select a template pack and preview the built prompt.
6. **Review system settings**: log level, monitor event limits, command/path allow-lists, CORS, OnlyOffice, draw.io, RAGFlow and Firecrawl. Watch the Immediate vs Restart badges.
7. **Publish a system message** (optional): fill title and body, check Push to users on sign-in, then Save and push.

## Accounts and organizations

To grant file or thread access to a signed-in device, open **User management → Devices** and follow [Interlink permissions](../capabilities/interlink.md).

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
- **No separate process or database**: see [Admin Deployment](admin-deploy.md) and [Admin Runtime](admin-runtime.md) for deployment and troubleshooting, and [Admin Interface](admin-ui.md) for each panel.
