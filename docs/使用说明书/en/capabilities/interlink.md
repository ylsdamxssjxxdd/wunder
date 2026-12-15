---
title: Interlink
summary: Device status after signing in to the Server, workspace shadow projection, capability grants for cross-device control, disconnect recovery, and permission boundaries.
updated_at: 2026-12-15
---

# Interlink

Desktop and Android are offline-capable local workbenches first. After signing in to the Server, they reach Cloud agents and threads without opening a local port. Once the user explicitly enables local sharing, Cloud can view and operate that device's workspaces and threads through the Server relay, within the granted scope. The CLI offers the same capability for manual and scripted use.

Use these entry points when accessing a local workspace, thread, or file from Cloud or another device. To use Cloud threads on the local machine only, sign in to the same account; local sharing can stay off.

## First access from Cloud

1. On the target Desktop or Android device, open Settings → Account and sign in to the same Server with the same account. Stop here if you only need Cloud threads locally.
2. Turn on "Allow remote access to this device" to share only the device summary. To let Cloud read files and threads, also turn on "Share workspaces and threads". Keep the target device running and online.
3. In Cloud, select the device at the top of the sidebar, then choose a workspace. Open an existing thread to view it, or click "+" next to a workspace to create one. Interlink actions and remote thread turns no longer wait for per-item confirmation on the device; the target device can still stop a thread at any time.
4. If access fails, refresh under Settings → My devices in Cloud and check the connection and interlink switches. If it says an administrator disabled interlink, contact the administrator; if the device is offline, check the two switches on the target device first.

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
| Admin | User Management → Device Interlink shows login and connection status, adjusts capability ceilings, or disables interlink. Remote file changes require "Modify files" to be allowed first. |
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
- **Stop sharing**: Disabling interlink does not sign out or delete uploaded directory summaries. To delete them, stop sharing first, then choose "Clear Cloud shadow" under My devices.

## Disconnects and recovery

Desktop reconnects with backoff. While the Server process keeps running, queued commands that have not been sent are delivered after reconnect; commands already sent or running fail explicitly when the old connection ended, avoiding duplicate operations.

After a Server restart, leftover commands are settled in batches as "server restarted" instead of staying pending indefinitely. Command bodies are not persisted, so parameters are not rebuilt from summaries and writes are not retried automatically. Queries can be restarted; for writes, verify the actual result before retrying.

## Boundaries

- Local and Cloud threads are not merged: interlink is remote operation, not data synchronization.
- Workspaces are not fully mirrored or bidirectionally synced; there is a metadata projection plus on-demand fetch.
- No graphical remote desktop; control stops at the engine and file interfaces.
- No NAT hole punching; all traffic goes through the Server relay, and Desktop and CLI do not connect directly to each other.

Remote file reads return inline results up to 256 KiB; larger files use bounded chunks. Direct Cloud execution has no device data channel, so reads or writes beyond that size must be split. Cloud does not offer binary upload, archive, or batch file operations.
