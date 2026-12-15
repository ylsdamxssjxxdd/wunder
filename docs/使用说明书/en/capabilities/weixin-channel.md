---
title: WeChat iLink Channel
summary: Choosing between `weixin`, WeCom, and the Official Account; creating an account on Android; QR or manual onboarding; required and optional settings; and the debugging order for missing messages.
updated_at: 2026-12-15
---

# WeChat iLink Channel

`weixin` is its own channel; its parameters are not interchangeable with WeCom or the Official Account. Choose the channel by scenario first, then fill in the credentials and save as described below. Shared queueing, binding, and outbound rules are on [Channels](../concepts/core-channels.md).

## Choosing

| Scenario | Channel |
| --- | --- |
| WeCom app callback | `wechat` |
| WeChat Official Account callback | `wechat_mp` |
| iLink-protocol WeChat bot | `weixin` |

`weixin` long-polls for messages and must send the conversation context identifier with each reply. The bot token comes from a QR scan, and media travel through a CDN with separate encryption. `wechat` and `wechat_mp` use webhook callbacks and platform-native APIs.

## Create an account

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-channel-weixin.png" alt="Android new channel account screen: channel type weixin, account name, enable switch, get QR code, API Base, Bot Token, Bot ID, User ID, and advanced JSON">
  <figcaption><strong>New channel account</strong>: choose <code>weixin</code> as the channel type, set an account name, and turn on Enable. Tap Get QR code to scan, or enter the credentials manually below, then tap Save in the top right.</figcaption>
</figure>

QR onboarding:

1. In channel settings choose `weixin`, set an account name, and turn on Enable.
2. Tap Get QR code (labeled Scan to sign in on some screens), scan with WeChat, and confirm on the phone.
3. The bot token, bot ID, user ID, and endpoint are filled in automatically.
4. Tap Save to store the account. Without saving, long polling never starts.

QR codes expire. Refresh or request a new code when needed. On Android you can also enter the credentials manually instead of scanning.

## Settings

- **Required**: Bot Token and Bot ID, with the account enabled and long polling on.
- **Optional**: API Base (leave empty for the default), User ID, CDN address, bot type, allowed caller scope, polling and request timeouts, backoff after repeated failures, and routing tag.
- **Advanced JSON**: use when setting options not shown in the form; keep field names and values in valid JSON.

## Debugging

| Symptom | Check first |
| --- | --- |
| No messages arrive | Whether the account is enabled, long polling is on, the token and bot ID are valid, and the runtime session has not expired |
| Reply rejected for a missing conversation identifier | Whether the reply reuses the inbound message's conversation identifier and returns to the same conversation |
| Media missing | Whether media is enabled, the CDN address is reachable, the decryption key is correct, and the attachment is under the size limit |
| Session expires constantly | Usually a stale login: scan again for a new token and save |
| Settings changes have no effect | Whether Save was tapped, the account was re-enabled, and the long-connection process restarted |

## Relationship to other channels

`weixin` shares the same engine, tools, and permissions as other channels; a channel only handles message ingress and replies. Channel bindings and runtime logs are under Settings → Channels. Preset agent templates in Admin only reflect channel configuration and do not provide a separate message console.
