---
title: Tools
summary: The four layers — tools, skills, capabilities, and user tools — canonical names and aliases, dispatch order, default sets and visibility gates, result trimming, and approval tiers.
updated_at: 2026-12-15
---

# Tools

An agent's abilities are collectively called "tools", but tools, skills, capabilities, and user tools are four distinct layers. Mixing them up is the most common cause of configuration problems.

## The four layers

| Layer | What it is | Who uses it | How it is identified |
| --- | --- | --- | --- |
| **Tool** | Executor: one call reads a file, runs a command, or sends a request | The model calls it directly; the system dispatches it | Registered in the built-in or external tool catalog and dispatchable |
| **Skill** | Knowledge and script package: a directory with `SKILL.md` and an entry script | The model can call it by skill name or read its body with the skill-call action | Registered in the skill directory |
| **Capability** | A selection unit for governance: the unified descriptor an administrator grants to an agent | Configured on the admin side; not part of the execution chain | Sources include built-in, MCP, skills, knowledge bases, and user-provided items |
| **User tool** | An extension the user connects, in three kinds: MCP, skill, knowledge base | Mounted per user; its alias enters routing | Registered in the user tool directory |

Selecting a capability does not mean its executor exists; an executor existing does not mean the model can see it.

## Naming and routing

The model mostly sees Chinese canonical names, while common English aliases are also accepted. A call is normalized to the canonical name, then dispatched in this order: user alias → skill → MCP → knowledge base → built-in tool. The first match wins. `听音工具` and `read_audio` are reserved names; the built-in tool always checks permission and executes them.

| Canonical | Common aliases | Canonical | Common aliases |
| --- | --- | --- | --- |
| `执行命令` | `execute_command` | `读取文件` | `read_file` |
| `命令会话` | `command_session` | `写入文件` | `write_file` |
| `文本编辑` | `edit`, `apply_patch` | `列出文件` | `list_files` |
| `搜索内容` | `search_content` | `文件名匹配` | `glob` |
| `网页抓取` | `web_fetch` | `技能调用` | `skill_call` |
| `计划面板` | `update_plan` | `问询面板` | `question_panel` |
| `定时任务` | `schedule_task` | `记忆管理` | `memory_manager` |
| `子智能体控制` | `subagent_control` | `读图工具` | `read_image` |
| `听音工具` | `read_audio` | `网页搜索` | `web_search`, currently hidden |

MCP tools are named `server@tool`. When a server is marked as packed, it folds into one tool with actions for listing, getting details, and calling. Duplicate names across servers gain a server-name segment; duplicates within one server gain a runtime suffix. Knowledge bases register one by one under their own names; there is no single "knowledge base" tool.

## Default sets and form differences

| Set | Contents |
| --- | --- |
| Default built-ins | Schedule task, memory manager, execute command, command session, list files, glob, search content, read file, web fetch, skill call, write file, text edit |
| Default skills | Skill creator, official document writing, proofreading, 3D web pages, knowledge shorts, diagram design |
| Desktop hidden | Goal management and thread control are not selectable by users; the runtime injects them as needed |
| Local-form extras | Read image, desktop control, subagent control |

Android also provides phone control, Android screen, and Android notifications as device tools, depending on device capabilities and switches. `网页搜索` is temporarily withdrawn: the implementation remains, but it is neither shown to the model nor to users. `ptc` has been removed.

Visibility is also constrained by these gates:

- When the model has no vision capability, read-image and desktop tools are filtered out.
- When audio input is not enabled, read-audio is not provided and direct calls are rejected.
- Speech generation, speech-to-text, image generation, and video generation need the corresponding model or service; each is unavailable until configured.
- Web fetch, browser, and desktop tools need their configuration enabled.
- Desktop mode filters the hidden set; Cloud and Server follow administrator authorization.

Browser is provided as a single tool. The model calls `browser(action=...)`, and each action exposes only its required fields; the "Browser" aggregate in the interface represents the same capability.

## Result trimming and context

Display trimming and model-input trimming are separate mechanisms and do not affect each other.

| Track | Rule | Effect |
| --- | --- | --- |
| Display | Preview up to 2,400 characters or 16 lines, with an ellipsis beyond | Affects only interface display; the raw result remains intact and copyable |
| Model input | Trim head and tail by budget, and reorganize old tool results during context compression | Determines what the model sees at the next step |

Oversized model input keeps 10,000 characters at the head and 10,000 at the tail. Arrays keep at most 128 items, with 48 from the head and 16 from the tail. Paginated results keep at most 500 items, with 180 from the head and 60 from the tail. Trimmed content carries a "truncated" marker, so the model knows it is seeing a trimmed result.

An ellipsis in the interface does not mean the model sees the same thing; when the model's context has been compressed into a summary, the interface may still show the full content. Check context pressure in compression records and usage display, not by UI folding.

## Approval and risk

Approvals are grouped by tool risk: read-only, file write, command or script execution, and host capability control. Pending requests are registered separately for chat connections and channels and do not handle each other's requests.

An approval is cached per tool category within the same session for 600 seconds, so similar operations do not prompt again during that window. Execution policy has three modes: allow, audit, and enforce; under enforce, high-risk actions require human approval. Confirmation in the interface cannot replace server-side authorization.

## Boundaries

- Capability selection, executor existence, and model visibility are three different things; when a tool is missing, check authorization, registration, and capability gates in order.
- Business failure inside a tool is returned as a normal result with a reason and next-step hint; it is not a protocol failure of the call.
- A truncated display does not affect the raw record and does not mean the model input was truncated.
- The default set stays small; grant more tools per task to avoid similar tools being selected by mistake.
