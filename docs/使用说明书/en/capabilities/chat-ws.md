---
title: Chat WebSocket
summary: The `/wunder/chat/ws` handshake, client messages and server events, terminal detection, resuming missed events, and returning approvals.
updated_at: 2026-12-15
---

# Chat WebSocket

`/wunder/chat/ws` is both an event channel and a control channel: starting a run, resuming after a disconnect, watching, cancelling, and returning approvals all happen on the same connection. Desktop and Cloud realtime sessions share it.

Use this interface when implementing a chat client or connecting to the realtime event stream; the Desktop and Cloud interfaces establish this connection themselves.

## Handshake and start

1. Create a session through the HTTP API and keep its session ID;
2. Connect to `/wunder/chat/ws`;
3. Send `connect` to complete the handshake;
4. Receive `ready`;
5. Send `start` to begin a run;
6. Consume `event` until the turn reaches its terminal state.

```json
{
  "kind": "connect",
  "request_id": "req_connect_01",
  "payload": { "protocol_version": "1.0", "client_name": "my-chat-ui" }
}
```

```json
{
  "kind": "start",
  "request_id": "req_start_01",
  "session_id": "sess_xxx",
  "payload": { "content": "Continue the weekly report from earlier", "stream": true }
}
```

## Client messages

| `kind` | Purpose |
| --- | --- |
| `connect` | Handshake and protocol negotiation |
| `start` | Start one run |
| `resume` | Replay events missed during a disconnect |
| `watch` | Observe a session's running state |
| `cancel` | Cancel the current run |
| `approval` | Return an approval decision |
| `ping` | Keepalive |

The server returns `ready`, `event`, `error`, and `pong`. `turn_terminal` marks the end state of a single turn, and clients can use it to stop waiting.

## Conventions

- `start` must include the session ID explicitly; the message body goes in `content`, not in the HTTP API's `question` field.
- `resume` replays events missed during a disconnect; `watch` only observes running state. They serve different purposes and cannot replace each other.
- An approval on this connection only handles approval items delivered through it.
- After a disconnect, reconnect to the same address and send `resume` or `watch` as appropriate. Desktop reconnects automatically; users do not need to intervene.

## Boundaries

- This connection does not create sessions; session creation goes through the HTTP API.
- Event delivery ends at the turn's terminal state or cancellation. The connection stays open while waiting for approval or human input, and the thread remains inside its run lifecycle.
- An approval decision belongs only to the connection or channel that delivered it; closing the connection does not transfer the approval.
- A reconnect does not replay the full history: `resume` only fills in events missed while disconnected. Read full history through the paged session query API.
