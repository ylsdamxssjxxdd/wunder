---
title: Context Compression
summary: When history approaches the model window, a structured summary replaces older dialogue while preserving the current request, recent exchanges, and the frozen system prompt; before-and-after usage is recorded.
updated_at: 2026-12-15
---

# Context Compression

The length of history a conversation can carry is determined by the model's context window. As a conversation grows or tools return large outputs, the request approaches the window limit; compression reorganizes older history into a summary so the current task can continue.

Compression does not delete conversation records. Original messages, tool results, and file changes remain in the thread record and workspace; what the model sees later is the summary plus retained recent exchanges.

## When compression runs

Compression triggers when:

- Context usage reaches the configured history-compression threshold;
- A request approaches the model window limit before sending and needs input headroom;
- The provider reports a context overflow, entering repair compression and retry;
- The user runs `/compact`.

Long conversations, repeated reads of large files, large search results, and complex multi-step tasks make compression more likely. Starting a new thread when a topic is done, avoiding repeated pasting, or compressing at a good moment reduces information loss.

## How it works

Compression sends older dialogue and tool results to a summarization model, produces a structured summary, and replaces the old history in the model input. The current user request and the most recent two exchanges of interaction stay verbatim rather than being folded into the summary, so the task continues from its current progress.

When preparing the summary input, old tool results are first replaced with short placeholders carrying the original length; tool-call and result pairing stays intact. The full results remain in the thread record, and the model can re-read files or search again when needed.

The summarization model's output is capped at 2048 tokens by default; if the configured model has a lower output cap, the lower value applies. Request budgets are checked again after compression, and a safety trim runs if the summary or current input is still too large.

If the summarization call fails, the system tries a fallback summary. If no valid summary can be produced, only a safety trim runs and the original history is kept; an empty summary never overwrites the conversation.

## What is preserved

Compression prioritizes three kinds of content:

- **Current task**: the current user request, work in progress, and the most recent two exchanges of interaction;
- **Key facts**: conclusions, constraints, file locations, unfinished steps, and confirmed decisions in the summary;
- **Traceability**: the frozen system prompt, artifact index, and location markers for images and other non-text content.

The thread's system prompt is frozen at creation; compression acts only on conversation history and tool results, never rewriting agent settings or long-term memory.

## Records and inspection

Every compression leaves a record with the trigger reason, context usage before and after, whether a fallback summary was used, and a preview of the summary. Administrators can inspect these records in the trajectory view or compression record to judge whether compression affected task quality.

Estimated usage in compression records is diagnostic; actual token consumption follows the model provider's report.

## Boundaries

- A compressed summary loses some early detail; when exact old content is needed, have the agent re-read the file or start a new thread.
- Compression does not roll back files that were written, commands that ran, or messages already produced.
- Compression does not change the system prompt or long-term memory; start a new thread for new background settings.
- Manual `/compact` and context-overflow recovery go straight into compression; automatic triggers decide based on the current budget.
