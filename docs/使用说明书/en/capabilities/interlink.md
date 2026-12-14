---
title: Multi-Device Interlink
summary: Device states after signing in to the Server, the workspace shadow projection, capability grants for cross-device control, and the drop and permission boundaries.
updated_at: 2026-12-12
---

# Multi-Device Interlink

Desktop and Android are first of all local workbenches that run offline. After signing in to the Server you can reach cloud agents and threads without opening a local port; once the user enables local sharing, Cloud can go through the Server relay to view and operate that device's workspaces and threads within the granted scope. The CLI exposes the same ability for hands-on and scripted use.

## Access a local device from Cloud

1. On the target Desktop or Android device, open Settings → Account. Sign in to the same Server and account as Cloud. Stop here if you only want to use cloud threads on the device.
2. Turn on **Allow remote local access** to share a device summary only. To let Cloud read files and threads, also turn on **Share workspace and threads**. Keep the app running and online.
3. In Cloud, select the device at the top of the sidebar, then a workspace. Open a thread or use **+** next to the workspace to create one. Interlink operations and remote thread turns no longer wait for per-operation approval on the device. The device can still cancel a thread at any time.
4. If you cannot enter the workspace, refresh Settings → My devices in Cloud. Check the connection and the device switch. If an administrator disabled access, contact them. If the device is disconnected, check both local switches.

**Upgrading:** Earlier sessions could not distinguish automatic sharing from explicit consent. Choose your sharing level again on the device. Turning local access off and back on starts with a summary only. Previously disabled Server records remain disabled until an administrator re-enables them.

## Three states, not one

| State | Meaning |
| --- | --- |
| Signed in | Cloud resources are reachable |
| Tunnel online | The device is connected, but may share only a summary |
| This operation is authorized | The specific write or exec is allowed |

An operation must be allowed by local sharing, the user's switch in Cloud and the administrator's grants. Re-enabling access in Admin does not override a user's decision to turn it off. Changing grants triggers a reconnect.

## Device states

`online` (idle), `busy` (running), `away` (online but idle for a while), `reconnecting`, `offline`. The Server records the signed-in session, the tunnel connection and the available capabilities separately, so the three can disagree.

## Capabilities

| Capability | What it means |
| --- | --- |
| Mutual workspace view | A local workspace appears in Cloud as a shadow projection of metadata (thread index, directory summary, scheduled tasks, usage); file contents are not mirrored and are pulled on demand over the tunnel |
| Cloud controls local | Interlink operations and remote thread turns need no per-operation approval; local sharing, Admin capability grants and local tool permissions still apply, and actions are audited |
| Local controls Cloud | Desktop, Android and the CLI treat Cloud as a peer node: switch device, browse Cloud threads, send messages, read the event stream |
| Several devices | My devices lists Desktop, Android and CLI devices, not browser sessions. Signing in does not mean the tunnel is online |

## Entry points

| Form | Entry |
| --- | --- |
| Desktop | Settings → Account for local sharing; sidebar to switch between local and cloud work; view and cancel local threads |
| Android | Settings → Account for local sharing; sidebar for cloud threads. The file pane is local only. Other devices show status only; operate them from Cloud |
| Cloud | Switch devices at the top of the sidebar. Workspaces, threads and files follow the selection. Settings → My devices manages access and stored shadows |
| Admin | User management → Devices shows sign-ins and connections separately. Set grants or disable access here. Remote file changes require the Modify files grant |
| CLI | `cloud` subcommands: `devices`, `ws`, `threads`, `thread`, `send`, `watch`, `audit`, `approve`; `cloud status` summarises tunnel, pending approvals, other devices and usage |

## Capabilities and approval

| Tier | Operations | When Cloud controls the local device |
| --- | --- | --- |
| Read-only | device summary, shadow refresh, workspace list / search / read, thread list and detail | none |
| Read-only (binary) | reading binary files | none, audited |
| Session | create thread, send message, cancel, answer | no per-operation approval; remote thread turns temporarily use full-auto approval mode |
| Workspace write | write, mkdir, move, copy, delete | no per-operation approval; the matching Admin capability grant is still required |
| Execution | allow-listed command exec, spawning subagents | no per-operation approval; the matching Admin capability grant is still required |

Full-auto approval and execution policy apply only to each remote thread turn and do not change local agent settings. A thread can use only tools and capabilities already granted by the device and Admin; command allow-lists, path checks and workspace-write backups remain in force. Workspace writes back up first to `workspace/.interlink_backup/<command id>/` (last 50 generations) and report checksums before and after. Execution capabilities remain disabled by default and must be explicitly granted by Admin.

## Boundaries

- **No public entry**: a reverse tunnel; the local side only makes an outbound connection and never listens.
- **Least capability**: local sharing is off by default. Summary-only access does not allow file or thread reads.
- **Stop sharing**: disabling interlink does not sign you out or delete earlier directory snapshots. To remove them, stop sharing first, then clear the shadow in My devices.

## Drops and recovery

Desktop reconnects with backoff. While the Server stays up, an unsent bounded queue is delivered after reconnect; commands already sent or running fail explicitly when the old connection ends, so nothing runs twice.

After a Server restart, leftover commands settle as "server restarted" instead of waiting forever; command bodies are not persisted, so parameters are never rebuilt from a summary and writes are never redone automatically. Queries can be reissued; verify the actual result before reissuing a write.

## What it deliberately does not do

- Local and cloud threads are not merged: this is remote operation, not sync.
- No full workspace mirroring or two-way sync, only metadata projection plus on-demand pulls.
- No graphical remote control; the granularity stops at the engine and file APIs.
- No NAT traversal; all traffic is relayed by the Server, and Desktop and the CLI never talk to each other directly.

Remote reads return up to 256 KiB inline, with bounded chunking beyond that; direct Cloud execution has no device data channel, so larger reads and writes must be split. Cloud offers no binary upload, archive or batch file operations.
