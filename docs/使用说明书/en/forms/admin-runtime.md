---
title: Admin Runtime
nav_title: Troubleshooting
summary: Page delivery, roles, data refresh and troubleshooting.
updated_at: 2026-12-15
---

# Admin Runtime

The admin console is native HTML + JS pages served by the server. It has no separate process, port, database or build step. All reads and writes go through same-origin `/wunder/*` APIs into server storage.

## Components

| Part | Location | Purpose |
| --- | --- | --- |
| Pages | Server static files, entry `/` | Native HTML + JS modules, no build step; responses are `no-store` |
| Admin APIs | Same port `/wunder/admin/*` | Accounts, units, models, presets, tools, threads, settings, updates |
| Auth APIs | Same port `/wunder/auth/*` | Login, current session, logout |
| Sync endpoint | `/wunder/sync/mcp` | Streamable HTTP MCP for external agents once enabled in the Sync Interface panel |
| External workflows | `/wunder/external/workflows` | External workflow entry; streaming at `/wunder/external/workflows:stream` |
| Docs | `/docs/`, `/docs/api-docs.json` | Embedded manual and API reference |

There is no admin database or daemon; settings, sessions, logs and release manifests live on the server.

## Requirements

- A working server deployment; see [Cloud Deployment](cloud-deploy.md) and [Cloud Runtime](cloud-runtime.md).
- A recent Chrome, Edge, Firefox or Safari. The console is table- and chart-heavy; a viewport at least 1280 px wide is recommended.
- Accounts:
  - **Administrator (`admin` or role `admin`)**: all 4 groups and 20 panels.
  - **Unit leader**: can log in, but only sees User Accounts and Org Units, limited to units they lead. Other panels are hidden and APIs reject out-of-scope requests.

## Login and session

1. Follow the sign-in procedure from your operator and verify your scope before editing anything.
2. A reload checks the session. Sign in again after expiration or forced sign-out.
3. Select Sign out at the lower left and check that the sign-in screen returns. Closing the tab is not a sign-out.

To reset a stuck login in a browser, delete `wunder_admin_auth` or clear site data and reload.

## Runtime characteristics

| Feature | Behavior |
| --- | --- |
| Data density | Tables, logs and monitors paginate, filter or cap rows; long lists load page by page |
| Monitor refresh | Internal Status polls at the configured monitor interval (default 3000 ms); change the time range or enable the time filter at the top |
| Confirmation is not authorization | Deletes, rebuilds and releases show confirmation dialogs and state feedback, but the server still enforces role, unit scope and parameters |
| Caching | Pages are served with `no-store`; only the session token is kept in `localStorage` |
| Throughput live sync | Only the throughput page opens a live sync connection; it reconnects and catches up if dropped |

## Configuration sources

- **System Settings** loads from server config and saves back to it. Badges show which settings apply immediately and which need a restart. Models, keys, CORS, OnlyOffice, draw.io, RAGFlow and Firecrawl are here.
- **Models and presets** live in server config/storage. Model keys stay on the server and are only shown as the API returns them.
- **Release directory** is displayed at the top of Online Updates; the panel operates on files and the manifest inside that directory.

The console itself only calls same-origin APIs. The server reaches these external services based on config entered in the console:

- Model endpoints (LLM / Embedding / ASR / TTS / Image / Video);
- OnlyOffice Document Server (default 18080), draw.io (default 18081);
- RAGFlow, Firecrawl and similar knowledge or web-fetch services;
- External MCP clients through reverse access to `/wunder/sync/mcp`.

A wrong address may still save; failures then appear as timeouts in Multimodal Debug, the Debug panel, knowledge tests or thread runs. Check the address and server network access together.

## Troubleshooting

| Symptom | Check | Action |
| --- | --- | --- |
| Page unreachable | Is the server listening on 18000? | Run `curl -I http://127.0.0.1:18000/`; check `WUNDER_HOST`, `WUNDER_PORT` and port mappings |
| Blank page or 404 assets | Proxy paths | Forward `/`, `/wunder/*`, `/docs/` and `/images/`; do not proxy only `/wunder/` |
| API 401 | Expired session, token or forced logout | Refresh and pass the pattern lock; clear `wunder_admin_auth` if it still fails |
| API 403 | Role or unit scope | Admins see everything; leaders are limited to their unit; check leader IDs in Org Units |
| Cannot sign in | Server unavailable or sign-in configuration changed | Check service status and contact your operator. |
| Panel data looks stale | Monitor time filter or API error | Clear filters and refresh; inspect Network and server logs |
| Sync endpoint unreachable | Toggle off or wrong token | Enable Sync Interface and copy a fresh config; disabling blocks `/wunder/sync/mcp` |
| Release files missing | Release directory permissions or mount | Check the directory shown in Online Updates, write access and container volumes |
| Setting saved but inactive | Item marked restart-required | Restart the server; otherwise check config file or environment overrides |
| Debug trajectory empty | Wrong `user_id` / `session_id` | Use the user and session that issued the request; leave session empty to create one |

## Backup and restore

- Back up the server database (PostgreSQL or single-node SQLite), `config/data/releases`, user workspaces and upload/knowledge data, not the static admin pages.
- Stop the server before restoring so the database and release manifest are not written during restore.
- Restore the server version that matches the data backup; do not replace only static pages.

See [Admin Interface](admin-ui.md) for panels, [Admin Usage](admin-usage.md) for workflows and [Admin Deployment](admin-deploy.md) for login and deployment details.
