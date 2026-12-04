---
title: MCP
summary: The two MCP directions — `server@tool` registration and routing for external servers, packing mode and the streamable-http limit, plus the system MCP endpoint behind the Admin's Sync interface and common failures.
updated_at: 2026-12-04
---

# MCP

MCP is the common protocol between wunder and external tool services. It runs in two directions with separate entry points and configuration: pulling an external service in for the model, and exposing wunder to an outside system.

## Pulling in an external service

Declare a name, an address, and a transport in configuration, switch it on, and its tools appear in the tool catalog.

- **One transport only**: streamable-http. stdio is not supported on the wunder side, and older transport values are rejected when listing or calling tools.
- **Registered as `server@tool`**: every allowed tool appears under that name, and any name containing `@` is treated as MCP.
- **Packing mode**: mark a server as packed and it folds into **one** tool with three actions — list available tools, read one tool's description, call one tool. Dozens of details stay out of the context until asked for.
- **List cache**: valid for 30 seconds, at most 128 entries.
- **Object arguments only**: a non-object argument is treated as no arguments.
- **Result shape**: a direct call returns the MCP service's own result; a call routed through a user-tool alias gets the shared shell wrapped around it.

The allow list is checked on every call, packed or not: a tool that is not allowed never appears and cannot be called.

## Exposing wunder

wunder no longer exposes MCP by default. After an administrator enables it under System → Sync interface in the Admin, the Server serves a Streamable HTTP system MCP at `/wunder/sync/mcp`, authenticated by a dedicated sync token generated on the page. While disabled the endpoint returns 404.

The tool surface covers the whole management system:

| Tool | What it does |
| --- | --- |
| `system_overview` | Version, runtime form, storage backend, and organization / people / preset counts |
| `admin_api_list` | Search available management endpoints by group, method, path and summary |
| `admin_api_call` | Call any `/wunder/admin/**` endpoint: organizations, people, presets, tools, models, skills, knowledge, threads and system settings |
| High-frequency tools | Dedicated wrappers for org units, user accounts, preset agents, built-in tools, external MCP servers, system settings, skills and knowledge |

The page copies a complete MCP client config (endpoint plus `Authorization: Bearer <token>`). The token can be rotated at any time and is independent of the system API key. Address and verification details are on [MCP Endpoint](/docs/en/capabilities/mcp-endpoint/).

## Common failures

| Symptom | Check first |
| --- | --- |
| Server configured, no tools | Whether it is enabled, whether the allow list blocks it, whether the transport value is stale |
| "Old transport type no longer supported" | Switch to streamable-http |
| Sync interface unreachable | Whether it is enabled, whether the token was rotated, whether the public base URL is reachable |
| "Unknown built-in tool" | The name is not a canonical name or alias, has no `@`, is not a skill, and is not a knowledge base |
| A user tool "took over" a built-in name | Alias routing wins over built-in dispatch; this is expected |

## Boundaries

- MCP tools get no bypass: they join built-in tools, skills, and knowledge bases in one tool view, and pass the ability selection set and model availability filters like everything else.
- Dynamically registered names share one table with built-ins — avoid built-in canonical names and aliases when naming servers and tools.
- Knowledge bases register by name too; see [Tools Overview](/docs/en/tools/). Skills live on [Skills](/docs/en/tools/skills/).
