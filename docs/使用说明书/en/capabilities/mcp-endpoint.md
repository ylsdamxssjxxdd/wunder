---
title: MCP Endpoint
summary: The two directions — the system MCP behind the Admin's Sync interface with its dedicated token and client config, plus the configuration order for external MCP services.
updated_at: 2026-12-04
---

# MCP Endpoint

wunder can expose a system MCP on demand and act as an MCP client for external services. The two directions have different entry points and settings; tool-level registration, packing and routing are on [MCP](/docs/en/tools/mcp/).

## Exposing wunder (sync interface)

wunder no longer exposes MCP by default. After an administrator enables it under System → Sync interface in the Admin, the Server serves a Streamable HTTP system MCP at `/wunder/sync/mcp`:

1. Enable the sync interface from the top-right of the page; wunder generates a dedicated sync token.
2. Copy the connection config shown on the page — endpoint plus `Authorization: Bearer <token>`.
3. External agents maintain the whole system through this MCP: organizations, people, preset agents, tools, models, skills, knowledge bases, threads and system settings.

While disabled the endpoint returns 404. The token is independent of the system API key; rotate it with `rotate_token` on `POST /wunder/admin/sync` if it leaks. The endpoint derives from the address you are using; for reverse-proxy setups set `public_base_url` through the same API.

The tool surface has three layers: `system_overview` for the current state, `admin_api_list` to search management endpoints, and `admin_api_call` to call any `/wunder/admin/**` endpoint. Higher-level tools cover organizations, people, preset agents, built-in tools, external MCP servers, system settings, skills and knowledge.

To keep agent context small, list tools return slim fields by default; ask for the tree, full fields or tool schemas explicitly. `preset_agents_update` and `mcp_servers_update` merge by name by default, leaving omitted fields untouched, and only overwrite everything with an explicit `mode=replace`; `builtin_tools_update` accepts `enable` / `disable` for incremental changes.

## Connecting an external service

1. Declare the service name, address and transport (Streamable HTTP only).
2. Switch it on and confirm in the Admin that the tool list can be fetched.
3. Grant the tools to the agents that need them.

External services usually carry database queries, exports, or knowledge retrieval. Tools register as `server@tool`, or collapse into one tool when the server is marked as packed — see [MCP](/docs/en/tools/mcp/).

## Debug order

If the tool list will not load, check the address and transport first, then whether the service is enabled and whether an allow-list blocks it. If the list loads but the model cannot call the tools, check ability selection and model capability filtering. For the sync interface, first confirm it is enabled and the token in the client config is current, then check that the reverse-proxy address is reachable.
