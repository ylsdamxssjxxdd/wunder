---
title: Check request quota and tokens
nav_title: Check and restore quota
summary: Quota is the number of model requests available. Tokens measure input, output and context size.
updated_at: 2026-12-15
---

# Check request quota and tokens

## Cloud reports insufficient quota

1. Open **Settings → Account** and check your balance and daily grant below the usage statistics. Regular users receive 1,000 units each day; unused units carry over. The daily grant is applied on the first use or quota adjustment that day. Missed days aren't backfilled.
2. Check other threads and scheduled tasks under the same account. One message can trigger multiple model requests. An actual request costs one unit, including failed calls, requests to compact context, and retries.
3. Wait for quota to return or ask an administrator to adjust it in **User Accounts**. Check the original thread for results once the balance is restored and retry only the unfinished steps.

All threads share the account balance. Running a tool or loading history does not itself use quota. Administrators can be exempt. Check model provider billing in the provider's portal.

## When context use is high

Check the context or usage indicator in the conversation. Long attachments, pasting the same text repeatedly and large tool results take up space. Ask the agent to read a smaller range. When starting a new thread, carry over the task, constraints and output paths. See [context compaction](core-context-compression.md).
