---
title: CLI Runtime
nav_title: Check the runtime
summary: Launch modes, config layers, permissions and troubleshooting.
updated_at: 2026-12-15
---

# CLI Runtime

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
- No admin panel or server governance UI; use [Admin Deployment](admin-deploy.md) for multi-user governance.
- No dedicated cron slash command, but the engine's scheduled-task tool is available when enabled, and its data is shared with the desktop app.

See [CLI Deployment](cli-deploy.md) for setup, [CLI Interface](cli-ui.md) for the TUI and [CLI Usage](cli-usage.md) for commands and workflows.
