---
title: Memory
summary: Long-term material is injected once at thread creation as a title index and then frozen. Memory fragments have title, summary, and body layers plus three retention tiers, with clear roles for workspaces and knowledge bases.
updated_at: 2026-12-15
---

# Memory

An agent needs long-term material: who the user is, what they prefer, what policies the organization has, and what background a project carries. This material is injected once when a thread is created and remains frozen; it is not rewritten dynamically on every turn.

That keeps a thread's knowledge boundary stable while it runs and keeps the system prompt stable, which allows model-side cache reuse. It also makes the background a thread started with traceable. Users see personal preferences apply automatically in new conversations and long-term material from workspaces and knowledge bases available to the agent; administrators see controllable injection rules and no exposure of sensitive information.

## Layers and index

Each memory fragment has three layers:

- **Title index**: the only body injected into the system prompt at thread creation;
- **Summary**: shown in lists and search results so a fragment can be judged quickly;
- **Body**: returned when a specific fragment is read.

A fragment also has a retention tier: core, working, or peripheral. New fragments default to working. The tier affects ordering and retention priority, but not the rule that only the title index is injected.

At thread creation the system writes the title index into the system prompt as the thread's cognitive base; bodies are read on demand through the memory manager tool. The memory manager supports listing, searching, reading, adding, updating, removing, and clearing. Retrieval is centered on lists and keyword search, with no separate semantic-vector recall channel; `recall` is equivalent to `search`.

## Structured fragments

Memory is stored as structured fragments rather than one large free-text blob. Lookups are faster, replacement touches only one fragment, stale information can be invalidated or replaced by newer fragments, and replacement relationships remain traceable.

## Freezing rule

Once determined, the system prompt stays frozen and is not modified by later dialogue. Long-term memory is injected once at thread creation; a retrieval during a run only adds reference material to the current context and does not rewrite the system prompt.

To use updated memory, start a new thread; existing threads keep the copy they started with.

## Source roles

| Source | Nature | Use |
| --- | --- | --- |
| Workspace | The current task site | Files being worked on |
| Knowledge base | Long-term documents | Policies, references, and documentation |
| Memory | Structured retention | User identity, preferences, and past decisions |

## Boundaries

- Memory and context compression have different jobs: compression handles recent information such as dialogue history and tool results, while memory supplies long-term background. Compression does not rewrite memory in the system prompt.
- More memory is not always better. Excess injection crowds the context, adds irrelevant information, and increases token use; the system selects and limits what is injected.
- Workspace files are not memory: a workspace is the current task site, while memory is background retained across tasks.
- Retrieval during a run does not rewrite the frozen memory base; write updated background into memory and use it in a new thread.
