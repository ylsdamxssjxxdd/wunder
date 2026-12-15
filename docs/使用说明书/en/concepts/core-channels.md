---
title: Channels
summary: Support across Feishu, QQ, WeChat iLink, XMPP, and generic webhooks; binding resolution, inbound and outbound queues, rate limits, attachments, callback verification, and the debugging order.
updated_at: 2026-12-15
---

# Channels

A channel does two things: it parses messages from an external platform into a unified inbound shape, and it posts unified outbound replies back to that platform. Execution stays in the engine; channels do not copy business logic, keep their own store, or change thread semantics. One task thread can receive a message from Cloud, continue in Feishu, and finish in Desktop.

Forms (Desktop, Android, Cloud, CLI, Server) describe how the product runs and connects. Channels (Feishu, QQ, WeChat, and others) are external platforms. They are different layers.

## Support

- **Feishu `feishu`**: long connection plus webhook, fully implemented, with a dedicated webhook endpoint.
- **QQ Bot `qqbot`**: long connection plus webhook, fully implemented, with a dedicated webhook endpoint.
- **WeChat iLink `weixin`**: long connection (iLink long polling), fully implemented.
- **XMPP `xmpp`**: long connection plus webhook, disabled by default. While disabled it is only a placeholder and both send and receive return a "not enabled" message; it becomes a real implementation only after explicit enabling.
- **WeCom `wechat`**: webhook only, partial implementation (send, receive, and signature check), no long connection.
- **Official Account `wechat_mp`**: webhook only, partial implementation, no long connection.
- **WhatsApp Cloud `whatsapp_cloud`**: webhook only, partial implementation, no long connection.

Only four channels use a long connection: Feishu, QQ Bot, XMPP, and WeChat `weixin`. WeCom, the Official Account, and WhatsApp Cloud are pure webhook callbacks.

These platforms have no adapter: Telegram, Discord, Slack, LINE, and DingTalk. They exist only as generic webhook directory entries through the generic endpoint and generic parser. There is no platform-specific signature check, rich-text mapping, attachment download, or proactive push. They can exchange text through generic webhooks, but they are not "supported channels" in the adapter sense.

## Binding resolution

Inbound messages are matched against bindings by specificity, taking the single best match; ties fall back to priority. The dimensions are peer ID (exact match, wildcard supported), peer kind (direct-message kinds are treated as the same group), account ID (empty means wildcard), and channel (empty means wildcard).

The winning binding provides the target agent and tool overrides, which then decide the workspace. An empty workspace, or the aliases `default` and `__default__`, resolve to the user's default agent workspace. In the Server form, workspaces are flattened to one cloud directory per user, so files from different channels land in the same place.

## Inbound, outbound, and rate limits

Inbound uses a bounded queue: capacity 512, concurrency 8, enqueue timeout 80 ms. A full queue or enqueue timeout is treated as backpressure and returns "queue busy" instead of piling up. The visible effect is a platform retry or a short delay, not silent message loss.

Outbound uses a persistent queue with exponential backoff: polling interval 500 ms, batch size 50, maximum 5 attempts, backoff base 2 seconds, cap 60 seconds.

Outbound delivery has a switch. When turned off, delivery makes one synchronous attempt at enqueue and no longer retries in the polling loop. When debugging "messages arrive but no reply", check this switch first: if it is off and the synchronous attempt fails, the message stays in the outbound queue for manual handling.

Rate limiting uses a per-account token bucket for QPS plus a concurrency cap; both at 0 means unlimited. A throttled request does not consume concurrency and returns to the outbound queue for backoff retry.

## Attachments and media

Inbound media is downloaded, transcoded, and written into the channel's workspace before reaching the engine. Platform-specific files have their own download paths and also land in the workspace; pending files are represented by placeholders and fetched on demand.

Outbound attachments are extracted from text, Markdown, or workspace paths, then uploaded. Channel clients usually cannot open internal file paths, so replies send upload links rather than raw path strings.

## Webhook endpoints and verification

The generic endpoint is `POST /wunder/channel/{provider}/webhook`; Feishu and QQ Bot also have dedicated endpoints `POST /wunder/channel/feishu/webhook` and `POST /wunder/channel/qqbot/webhook`.

Verification differs by platform: some use a configured verification token, some use content signatures, and WeCom also verifies signatures and decrypts encrypted messages. The generic webhook does not perform platform-specific verification, so platforms using the generic endpoint should restrict source access at the gateway or reverse proxy.

## Debugging order

1. **Connection state**: for long-connection channels, check whether the connection process is running; webhook-only channels have no online concept and only depend on callbacks arriving.
2. **Did the callback arrive**: check the platform's push logs and the channel runtime log.
3. **Was it routed**: check the binding match and account enable state; a binding routed to another agent can look like no response.
4. **Arrived but no reply**: check the outbound queue for stuck records, whether the delivery loop is off, and whether rate limiting was hit.
5. **XMPP**: confirm it is enabled; while disabled it is a placeholder and reports "not enabled".

## Boundaries

- Telegram, Discord, Slack, LINE, and DingTalk have no adapters and appear only as generic directory entries.
- WeCom and the Official Account have no long connection; the long-connection channels are Feishu, QQ Bot, XMPP, and `weixin`.
- XMPP is disabled by default and acts as a placeholder until enabled.
- Channels carry only the target agent and tool overrides; business logic stays in the engine and Admin.
- Core capabilities are the same across channels; differences are protocol expression (rich text, attachments, cards) and whether a long connection exists.
- The inbound queue is bounded: capacity 512 and 80 ms enqueue timeout; overflow uses backpressure so the platform can retry.
- Outbound failures are not dropped; they stay in a persistent queue with exponential backoff for up to 5 attempts.
- Desktop and CLI do not go through the channel layer: Desktop calls the engine natively, and CLI uses its own entry point.

The WeChat-specific setup and troubleshooting steps are on [WeChat iLink Channel](../capabilities/weixin-channel.md).
