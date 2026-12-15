---
title: 聊天 WebSocket
summary: `/wunder/chat/ws` 的握手步骤、客户端消息与服务端事件、终态判断、断线补事件与审批回传方式。
updated_at: 2026-12-15
---

# 聊天 WebSocket

`/wunder/chat/ws` 既是事件推送通道，也是控制通道：启动执行、断线续传、观察、取消和回传审批都在同一条连接上完成。桌面版与云端版的实时会话共用它。

需要自己实现聊天客户端或接入实时事件流时使用这条接口；直接使用桌面版、云端版界面不需要手动建立连接。

## 握手与启动

1. 通过 HTTP 接口创建会话，拿到会话 ID；
2. 连接 WebSocket 地址 `/wunder/chat/ws`；
3. 发送 `connect` 完成握手；
4. 收到 `ready`；
5. 发送 `start` 启动执行；
6. 持续消费 `event`，直到本轮收到终态事件。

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
  "payload": { "content": "继续整理刚才那份周报", "stream": true }
}
```

## 客户端消息

| `kind` | 作用 |
| --- | --- |
| `connect` | 握手与协议协商 |
| `start` | 启动一次执行 |
| `resume` | 断线后补齐落下的事件 |
| `watch` | 只观察某个会话的运行状态 |
| `cancel` | 取消当前执行 |
| `approval` | 回传审批决定 |
| `ping` | 保活 |

服务端返回 `ready`、`event`、`error` 和 `pong`。`turn_terminal` 表示单轮执行进入终态，客户端据此停止等待。

## 约定

- `start` 必须显式带会话 ID；正文放在 `content` 字段，不使用 HTTP 接口的 `question` 字段。
- `resume` 用于补齐断线期间漏掉的事件；`watch` 只观察运行状态。两者用途不同，不能互相替代。
- 这条连接上的审批只处理经它下发的审批项。
- 断线后重新连接同一地址，再按场景发送 `resume` 或 `watch`。桌面版断线由前端自动重连，用户不需要手动操作。

## 边界

- 这条连接不负责创建会话，会话创建走 HTTP 接口。
- 事件推送以单轮执行终态或取消结束；等待审批和等待人工输入期间连接保持，线程仍处于运行生命周期。
- 一份审批决定只对应下发它的连接或渠道；关闭连接后审批不会自动转移。
- 断线重连不会重放全部历史，`resume` 只补齐连接断开期间漏掉的事件；完整历史通过会话查询接口分页读取。
