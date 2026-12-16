---
title: CLI Usage
nav_title: Usage
summary: Subcommands, slash commands, script output and common workflows.
updated_at: 2026-12-16
---

# CLI Usage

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

`share` sets local sharing: `off` disables access, `summary` shares status only and `full` allows workspace and thread access within the granted scope. Authorized operations from Cloud do not prompt individually on the device. See [Interlink permissions](../capabilities/interlink.md).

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
- Multi-user governance, update publishing and debug panels live in the admin console; see [Admin Deployment](admin-deploy.md) and [Admin Usage](admin-usage.md).

See [CLI Deployment](cli-deploy.md) for startup and paths, [CLI Runtime](cli-runtime.md) for config and permissions, and [CLI Interface](cli-ui.md) for keys and views.
