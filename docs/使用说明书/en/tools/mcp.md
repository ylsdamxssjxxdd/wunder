---
title: Connect an external MCP service
nav_title: Connect MCP
summary: Enter a service URL or paste a configuration, then check which tools your agent can actually use.
updated_at: 2026-12-15
---

# Connect an external MCP service

Ask the provider for a **Streamable HTTP** endpoint and access requirements. If an external application needs to administer wunder instead, ask an administrator about the [sync endpoint](../capabilities/mcp-endpoint.md). That is a separate connection.

## Add a server

1. On Desktop or Cloud, open **Settings → MCP** and use the add button above the server list. Pick a distinct name.
2. **Enter the fields**: supply a name and the full endpoint, including its path. Choose `streamable-http`. If required, set request headers as instructed by the provider. Keep credentials out of chat and screenshots. Save.
3. **Alternatively, paste a configuration**: switch to the paste tab and supply JSON, such as the provider's `mcpServers` configuration. Check each name and address before parsing and adding. **Matching names can update existing entries**. Keep a copy of the old settings. A local `stdio` launch command is not a URL.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-mcp-fields.png" alt="Desktop: switch between individual fields and pasting an MCP configuration">
  <figcaption>Desktop: use a unique server name and an optional display name. Enter the endpoint, not the provider's home page.</figcaption>
</figure>

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-cloud-mcp-fields.png" alt="Cloud: name, address and transport fields in Add MCP server">
  <figcaption>Cloud: the server makes the connection. An address reachable only from your computer may not work here.</figcaption>
</figure>

## Verify access

1. Select the server and connect. The entry alone confirms only that the configuration was saved. Look for the tools on the right and inspect their inputs. Enable only those you need.
2. Check the current agent's tool selection. In a new thread, name the service and request a read-only operation on sample data. Expand the activity to check the tool and its result.
3. Individual tools usually appear as `server@tool`. A bundled server can appear as a single entry. The agent can list tools, inspect a description, then call a tool. Restrictions still apply.

## A connection fails or a tool is missing

- **Unsupported transport**: confirm the provider offers Streamable HTTP. Changing a dropdown cannot convert legacy SSE or local `stdio` into a compatible endpoint.
- **Saved but not connected**: check the URL, permissions, headers and expiry, then reconnect.
- **Connected but missing a tool**: compare the provider's list with allowed tools and the agent's selection. Lists are briefly cached; refresh after a short wait. See [tool availability](../concepts/tools.md).
