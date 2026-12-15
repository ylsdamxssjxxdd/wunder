---
title: CLI Interface
nav_title: Terminal controls
summary: Layout, shortcuts, thread center and trajectory view.
updated_at: 2026-12-15
---

# CLI Interface

The CLI is a keyboard-first full-screen terminal UI: session title and workspace at the top, conversation and tool output in the middle, composer and status bar at the bottom. It shares the engine with the desktop app, so models, tools, skills and session data are the same.

## Main screen

<img src="/docs/images/guide-cli-tui.png" alt="wunder CLI: slash command list and composer">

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

<img src="/docs/images/guide-cli-trajectory.png" alt="wunder CLI trajectory view: lane timeline, ledger and details">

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

See [CLI Runtime](cli-runtime.md) for configuration, permissions and troubleshooting, and [CLI Usage](cli-usage.md) for subcommands and slash commands.
