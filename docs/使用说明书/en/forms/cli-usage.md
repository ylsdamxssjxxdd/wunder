---
title: CLI Usage
nav_title: Usage
summary: CLI usage: subcommands, slash commands and keys, plus what only the CLI can do.
updated_at: 2026-11-14
---

# CLI Usage

## Usage

### Subcommands

| Subcommand | Alias | What it does |
| --- | --- | --- |
| `exec` | `e` | run one agent task non-interactively; `--json` gives a JSONL event stream |
| `resume` | — | resume a previous session |
| `trajectory` | — | view, search and export thread trajectories (JSON, bidirectional cursors) |
| `tool` | — | run a built-in / MCP / skill tool directly |
| `mcp` | — | manage local MCP servers |
| `skills` | — | manage the current user's local skills |
| `config` | — | read and change runtime configuration |
| `stress-thread` | — | generate a synthetic local thread for rendering stress |
| `doctor` | — | diagnose the local runtime |
| `cloud` | — | manage the local cloud connection and device interlink |
| `completion` | — | generate shell completion |

### Slash commands

The palette and `/help` show each command with a one-line description and no argument grammar: a command that needs a value takes it after the name (`/rename new title`), and multi-field setup such as `/model add` asks one field at a time.

22 in total: `/help` `/status` `/resume` `/trajectory` `/new` `/clear` `/model` `/permissions` `/plan` `/goal` `/edit` `/init` `/attach` `/diff` `/review` `/skills` `/rename` `/compact` `/mcp` `/config` `/exit` `/quit`.

There are **no** `cloud`, `cron`, `channel`, `memory` or `knowledge` slash commands: `cloud` is a subcommand, and the other four have no management UI in the CLI.

### Keys

| Key | Action |
| --- | --- |
| `/` | open the command palette |
| `Enter` | send |
| `!` | run a shell command |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | newline; `Shift+Enter` needs a terminal that reports modified keys (VS Code, kitty, WezTerm, foot); use `Alt+Enter` or `Ctrl+J` in VTE terminals |
| `Tab` | completion |
| `@` / `#` / `$` | mention a file / skill / tool |
| `Ctrl+V`, drag and drop | attach an image or file |
| `Alt+,` / `Alt+.` | lower / raise reasoning effort |
| `Ctrl+R` | search input history |
| `↑` | pull the newest queued message back for editing; browse input history when no message is queued |
| `Ctrl+S` | interrupt the current turn and dispatch the oldest queued message when a draft or queued input exists |
| `Ctrl+G` | external editor |
| `Ctrl+O` | copy the last reply |
| `Ctrl+T` | full transcript |
| `Ctrl+L` | clear the screen and start a new session |
| `Esc` | interrupt the current turn; clear the draft when idle |
| `F4` | switch mouse mode (capture ↔ native) |
| `←` | focus the task center from an empty composer; wide terminals keep tasks on the left and chat on the right |
| `Enter` in the task center | open the selected task, or load the next page when “Show more” is selected |
| `→` in the task center | focus chat while keeping the task dock visible |
| `Esc` / `q` in the task center | close the task center and restore the full chat |
| `?` | shortcut panel |
| `Ctrl+C` | quit |

The task center groups tasks by working directory, with the path and loaded-task count in each heading. It loads 20 tasks initially; press `End` to select “Show more” and Enter to load 20 more, up to 200 loaded tasks. Switching to a thread in another directory reports the change and applies the destination to model tools, `!` commands, file completion and Git status.

## CLI-only and missing

- **Only the CLI**: the `exec --json` script contract, the full `cloud` subcommand set, `doctor`, `stress-thread`, `completion`, and running `tool` / `mcp` / `skills` outside the agent loop.
- **Not in the CLI**: scheduled tasks are switched off (old tasks stay visible, new ones are never queued); channels, knowledge base, long-term memory and companions have no management UI; no voice input, no UI screenshot attachments (desktop control still returns its own captures to the model), no tray or global hotkey; the host is already a terminal, so there is no interactive terminal panel.
