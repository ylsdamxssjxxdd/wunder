---
title: CLI Deployment
nav_title: Install the CLI
summary: Installation, launch options, data locations and first checks.
updated_at: 2026-12-15
---

# CLI Deployment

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

See [Desktop Runtime](desktop-runtime.md) for shared supplements, [CLI Interface](cli-ui.md) for the terminal UI and [CLI Usage](cli-usage.md) for commands and workflows.
