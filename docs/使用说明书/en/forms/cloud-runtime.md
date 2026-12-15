---
title: Cloud Runtime
nav_title: Cloud runtime
summary: Services and containers behind the Cloud, ports and storage, resource floor and browser requirements.
updated_at: 2026-12-15
---

# Cloud Runtime

The Cloud is a workbench in a browser and is not a process of its own: a dedicated web container serves the pages read-only, while data, model calls and tool execution live on the Server. Its runtime is therefore one Server deployment.

## What it is made of

| Service / container | Default port | Role |
| --- | --- | --- |
| Server `wunder-server` | 18000 | Agent scheduling, tool execution, model calls, `/wunder/*` APIs and Admin pages |
| Cloud pages `wunder-nginx` | 18001 (mapped to container port 80) | Serves the frontend static files and proxies `/wunder` (including WebSocket) and `/docs` to the Server |
| Frontend build `wunder-frontend` | none | Builds `frontend/dist` at startup and exits; it does not run permanently |
| Sandbox `wunder-sandbox` | 9001 (inside the container network) | Isolated environment for commands and code; not published on the host |
| PostgreSQL | 5432 (localhost only) | Business data; small single-host setups may use SQLite |
| OnlyOffice | 18080 | Online editing for Word, spreadsheets and presentations |
| draw.io | 18081 | Online editing for flowcharts |
| extra-mcp | 18004 | Extra MCP service entry |

Ports can be overridden with environment variables: `WUNDER_HOST` / `WUNDER_PORT` for the Server and `NGINX_PORT` for the Cloud pages; the other services expose their port variables in the compose files. When changing the Server port, update the web container's proxy upstream and the access URLs as well.

## Resource floor

- At least 4 GB of free memory. The Server, database, sandbox and document services run together; when OnlyOffice, draw.io and browser automation are enabled at the same time, size memory to the actual load — the headroom decides whether concurrent work queues.
- Disk follows workspace files, uploads and knowledge data, OnlyOffice data and browser caches. Leave room for building images and frontend assets on the first start as well.
- Timezone defaults to `Asia/Shanghai`; edit `TZ` in the compose file for another timezone.

## Database

PostgreSQL 16 starts with compose by default. Small single-host deployments can switch the storage backend to SQLite and drop the PostgreSQL container, at the cost of different concurrent-write and backup behaviour. The database and file data live under `config/data/`; stop the service and back up the database plus the whole data directory before upgrading or migrating.

## Client requirements

- Browser: a recent version of Chrome, Edge, Firefox or Safari. The pages are a Vue 3 + TypeScript single-page app; no plugin or client program is needed, and no local Python or browser engine runs on the client.
- Widescreen uses two columns: the left sidebar and the timeline on the right. Narrow screens collapse the sidebar into a drawer automatically.
- Network: the browser talks to the Cloud page port only; `/wunder` APIs and the WebSocket long connection go through that same port. Behind a reverse proxy or HTTPS, make sure WebSocket upgrades and large uploads are not blocked.
- Online file editing, device interlink and similar features depend on browser APIs and the matching Server services; see [Cloud Usage](cloud-usage.md) for the boundaries.

## How it relates to the other forms

- The Admin shares the Server port; see [Admin Runtime](admin-runtime.md).
- Desktop, Android and the CLI can sign in to the same Server as interlinked devices; the Cloud reaches their workspaces and threads through the device selector in the left column. See [Device interlink](../capabilities/interlink.md).
- Commands and file access in the sandbox reuse the engine, so tool semantics match Desktop; the difference is that execution happens inside a Server container rather than on the user's machine.
