---
title: Tool System
summary: The path from a model tool call to persisted results, why a tool is invisible, naming and dynamic registration, parallelism, timeouts and budgets, result trimming, MCP access, and removed or merged tools.
updated_at: 2026-12-15
---

# Tool System

Layering, default sets, and naming are covered in [Tools (core concepts)](core-tools.md); per-tool usage is in the [Tools overview](../tools/index.md). After the model emits a tool call, the system parses it, applies policy and approval, dispatches it, organizes the result, persists it, and pushes events.

## Call path

The system parses and cleans tool arguments, repairing recoverable formatting. It then checks policy, approval, timeout, and parallelism conditions; routes the call to a skill, MCP server, knowledge base, or built-in tool; wraps the result in a unified shape; trims it for the model; and writes it to the session record and event stream.

Execution hooks are off by default and are not part of the default main path. A tool's business failure usually returns as a normal result with a reason and next-step guidance, rather than aborting the whole turn.

## Why a tool is invisible

| Reason | Symptom |
| --- | --- |
| Not registered | The name is not a canonical name or alias, and no MCP, skill, or knowledge base provides it |
| Temporarily withdrawn | `网页搜索` keeps its implementation but is always unavailable and invisible |
| Not granted to the agent | The admin or agent settings have not selected that capability |
| Filtered by form | Desktop hides goal management and session-thread control |
| Capability gate not met | Models without vision filter image reading and desktop tools; audio, image, and video tools need matching models or services; browser and web fetch need matching configuration |
| Name taken by another source | When a user alias or skill name matches another tool, the earlier route wins |

## Naming and dynamic registration

- MCP tools register as `server@tool`. A server marked as packed folds into one tool with list, get, and call actions.
- When names clash across servers, the server name is appended; clashes within one server get a runtime suffix.
- A skill can be called by its name; knowledge bases register one by one under their own names, with no single "knowledge base" tool.
- User-defined tool aliases take part in routing first; once matched, built-in tools are not searched further.

## Parallelism, timeouts, and budgets

| Item | Value |
| --- | --- |
| Parallelism cap | 4 |
| Parallel decision | The orchestration layer decides whether a batch of calls can run in parallel |
| Lock semantics | Parallel tools take a read lock; exclusive tools take a write lock |
| Default tool timeout | 120 seconds, minimum 1 second |
| Tool-call budget per round | 10,000 calls |
| Memory recall budget per round | 2,000 calls |

Tools outside the parallel allowlist run serially. File writes, command execution, and host control tools run exclusively.

## Result trimming

Display and model input use two independent trimming rules.

| Track | Behavior | Effect |
| --- | --- | --- |
| Display | Preview capped at 2,400 characters or 16 lines, with an ellipsis | Only affects the interface; the raw result and copied text remain complete |
| Model input | Head and tail kept by budget, with a truncation marker | Determines what the model sees next |

The model-input budget keeps 10,000 characters at each end; arrays keep at most 128 items (48 at the head, 16 at the tail); paginated results keep at most 500 items (180 at the head, 60 at the tail). Older history and tool results are organized together by context compression, not by UI folding.

## MCP access

An external MCP service needs a name, endpoint, transport, headers, authentication, allowed tools, packing choice, and tool specification. Tools become available only after the service is enabled and the tool list is fetched; they can be called by the model only after being granted to the agent.

After the admin enables "Sync Interface" under System, the server exposes the system MCP at `/wunder/sync/mcp` over Streamable HTTP with a dedicated sync token; when disabled the endpoint returns 404. A standalone Python FastMCP service is not part of this engine and is connected as an external service. See [MCP entry](../capabilities/mcp-endpoint.md) and [MCP](../tools/mcp.md) for setup.

## Protocol and model provider

A model can specify its tool-calling mode explicitly. Without one, the system uses native function calling or a text protocol according to the model provider, falling back to the text protocol for unrecognized values. The patch syntax in the text protocol is used by the text-edit tool; argument repair and nested-value restoration happen in the unified parsing layer. Older Windows versions have no separate tool-protocol branch.

## Removed and merged

| State | Item |
| --- | --- |
| Removed | `ptc`, user-world tools, channel tools, `a2a_*` tools, `final_response`, `a2ui`, LSP query and node-call tools, the standalone sleep-wait tool, and session yield |
| Merged | `apply_patch` is merged into `文本编辑`, which supports replace, patch, and subcommands |
| Temporarily withdrawn | `网页搜索` keeps its implementation but is invisible |

## Boundaries

- The default set stays small to avoid raising misselection with too many similar names.
- A folded display does not mean the model cannot see the result; the model sees a separately budgeted version.
- A tool returning an error is not the same as a broken execution path; business failures return to the model as results.
- Only read-class tools on the parallel allowlist run in parallel; writes and execution stay exclusive.
- Removed tools no longer have compatibility entries; use `文本编辑` for patch edits.
