---
title: Admin Deployment
nav_title: Set up access
summary: Service-hosted entry, login, deployment checks and backups.
updated_at: 2026-12-15
---

# Admin Deployment

The admin console is not a separate application. It is a set of native HTML + JS pages served by the server on the same port as the server API.

## Entry and prerequisites

- **Entry**: open `http://<host>:18000/` in a browser. The port equals the server port, 18000 by default (`WUNDER_HOST` / `WUNDER_PORT` override it).
- **Prerequisite**: a running server deployment, see [Cloud Deployment](cloud-deploy.md). Local-only Desktop and CLI do not need the admin console.
- **Browser**: a recent Chrome, Edge, Firefox or Safari. The console is table- and chart-heavy; narrow screens work but are inefficient, so use at least 1280 px width.

| Path | Purpose |
| --- | --- |
| `/` | Admin static pages |
| `/wunder/*` | Server API and admin endpoints |
| `/wunder/sync/mcp` | Sync MCP endpoint; reachable only after enabling it in the Sync panel |
| `/wunder/external/workflows` | External workflow entry (stream URL `/wunder/external/workflows:stream`) |
| `/docs/` | Embedded manual and API docs |

## Deployment steps

1. Start the server as described in the server deployment docs (Docker Compose or a standalone binary).
2. Verify port 18000:

   ```bash
   curl -I http://<host>:18000/
   curl -s http://<host>:18000/wunder/admin/settings
   ```

   The first returns HTML; a 401 from an unauthenticated API call is expected.
3. Open `http://<host>:18000/` and pass the Tree of Life pattern lock.
4. After login, initialize the console: check System Settings, configure models, create org units and accounts, configure a preset agent, then enable the sync interface or publish updates as needed.

### Login

Use the address and sign-in procedure provided by your administrator on a restricted network. The console can change accounts, models and permissions. Do not expose it to the public internet or rely on the pattern lock alone.

Changing the administrator password can prevent the current pattern screen from signing in. Confirm a supported recovery method with your operator and test it in isolation before making changes. Do not restore a default password to regain access.

## Configuration and data locations

The admin console has no independent config or database; everything reads and writes server storage.

- Server config and storage paths are shared with the cloud frontend; see [Cloud Deployment](cloud-deploy.md) and [Cloud Runtime](cloud-runtime.md).
- Console settings are saved to server config. Items marked "Instant" apply on save; items marked "Restart required" need a server restart.
- The online update panel shows the release directory at the top; inside the container it defaults to `/app/config/data/releases`. Persist and keep it writable across upgrades.
- The browser stores only the admin session in `localStorage` (`wunder_admin_auth`), not business data. Static assets are served with `no-store`; refresh after a server update.

## Pre-launch checklist

| Check | How |
| --- | --- |
| Access | Restrict access to authorized administrators. Verify sign-out and recovery. |
| Models | Add and enable an LLM in Models, set it as default; add Embedding, ASR, TTS, Image or Video models if needed |
| Units and accounts | Build the org tree (max 4 levels) in Org Units; create accounts or enable self-registration in User Accounts |
| Preset agents | Create and set a default preset in Preset Agents; review customizable fields and visible units |
| Persistence | Keep the database volume, `config/data/releases`, workspaces and upload dirs on persistent storage |
| Backup | Back up PostgreSQL (or the SQLite file) and data directories regularly; stop the server before restoring |
| Monitoring | Open Internal Status and check CPU, memory, disk, logs, workspace usage, tool heatmap and thread status |

## Upgrade and rollback

- Upgrade the server image or binary and restart; admin pages ship with the server and need no separate build or install.
- Back up the database and release directory before upgrading. Roll back to the matching server version and data snapshot, not just page files.
- Admin pages are not cached. If old pages appear after an upgrade, force-refresh and clear site data.

## Troubleshooting

| Symptom | Cause and fix |
| --- | --- |
| Page unreachable or connection refused | Server stopped or port not mapped; run `curl -I http://127.0.0.1:18000/` on the host and check `WUNDER_PORT` and container mappings |
| Page loads but APIs return 401 | Session or token expired; refresh and pass the pattern lock again; check that localStorage is not disabled |
| Sign-in fails | Check server availability. Contact your operator if sign-in settings recently changed. |
| Unit leader sees almost no menus | Expected: leaders only see User Accounts and Org Units, limited to their own unit |
| Saving settings fails | Check backend permission and config write access; frontend confirmation never replaces server authorization |
| Login or API fails behind a proxy | Forward `/`, `/wunder/*` and `/docs/`; preserve Host and Authorization headers; point the proxy at 18000 |

See [Admin Runtime](admin-runtime.md) for components and runtime behavior, [Admin Interface](admin-ui.md) for panels and [Admin Usage](admin-usage.md) for task workflows.
