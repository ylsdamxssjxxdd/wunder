---
title: MCP Entry Points
summary: The two directions — the system MCP exposed after enabling Sync Interface in Admin, its dedicated token and client configuration, and the setup order for connecting external MCP services, plus troubleshooting.
updated_at: 2026-12-15
---

# MCP Entry Points

wunder can expose a system MCP on demand and also act as an MCP client for external services. The two directions use different entry points and settings. Tool-level registration, packing, and routing rules are on [MCP](../tools/mcp.md).

Use the exposed system MCP when an external agent needs to maintain this system; connect an external MCP service when this system needs to call external database, export, or knowledge-retrieval services.

## Exposing the system (Sync Interface)

The system does not expose MCP by default. After an administrator enables Sync Interface under System → Sync Interface in Admin, the Server provides a Streamable HTTP system MCP at `/wunder/sync/mcp`:

1. Turn on Sync Interface in the upper-right corner of the page; the system generates a dedicated sync token.
2. Copy the connection configuration from the page, including the endpoint address and `Authorization: Bearer <token>`.
3. External agents maintain the whole system through this MCP: organizational structure, people, preset agents, tools, models, skills, knowledge bases, threads, and system settings.

After it is turned off, the endpoint returns 404. The sync token is independent of the system API key; if the token leaks, rotate it through `rotate_token` on `POST /wunder/admin/sync`. The connection address is derived from the current access address by default; behind a reverse proxy, set `public_base_url` on that API to specify the public address explicitly.

The tool surface has three parts: `system_overview` reads the current system state; `admin_api_list` searches admin endpoints; `admin_api_call` directly calls any `/wunder/admin/**` endpoint. There are also high-frequency specialized tools for organizations, people, preset agents, built-in tools, external MCP servers, system settings, skills, and knowledge bases.

To save agent context, lists return a compact set of fields by default; request tree structure, full fields, or tool parameter schemas explicitly when needed. `preset_agents_update` and `mcp_servers_update` merge by name by default, leaving omitted fields unchanged; only an explicit `mode=replace` overwrites everything. `builtin_tools_update` accepts only `enable` or `disable` for incremental changes.

## Connecting external services

1. Declare the service name, address, and transport (Streamable HTTP only) in the configuration.
2. Turn on the switch and confirm in Admin that the tool list can be fetched.
3. Grant the tools to the agents that need them.

External services usually provide database queries, exports, or knowledge retrieval. Tools register as `server@tool`, or collapse into one tool when the server is marked as packed; see [MCP](../tools/mcp.md) for details.

## Troubleshooting order

If the tool list cannot be fetched, check the address and transport first, then whether the service is enabled and whether the allow list blocks it. If the list arrives but the model cannot call a tool, check whether capability selection and model availability filters exclude that group. If the sync interface cannot connect, confirm that the page switch is on, that the client configuration carries the latest token, and that the reverse-proxy address is reachable.
