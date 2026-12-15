---
title: Multi-user Management
summary: Identity checks, token rotation, presence by form, the unit tree, levels and credits, the difference between worker cards and threads, and data isolation in the Server form.
updated_at: 2026-12-15
---

# Multi-user Management

Multi-user governance is a foundational capability of the Server form. Desktop, Android, and the CLI are local single-machine forms and do not use an account system; logging in to a cloud account only grants access to cloud resources and interlink.

## Identity and permissions

- **Management entry**: management APIs require administrator credentials; a unit head is allowed only on the unit-management and user-account paths.
- **User ownership**: a user-facing request is resolved to a user first, then checked against sessions, tasks, workspaces, tools, and channel bindings that belong to that user.
- **Realtime channels**: WebSocket connections authenticate during the handshake, and each realtime channel verifies its own token.

## Tokens and login

| Credential | Shape | Default lifetime |
| --- | --- | --- |
| Access token | Random string starting with `wund_`, verified by database lookup | 7 days |
| Refresh token | Random string starting with `wundr_` | 30 days |
| External-login one-time code | One-time random string starting with `wundc_` | Short-lived |

A token is not a self-contained JWT and cannot be parsed offline. Validation depends on a database lookup, so revocation takes effect immediately. Passwords are stored as hashes, never in plaintext.

Refresh uses a rotation family: one refresh issues a new access token and a new refresh token. Presenting an already-revoked refresh token again is treated as token theft and revokes the whole family, including the access token currently in use. If a refresh token is lost, log in again rather than reusing the old one.

Login distinguishes local clients from browser origins. Only Desktop, CLI, and other local origins use the renewable refresh chain; browser sessions do not take that path. When the same user logs in again from the same origin, the old session is notified that it was superseded and is disconnected. When another client drops unexpectedly, first check whether the same origin logged in again.

## Presence

Presence is recorded separately for Cloud, Desktop, and CLI. About 90 seconds without a heartbeat marks a session offline; the sweep interval is 30 seconds, with a minimum of 10 seconds. The user list therefore shows separate columns by form instead of one online flag. The Admin provides an entry to query presence by form.

## Unit tree

At startup, if the unit table is empty, the system creates initial units from a unit template. The unit tree is at most four levels deep.

A unit head can manage only the units they head and their descendants, and only on the unit-management and user-account paths. Requests outside that range are denied by the server. Hiding controls or confirming in the UI cannot replace server-side authorization.

## Levels and credits

**Levels** display time spent: experience equals the integer number of seconds sessions have run, the level cap is 200, and the experience required for the next level increases with the current level. Levels do not unlock resources.

**Credits** govern usage: each user has an integer credit account with balance, cumulative issuance, cumulative consumption, and a daily grant of 1000 by default. Credits count model requests, with one credit deducted per request; they are not a token budget, and token usage is metered separately. When the balance is insufficient, new requests are rejected by quota and return a snapshot of the remaining allowance. Administrator accounts are not charged credits but still record request counts.

## Worker cards and threads

| Concept | Meaning |
| --- | --- |
| Worker card (`.worker-card.json`) | Portable agent definition document with identifier, name, description, icon, prompts, capabilities, interaction, runtime settings, and preset publication state |
| Thread / session | Continuous execution unit after an agent is invoked; one agent can hold several independent task threads |

Sessions bind to an agent by agent identifier, and task threads remain independent. After a preset agent is published, you can control which units see it and which fields bound users may change.

Preset cards are not loaded from disk by default; an administrator must explicitly configure a card directory before they appear. Approval modes are `suggest`, `auto_edit`, and `full_auto`, with `full_auto` as the default.

## Data isolation

Sessions, tasks, workspaces, tools, and channel bindings are isolated by user ownership, and user-facing handlers verify ownership item by item. Cloud file and execution boundaries are enforced by a sandbox: read, write, and execute operations run in each user's own container, mounting only that user's directory.

Quotas, levels, and presence are account-level; model configuration and preset agents are unit-level or global-level.

## Boundaries

- Tokens cannot be parsed offline; revocation relies on database lookup, and old tokens stop working immediately after replacement.
- Replaying a refresh token revokes the whole login family; log in again instead.
- Credits are deducted per request and are not a token budget.
- A unit head manages only units and users within their scope and cannot enter other admin sections.
- A worker card is an agent definition document; a thread is an execution unit. They are different layers.
- The system does not ship disk preset agent cards; without a configured card directory there are no preset cards to choose from.
