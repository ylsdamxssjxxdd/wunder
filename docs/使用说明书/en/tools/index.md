---
title: Tools Overview
summary: Find the right tool page by task, check canonical names and aliases, see availability on each surface, and learn how to confirm results.
updated_at: 2026-12-16
---

# Tools Overview

Describe the goal, the file or URL, and the result you expect in plain language; the agent chooses the right tool. Expand "Work process" during a run to see which tool was called, its arguments, and the result. The pages below help confirm capability boundaries, check tool availability, or name a specific tool when needed.

## Find a tool by task

| What you want to do | Open |
| --- | --- |
| List folders, find files by name or content, read ranges, make precise edits, overwrite a file, undo a change | [Workspace Files](workspace-files.md) |
| Run commands, build, test, install dependencies, execute scripts, follow long-running output | [Run Commands](exec.md) |
| Have the agent follow the workflow of an installed skill | [Skill Call](skill-call.md) |
| Read the body of a known public URL or JSON and summarize it | [Web Fetch](web-fetch.md) |
| Open pages, log in, click, fill forms, wait for dynamic content, upload files, take screenshots | [Browser](browser.md) |
| View screenshots, photos, GIFs or videos; extract frames, contact sheets, compare versions, read numeric stats | [Image Reader](read-image.md) |
| Listen to tone, music or background sounds in recordings and videos, compare clips | [Audio Reader](read-audio.md) |
| Generate speech, transcribe recordings, generate or edit images, generate videos | [Multimodal Generation](multimodal-generation.md) |
| Operate the local desktop: click, type, scroll, drag, observe the screen | [Desktop Control](desktop-control.md) |
| Split work across temporary subagents, send follow-ups, wait, stop, collect results | [Subagent Control](subagent-control.md) |
| Have the agent create task threads, switch, go back to a parent, rename, archive or restore | [Thread Control](thread-control.md) |
| Remember long-term preferences and facts; search, update or delete memories | [Memory Manager](memory-manager.md) |
| Create recurring or one-shot reminders and timed tasks; pause, resume or run now | [Scheduled Tasks](schedule-task.md) |
| Keep a long task attached to a session and continue automatically when idle | [Goal Mode](goal.md) |
| Show a step list and progress, or present options for the user to decide | [Plan Panel / Question Panel](panels.md) |
| Connect external MCP servers, install or enable skills | [MCP](mcp.md) / [Skills](skills.md) |

## Tool names at a glance

You do not need these names day to day; describing the task is enough. Use them when reading a trace or naming a tool explicitly:

| Tool | Alias | Page |
| --- | --- | --- |
| Plan Panel | `update_plan` | [Plan Panel / Question Panel](panels.md) |
| Question Panel | `question_panel`, `ask_panel` | [Plan Panel / Question Panel](panels.md) |
| List Files | `list_files` | [Workspace Files](workspace-files.md) |
| File Match | `glob` | [Workspace Files](workspace-files.md) |
| Search Content | `search_content` | [Workspace Files](workspace-files.md) |
| Read File | `read_file` | [Workspace Files](workspace-files.md) |
| Write File | `write_file` | [Workspace Files](workspace-files.md) |
| Text Edit | `edit`, `edit_file` (legacy merged name `apply_patch` still accepted) | [Workspace Files](workspace-files.md) |
| Run Command | `execute_command` | [Run Commands](exec.md) |
| Command Session | `command_session` | [Run Commands](exec.md) |
| Skill Call | `skill_call` | [Skill Call](skill-call.md) |
| Web Fetch | `web_fetch` | [Web Fetch](web-fetch.md) |
| Browser | `browser` (old `browser_*` names cannot be called) | [Browser](browser.md) |
| Image Reader | `read_image` | [Image Reader](read-image.md) |
| Audio Reader | `read_audio` | [Audio Reader](read-audio.md) |
| Speech Generation | `generate_speech` | [Multimodal Generation](multimodal-generation.md) |
| Speech to Text | `transcribe_speech` | [Multimodal Generation](multimodal-generation.md) |
| Image Generation | `generate_image` (legacy name `绘图生成` remains an alias) | [Multimodal Generation](multimodal-generation.md) |
| Video Generation | `generate_video` | [Multimodal Generation](multimodal-generation.md) |
| Desktop Control | `desktop_control`, `desktop` | [Desktop Control](desktop-control.md) |
| Subagent Control | `subagent_control` | [Subagent Control](subagent-control.md) |
| Thread Control | `thread_control`, `session_thread` | [Thread Control](thread-control.md) |
| Memory Manager | `memory_manager` | [Memory Manager](memory-manager.md) |
| Scheduled Tasks | `schedule_task` | [Scheduled Tasks](schedule-task.md) |
| `goal` | — | [Goal Mode](goal.md) |

Extensions register names from configuration: skills, MCP tools and knowledge bases each have their own names; see [Skills](skills.md), [MCP](mcp.md), and [Tools](../concepts/core-tools.md). `Web Search` is temporarily unavailable to both the agent and users. To find material, supply a known URL to Web Fetch, or have the browser open a search page as a lead and then return to the original source pages for evidence.

## When a tool is unavailable

- Tools must be selected in the agent's settings. Changes apply to newly created threads; existing threads keep their original tool set.
- The browser needs both the browser tool and the browser runtime switches enabled. wunder Desktop and wunder CLI bundle the browser runtime; wunder Android uses the system WebView; wunder Server and wunder Cloud are configured by an administrator.
- Image reading, desktop control, phone control and Android screen capture need a model with vision support. When the model explicitly declares no image support, these tools are filtered out.
- [Audio Reader](read-audio.md) is off by default and must be enabled in agent settings. The active chat model must support audio input, and on wunder Server an administrator must also enable the built-in tool.
- Speech generation, speech-to-text, image generation and video generation require a model of the matching type configured first, then selected for the agent. Without such a model the tool does not appear.
- Desktop control is available only on local surfaces, wunder Desktop and wunder CLI, on Windows or Linux/X11. Pure Wayland sessions cannot capture frames. wunder Server and wunder Cloud have no access to this machine's screen; wunder Android uses phone control instead of desktop control.
- The goal tool is injected automatically by the session runtime and does not appear in wunder Desktop's tool selector. Thread control is also an internal system tool on wunder Desktop; use the thread list directly. On wunder Cloud, wunder Server and wunder CLI, administrators decide whether to expose it.

## Confirming results and handling failures

Most tools finish with a short summary and checkable data such as a diff, file path, exit code, screenshot path, panel state or subagent id. Operations with side effects — writing files, running commands, generating media, controlling the desktop, messaging a child thread — should be judged by what is actually on disk or in the interface, not only by the reply text.

Operations that need approval show an approval prompt first; once rejected the tool does not run. Stopping the current thread cancels running work in that thread and its child threads, but does not undo completed writes or messages. When a tool fails it usually returns a readable reason and a next step; follow the troubleshooting section on the corresponding page, narrow the scope, and include the original error, target path or URL when asking an administrator or filing feedback.

For the full dispatch rules, priority between skills, MCP and built-in tools, and result trimming, see [Tools](../concepts/core-tools.md). For first-run problems or messages that do not send, start with [Troubleshooting](../forms/troubleshooting.md).
