---
title: System Architecture
summary: Desktop, Android, Cloud, CLI, and Server share one core and engine; messages follow a fixed path, views are bounded, interfaces are unified, and runtime defaults are documented.
updated_at: 2026-12-15
---

# System Architecture

Desktop, Android, Cloud, CLI, and Server share the same core and engine; they differ in access layer and runtime form. Execution happens inside sessions, and the interface reads paged display views with byte budgets.

<figure class="docs-preview-hero">
  <img src="/docs/images/wunder-architecture.png" alt="wunder layers: local and cloud forms share one engine, which depends on the core">
  <figcaption><strong>Layers</strong>: local forms call the shared engine in-process; Cloud and Admin reuse the same engine through the Server; the engine depends on the core, and storage and runtime are provided in place by each form.</figcaption>
</figure>

## Forms and delivery

| Form | Delivery | Interface |
| --- | --- | --- |
| Desktop | Desktop app; the engine runs in the local process and is called directly in-process, without opening a local HTTP port | Native UI compiled into the app |
| Android | APK; the engine runs in the local process and is called in-process | Native UI reusing Desktop components |
| Cloud | Web app whose build artifacts are served read-only by a separate web service, not hosted by Server itself | Single-page app |
| CLI | Command-line program; when the terminal is unsuitable it degrades to one-shot execution instead of opening the full-screen UI | Terminal UI |
| Server | Server process that mounts Admin and a few static directories | Admin, with no build step |

## Request path

From submitting a message to persisting the final reply, the order is fixed:

1. The chat channel accepts the request and handles submit, resume, observe, cancel, and approval.
2. The session runtime decides whether to run now or queue; this is the only decision point between assignment and queuing.
3. A user round is allocated idempotently; user input is written to the session record only here.
4. The system prepares context, visible tools, and the system prompt; an existing thread's prompt stays frozen.
5. The main loop starts: each model call increments the model round.
6. Tool calls pass policy, approval, timeout, and budget checks before dispatch.
7. The final reply lands on the visible output item of the current model round; repeated refreshes do not append duplicate bubbles.
8. Realtime events are written to durable storage before subscribers are notified.

Session status queries and the runtime that actually executes a task are separate records. In-process wake signals only speed things up; multiple instances converge by polling. Hooks before and after tool execution are off by default and are not part of the default chain.

## Data and storage

Thread logs, sessions, workspaces, memory fragments, and other records are grouped by purpose, and the engine depends only on a unified storage interface. Without database configuration it uses SQLite; with configuration it can use PostgreSQL.

The database schema is filled in at startup: table creation is idempotent, new columns are detected and added at startup, and upgrades do not require versioned migration scripts.

## Bounded views

The interface reads bounded display views, not a complete history snapshot:

| View | Per page | Page cap | Response budget |
| --- | --- | --- | --- |
| Chat (one row per user round) | 12 | 20 | 128 KB |
| Thread trajectory (per entry) | 80 | 100 | 192 KB |
| Body chunks | 8 KB per chunk | — | Fetched on demand |

Writes generate projections and truncated previews; when a projection is not ready the system falls back to a bounded window over the source table. Background rebuilds use no more than 1% of idle cycles, and change pushes fetch 200 entries at a time. The accounting that tracks history usage and computes context-compression budgets is separate from the paging views.

## External interfaces

| Surface | Behavior |
| --- | --- |
| HTTP | Everything lives under the `/wunder/*` prefix, and errors come from one response format |
| WebSocket | Six channels: chat, core request, gateway, interlink tunnel, interlink remote observer, and world/LAN |
| Gateway | Handles access registration, targeted RPC, and presence broadcast; the only transport is `/wunder/gateway/ws` |
| Channels | Adapter registry; inbound uses a bounded queue, outbound uses a durable outbox with backoff retry |
| Interlink | A local node only makes outbound connections; one tunnel carries three planes; capabilities have four levels, and the default device capability set excludes the highest automatic-execution level |
| MCP | Enabling Sync Interface in Admin exposes `/wunder/sync/mcp` with a dedicated token; external MCP servers are registered in configuration |

## Runtime defaults

| Item | Default |
| --- | --- |
| Server listen address | `0.0.0.0:8000`, overridable by environment variable or configuration |
| Active session cap | 300, unlimited for administrators |
| Session lock | 120-second timeout, 5-second heartbeat |
| Model and tool timeout | 120 seconds each |
| Model-round cap | 1000 for non-administrators |

## Boundaries

- The Cloud page is served by a separate web service; Server hosts only Admin and a few static directories.
- Clients do not fetch full history; chat and trajectory use paged views, and long bodies are fetched in chunks.
- Desktop calls the engine natively in-process by default; the standalone compatibility bridge serves existing clients only.
- Swarm orchestration has been removed from the engine and scheduling surface; the only collaboration form is the subagent.

Related pages: [Sessions and Rounds](sessions-and-rounds.md) and [Tool System](tools.md).
