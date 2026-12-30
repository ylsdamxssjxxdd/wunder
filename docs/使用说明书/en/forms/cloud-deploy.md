---
title: Cloud Deployment
nav_title: Deployment
summary: Deploy the Cloud together with the Server via Docker Compose: startup commands, access URLs, ports and the post-deploy setup order.
updated_at: 2026-12-30
---

# Cloud Deployment

Cloud is not installed separately; it is deployed together with the Server. One deployment provides the API, the Admin and the member-facing Cloud pages.

## Start

Run the Compose file for your architecture from the repository root:

```bash
# x86_64
docker compose -f docker-compose-x86.yml up -d

# arm64
docker compose -f docker-compose-arm.yml up -d
```

- **Requirements**: Docker and Docker Compose; at least 4 GB of free memory, with more headroom when OnlyOffice, draw.io and browser automation run at the same time; timezone defaults to `Asia/Shanghai` — edit the `TZ` value of the services in the compose file for another timezone.
- **First start**: builds the Server image and generates the frontend static files, which takes a while. Afterwards check the containers: the Server health check should pass and the web container should be serving pages.
- **Data directory**: the database, workspaces, uploads, OnlyOffice data and browser caches live under `config/data/` (the online-update release directory defaults to `config/data/releases` as well). Back up the database and the whole `config/data/` before upgrading or migrating.
- **Database image**: defaults to `postgres:16`. Set `POSTGRES_IMAGE` to use a local image or a registry mirror, for example `POSTGRES_IMAGE=postgres:16-amd64` before the startup command.

## Access

- **Members (Cloud)**: `http://<host>:18001/`.
- **Administrators (Admin)**: `http://<host>:18000/`. Access and sign-in requirements are covered in [Admin Deployment](admin-deploy.md).
- The Login button in Admin → User Accounts automatically uses the Cloud page port.

## Ports

| Service | Default port | Notes |
| --- | --- | --- |
| Server / API / Admin | 18000 | Overridable with `WUNDER_HOST` / `WUNDER_PORT`; when changing it, update the web container's reverse proxy and the access URLs too |
| Cloud pages | 18001 | Overridable with `NGINX_PORT`; a dedicated web container serves the static files and proxies `/wunder` and WebSocket upgrades to the Server |
| Sandbox | 9001 | Internal to the container network; not published on the host |
| OnlyOffice | 18080 | Online editing for Word, spreadsheets and presentations |
| draw.io | 18081 | Online editing for flowcharts |
| extra-mcp | 18004 | Extra MCP service entry |
| PostgreSQL | 5432 | Bound to `127.0.0.1` only |

- The Cloud build output is served read-only by a dedicated web container; the Server process does not host it.
- A small single-host deployment can switch the storage backend to SQLite (`WUNDER_STORAGE_BACKEND=sqlite`) and drop the PostgreSQL container, at the cost of different concurrent-write and backup behaviour.

## Container network

Compose explicitly uses `172.30.240.0/24` for its bridge network, preventing Docker's automatic allocation from overlapping existing LAN routes. If this subnet also conflicts with your network, set another free subnet in `.env`, for example `WUNDER_DOCKER_SUBNET=172.31.240.0/24`; Docker assigns the gateway automatically.

For an existing deployment, remove the old container network before recreating it so that stale conflicting routes are deleted:

```bash
docker compose -f docker-compose-x86.yml down
docker compose -f docker-compose-x86.yml up -d
# On ARM64, use docker-compose-arm.yml instead
```

Configuration, databases and workspaces remain under `config/data/` throughout this recreation.

## Post-deploy setup

1. Confirm the administrator login method and restrict access to port 18000 as described in [Admin Deployment](admin-deploy.md). For public or HTTPS access, configure the reverse proxy to forward `/`, `/wunder` (including WebSocket upgrade) and `/docs`, and raise its upload limit for large files.
2. Open System Settings in the Admin and check Allow user registration; adjust OnlyOffice, draw.io, CORS and related settings as needed.
3. Open Model Config, add a chat model (LLM) and set it as default; add embedding, speech, image or video models when needed. Chat cannot start without an available default LLM.
4. Open Org Units and build the organisation tree (up to 4 levels); members choose their unit when registering.
5. Open Preset Agents, create a template with its model, prompt, tools, approval mode and user-customizable fields, and make it the default. Each member's single agent is created from the bound preset when the account is opened.
6. Open User Accounts to create or bulk-import accounts, or enable Allow user registration in System Settings; adjust quota, tool allowlist, roles and preset binding as needed.
7. For Feishu, WeCom, QQ Bot and other channels, connect them under Preset Agents → Channels; publish announcements through System Messages.

Members sign in at `http://<host>:18001/` and start chatting. For the container breakdown and browser requirements see [Cloud Runtime](cloud-runtime.md); for every Admin panel see [Admin Usage](admin-usage.md).
