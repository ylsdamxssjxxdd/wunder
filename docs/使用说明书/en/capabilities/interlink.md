---
title: Interlink permissions and limits
nav_title: Permissions and security
summary: Administrators grant access per device. Users decide whether to share. Signing in, being connected and having permission to act are distinct states.
updated_at: 2026-12-16
---

# Interlink permissions and limits

To [use Cloud threads locally](../interlink/local-device.md), just sign in. To [operate a local device from Cloud](../interlink/cloud-control.md), the device must share its workspace, the user must allow connections in Cloud and the administrator must grant the required permissions.

## Check device grants as an administrator

1. In Admin, open **User management → Devices**. Filter by user ID and check the device name and type. Review sign-in and connection status separately.
2. For viewing, check **Device summary**, **Workspace and thread index** and **Read files and threads**. To start threads or send messages, also check **Control threads**. Direct binary reads and file changes require **Read binary files** and **Modify files** respectively.
3. Click **Save grants** and confirm. If an administrator disabled interlink for the device, verify the request before choosing **Enable tunnel**. After reconnection, ask the user to refresh [My devices](../interlink/devices.md) and check access.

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
