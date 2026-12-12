---
title: Multi-Device Interlink
summary: Device states after signing in to the Server, the workspace shadow projection, tiered approval for cross-device control, and the drop and permission boundaries.
updated_at: 2026-12-12
---

# Multi-Device Interlink

Desktop and Android are first of all local workbenches that run offline. After signing in to the Server you can reach cloud agents and threads without opening a local port; once the user enables local sharing, Cloud can go through the Server relay to view and operate that device's workspaces and threads within the granted scope. The CLI exposes the same ability for hands-on and scripted use.

## Access a local device from Cloud

1. On the target Desktop or Android device, open Settings → Account. Sign in to the same Server and account as Cloud. Stop here if you only want to use cloud threads on the device.
2. Turn on **Allow remote local access** to share a device summary only. To let Cloud read files and threads, also turn on **Share workspace and threads**. Keep the app running and online.
3. In Cloud, select the device at the top of the sidebar, then a workspace. Open a thread or use **+** next to the workspace to create one. Approve the request on the target device. Creating a thread and sending a message require separate approvals. You can cancel while waiting.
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
| Cloud controls local | Queries, session control, workspace writes and tool execution are opened in tiers; sensitive ones go through a local human-in-the-loop approval and are audited |
| Local controls Cloud | Desktop, Android and the CLI treat Cloud as a peer node: switch device, browse Cloud threads, send messages, read the event stream |
| Several devices | My devices lists Desktop, Android and CLI devices, not browser sessions. Signing in does not mean the tunnel is online |

## Entry points

| Form | Entry |
| --- | --- |
| Desktop | Settings → Account for local sharing; sidebar to switch between local and cloud work; local approval dialog |
| Android | Settings → Account for local sharing; sidebar for cloud threads. The file pane is local only. Other devices show status only; operate them from Cloud |
| Cloud | Switch devices at the top of the sidebar. Workspaces, threads and files follow the selection. Settings → My devices manages access and stored shadows |
| Admin | User management → Devices shows sign-ins and connections separately. Set grants or disable access here. Remote file changes require the Modify files grant |
| CLI | `cloud` subcommands: `devices`, `ws`, `threads`, `thread`, `send`, `watch`, `audit`, `approve`; `cloud status` summarises tunnel, pending approvals, other devices and usage |

## Tiers and approval

| Tier | Operations | Approval |
| --- | --- | --- |
| Read-only | device summary, shadow refresh, workspace list / search / read, thread list and detail | none |
| Read-only (binary) | reading binary files | none, audited |
| Session | create thread, send message, cancel, answer | local approval when acting on a local device; account auth when acting on your own cloud thread |
| Workspace write | write, mkdir, move, copy, delete | forced, cannot be lowered |
| Execution | allow-listed command exec, spawning subagents | forced, disabled by default in the device capability set, can be enabled |

Workspace writes back up first to `workspace/.interlink_backup/<command id>/` (last 50 generations) and report checksums before and after. Execution is off by default and approvals are never remembered.

## Boundaries

- **No public entry**: a reverse tunnel; the local side only makes an outbound connection and never listens.
- **Least capability**: local sharing is off by default. Summary-only access does not allow file or thread reads.
- **Stop sharing**: disabling interlink does not sign you out or delete earlier directory snapshots. To remove them, stop sharing first, then clear the shadow in My devices.

## Drops and recovery

Desktop reconnects with backoff. While the Server stays up, an unsent bounded queue is delivered after reconnect; commands already sent, running or awaiting approval fail explicitly when the old connection ends, so nothing runs twice.

After a Server restart, leftover commands settle as "server restarted" instead of waiting forever; command bodies are not persisted, so parameters are never rebuilt from a summary and writes are never redone automatically. Queries can be reissued; verify the actual result before reissuing a write.

## What it deliberately does not do

- Local and cloud threads are not merged: this is remote operation, not sync.
- No full workspace mirroring or two-way sync, only metadata projection plus on-demand pulls.
- No graphical remote control; the granularity stops at the engine and file APIs.
- No NAT traversal; all traffic is relayed by the Server, and Desktop and the CLI never talk to each other directly.

Remote reads return up to 256 KiB inline, with bounded chunking beyond that; direct Cloud execution has no device data channel, so larger reads and writes must be split. Cloud offers no binary upload, archive or batch file operations.
