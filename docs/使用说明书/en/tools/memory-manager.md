---
title: Memory Manager
summary: Have the agent remember long-term preferences and facts; search by title or id, read full entries, update, link, delete or clear memories, and know when a memory takes effect for new conversations.
updated_at: 2026-12-15
---

# Memory Manager

Long-term memory stores stable information reused across conversations, such as reply language, formatting preferences, common constraints and to-dos. Memories belong to the current agent and current user; other agents cannot see them. They do not replace the current conversation and do not store one-off task details.

## Typical requests

- "Remember that I prefer Chinese replies with tables first, and do not give the conclusion before the explanation."
- "Remember this project's folder convention: deliverables go in `deliverables/`, temporary files in `temp/`."
- "I moved to a different department; update that memory."
- "List the long-term preferences you remember about me."
- "Delete the expired 'no meetings Friday afternoon' memory."
- "Clear all long-term memory for this agent." (Broad scope; confirm before running.)

## When memories apply

The system prompt receives only a short index of memory ids and titles by default, not every full body. When details are needed, the agent first lists or searches for an id, then reads the full entry. A newly written memory is injected when later threads initialize their prompt; a thread whose system prompt is already frozen does not change its existing rules because a memory was written. State the temporary requirement directly in the current thread when only this task needs it.

Write a short topic title, the full details in the content, and a tag for classification. Common tags include `profile`, `preference`, `constraint` and `todo`. Add a related memory id when this entry links to or replaces another. Memory time accepts ISO time or local time text and records when the thing happened.

## Actions and parameters

- `list`: returns recent memory index entries, 30 by default and up to 200, newest or oldest first. Each has id, title, tag and update time.
- `search`: matches title or content using `query`, 10 by default and up to 30. Hits include a snippet and say whether the title or content matched.
- `get`: reads the full content by `memory_id`, along with related memory id and memory time.
- `add`: adds an entry; title and content are required, with optional tag, related memory id and memory time.
- `update`: changes title, content, tag, relation or time by `memory_id`.
- `remove`: deletes one entry by `memory_id`.
- `clear`: removes all memory fragments and records for the current agent within the current user scope. Confirm nothing needs keeping before asking for this.

Example: add a "Reply language" entry with content "The user prefers Chinese replies by default, keeping technical terms in English" and tag `preference`. To update, first list or search for the id and edit that entry rather than adding a duplicate with the same title.

## When something goes wrong

- **Memory written but the current conversation is unchanged**: expected. Existing threads keep their frozen system prompts; start a new thread to verify, and put temporary rules for this task directly in the message.
- **Memory to edit or delete not found**: list or search for the exact id before reading, updating or deleting. Do not guess an id from the title.
- **Search returns nothing**: try shorter keywords or list recent entries first. Tags are not part of the searched content, so use content keywords.
- **Related id invalid**: confirm the linked memory still exists in the current scope; either clear the relation or update the original entry.
- **Clearing removes more than expected**: `clear` deletes every memory for this agent under the current user and cannot be undone by id. Export entries with list first when some must be kept; delete individually for a narrower cleanup.
- **Another agent or account cannot see a memory**: memories are isolated by user and scope; check the active account and agent. Existing threads also do not refresh their memory index live.
