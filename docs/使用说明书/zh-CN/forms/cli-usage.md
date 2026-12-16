---
title: 命令行使用
nav_title: 使用
summary: 子命令、斜杠命令、脚本输出与常用操作步骤。
updated_at: 2026-12-16
---

# 命令行使用

命令行把模型对话、工具执行和本地数据放在一个终端里。下面按“怎么用”组织：先给可以直接照做的会话流程，再列子命令和斜杠命令的完整清单。

## 常用操作

### 跑通第一次会话

```bash
cd ~/project
wunder-cli
```

在输入框输入任务并回车，例如“列出当前目录，说明每个顶层文件的作用”。看到模型输出、工具调用卡片和最终回复即说明模型、工具与工作区都正常。首次使用先确认模型已配置，否则界面会提示用 `/model add` 添加端点。

### 执行一次性任务

```bash
wunder-cli exec "统计 src 下每个模块的文件数"
wunder-cli exec --output-last-message result.md "总结 README 的安装步骤"
cat prompt.txt | wunder-cli exec -
```

`exec` 不进入界面；提示词省略或传 `-` 时从标准输入读取。`-o/--output-last-message` 只把最后一条助手回复写入文件，适合流水线。会修改文件的任务需确认当前沙箱和审批策略允许写入。

### 继续历史会话

```bash
wunder-cli resume --last
wunder-cli resume <SESSION_ID>
wunder-cli resume <SESSION_ID> "接着上次的改动继续" --attach screenshot.png
```

会话 ID 可在界面 `/status`、`trajectory` 或会话列表中找到。`--all` 可查看其他工作区的会话。

### 附加文件和图片

三种方式任选：

- 拖文件或图片到终端窗口；
- 在界面里按 `Ctrl+V` 粘贴图片；
- 用 `/attach <路径>` 加入待发送附件，`/attach list` 查看，`/attach drop <序号>` 移除，`/attach clear` 清空；启动时也可用 `--attach <文件>`（可重复）。

附件只在下一轮请求发送，文本文件会按内容读取，图片直接进入模型上下文。

### 检查与排错

```bash
wunder-cli doctor
wunder-cli doctor --verbose
wunder-cli doctor --tls-probe https://api.example.com/v1/models
wunder-cli config show
wunder-cli config validate
wunder-cli tool list
```

`doctor` 只读检查本地路径、配置、资源与证书，不改配置。模型不通时先看 `config show` 的模型名和端点，再用 `--tls-probe` 判断证书或网络问题。

## 子命令

| 子命令 | 别名 | 作用 |
| --- | --- | --- |
| `exec` | `e` | 非交互执行一次任务；支持 `--json`、`--attach`、`-o/--output-last-message`、`--color auto|always|never` |
| `resume` | — | 恢复历史会话；`--last` 最近一条、`--all` 跨工作区、可带新提示词和 `--attach` |
| `trajectory` | — | 查看、搜索、导出线程轨迹 |
| `tool` | — | 不走智能体主循环，直接列出或运行工具 |
| `mcp` | — | 管理本地 MCP 服务器 |
| `skills` | — | 管理当前用户的本地技能 |
| `config` | — | `show` / `path` / `validate` |
| `doctor` | — | 诊断本地运行环境 |
| `cloud` | — | 登录云端、管理设备互通、云端工作区、线程与审批 |
| `completion` | — | 生成 shell 补全脚本 |
| `stress-thread` | — | 生成合成线程做渲染压测 |

### trajectory

```bash
wunder-cli trajectory                    # 最近线程
wunder-cli trajectory <SESSION_ID>
wunder-cli trajectory --search "关键字"  # 正文搜索，最多 20 个命中
wunder-cli trajectory --item <ITEM_ID>   # 查看单条正文
wunder-cli trajectory --turn <ROOT_TURN_ID> --limit 120
wunder-cli trajectory --before 120       # 向更旧记录翻页（与 --after 互斥）
wunder-cli trajectory --raw              # 输出投影 JSON
wunder-cli trajectory --export trace.jsonl
wunder-cli trajectory --export -         # 导出到 stdout
```

`--export` 不能和 `--search`、`--item`、`--before`、`--after`、`--turn` 同时使用。导出内容是完整 JSONL，适合离线分析。

### tool

```bash
wunder-cli tool list
wunder-cli tool run read_file --args '{"path":"README.md","limit":80}'
wunder-cli tool run list_files --args '{"path":".","top_level_only":true}'
```

工具名和参数与模型看到的工具一致；`tool list` 会同时列出内置工具、内置技能名与本地可用项。该命令不创建对话轮次，适合验证工作区权限或单个工具。

### mcp

```bash
wunder-cli mcp list
wunder-cli mcp get <name>
wunder-cli mcp add <name> --endpoint https://example.com/mcp --transport streamable-http --allow-tools tool_a,tool_b
wunder-cli mcp enable <name>
wunder-cli mcp disable <name>
wunder-cli mcp test <name>
wunder-cli mcp login <name> --bearer-token <TOKEN>
wunder-cli mcp logout <name>
wunder-cli mcp remove <name>
```

`mcp list --json` / `mcp get <name> --json` 便于脚本读取。`login` 的凭据存储在本地用户工具配置中，不要把 Token 写进命令历史或提交到仓库。

### skills

```bash
wunder-cli skills list
wunder-cli skills root
wunder-cli skills upload ./my-skill.zip
wunder-cli skills upload ./my-skill --replace
wunder-cli skills enable my-skill
wunder-cli skills disable my-skill
wunder-cli skills remove my-skill
```

`upload` 支持 `.zip`、`.skill` 或技能目录；`--replace` 在冲突时覆盖已有文件。`skills list --json` 供脚本使用。

### config 与 completion

```bash
wunder-cli config show       # 生效值及来源层
wunder-cli config path       # 引擎、用户、profile、项目配置路径
wunder-cli config validate   # 校验各层配置
wunder-cli completion bash > ~/.local/share/bash-completion/completions/wunder-cli
wunder-cli completion zsh
wunder-cli completion fish
```

### cloud

`cloud` 是命令行的云端连接入口，全部操作走服务端 API，不在本机监听端口。

```bash
wunder-cli cloud login --server http://<host>:18000 -u <username>
wunder-cli cloud status
wunder-cli cloud models
wunder-cli cloud refresh
wunder-cli cloud devices
wunder-cli cloud agents
wunder-cli cloud logs --flush
wunder-cli cloud logout
```

互通与远程操作常用命令：

```bash
wunder-cli cloud ws ls [PATH] [--offset N] [--limit N]
wunder-cli cloud ws cat <PATH> [--lines 200]
wunder-cli cloud ws pull <REMOTE_PATH> [-o LOCAL_PATH] [--force]
wunder-cli cloud ws push <LOCAL_PATH> [-d REMOTE_PATH]
wunder-cli cloud threads [--to cloud|device:<id>] [--limit 50] [--json]
wunder-cli cloud thread show <THREAD_ID> [--to ...] [--limit 20] [--raw]
wunder-cli cloud thread cancel <THREAD_ID> [--to ...]
wunder-cli cloud thread answer <THREAD_ID> <APPROVAL_ID> approve_once|approve_session|deny [--to ...]
wunder-cli cloud send [--to ...] [--thread ID] [--title TITLE] [--agent AGENT] [--attach] [--seconds 180] "消息"
wunder-cli cloud watch --thread <THREAD_ID> [--to ...] [--seconds 300]
wunder-cli cloud audit [--limit N] [--offset N] [--action ACTION] [--device DEV] [--since T] [--until T] [--csv]
wunder-cli cloud approve <COMMAND_ID> [--yes]
wunder-cli cloud share off|summary|full
```

`share` 设定本机的共享范围：`off` 关闭，`summary` 只共享状态摘要，`full` 允许按授权访问工作区与线程。来自云端的已授权操作不逐项等待本机确认，详见[互通权限](../capabilities/interlink.md)。

## 交互会话与斜杠命令

在输入框输入 `/` 打开命令面板，命令只显示一句用途；需要参数时选中命令后再补值，`/model add` 这类多步配置会逐项询问。`/help` 与命令面板列出同一组命令。

| 命令 | 作用与参数 |
| --- | --- |
| `/help`（`/h`） | 列出斜杠命令 |
| `/status` | 显示会话 ID、模型、工具调用模式、审批模式、沙箱、上下文与 token 用量、工作目录和临时目录 |
| `/resume`（`/r`） | 恢复历史线程：无参数打开选择器，支持 `list`、`last`、序号（1 起）、会话 ID 和 `--all`；选择器 `↑↓` 选择、`Enter` 确认、`Esc` 取消 |
| `/trajectory`（`/trace`） | 打开当前线程的轨迹视图；带会话 ID 时查看指定线程 |
| `/new` | 新建线程；当前运行中的轮次转到后台继续 |
| `/clear`（`/cls`） | 清屏并新建线程 |
| `/model` | 查看模型状态；`/model <模型名>` 切换；`/model low|medium|high` 改推理强度；`/model <模型名> <强度>` 同时设置；`/model add [API地址 API Key 模型名 [最大上下文]]` 添加端点，参数不足时进入逐项向导 |
| `/permissions`（`/perm`） | 查看审批策略、沙箱与工作区边界；`/permissions never|on-request|suggest` 改审批，`/permissions workspace-write|read-only|danger-full-access` 改沙箱 |
| `/plan [需求]` | 把请求包装成先给计划再执行的提示；任务运行中不能执行 |
| `/goal` | 查看持续目标；`/goal <目标>` 创建，`/goal edit <目标>` 修改，`/goal pause`、`/goal resume`、`/goal clear` 控制；目标按会话保存 |
| `/edit` | 在外部编辑器修改当前草稿（同 `Ctrl+G`） |
| `/init [force]` | 在当前工作目录生成 `AGENTS.md` 模板；已存在时提示，`force` 覆盖 |
| `/attach [list|clear|drop <序号>|<路径>]` | 管理下一轮附件 |
| `/diff` | 查看工作区 Git 变更 |
| `/review [要求]` | 让助手评审当前变更 |
| `/skills [list|enable <名>|disable <名>|root]` | 查看并开关本地技能 |
| `/mcp [list|get|add|enable|disable|remove|login|logout|test] ...` | 管理 MCP 服务器；不带参数或 `?` 显示用法 |
| `/rename <标题>` | 重命名当前线程 |
| `/compact` | 把当前上下文压缩成摘要 |
| `/context` | 查看上下文窗口构成 |
| `/config [show|edit]` | 查看会话配置快照，或用编辑器修改 `~/.wunder/config.toml`；其他参数会提示用 `/model add` 配端点 |
| `/exit`、`/quit`（`/q`） | 退出 |

部分命令（如 `/model`、`/plan`、`/config`、`/compact`、`/rename`）需要等待当前轮次完成；界面会给出提示，直接等运行结束再执行即可。

## 脚本与 JSONL

`wunder-cli exec --json "任务"` 输出 JSONL，事件顺序为：

1. `thread.started` —— 线程 ID；
2. `turn.started`；
3. `item.started` / `item.updated` / `item.completed` —— 模型文本、工具调用、命令输出等条目，带稳定 ID 与类型；
4. `turn.completed` 或 `turn.failed`；
5. 发生请求级错误时输出 `error`。

长文本与命令输出在 JSONL 中按上限截断并保留尾部，末尾带截断标记，避免脚本一次性读入巨量内容。脚本里优先解析这些事件，而不是解析人类可读输出。

## 交互中的并发与中断

- 任务运行中可以继续输入并回车，消息进入队列；输入框为空时按 `↑` 或 `Alt+Up` 取回最后一条排队消息编辑。
- `Esc` 中断当前轮次；阅读位置不在底部时第一次 `Esc` 只回到最新。空闲时 `Esc` 清空草稿。
- `Ctrl+C` 先清草稿或取消模型向导；运行中按一次中断，短时间内再按一次退出；空闲时按两次退出。`/exit` 可一步退出。
- `Ctrl+L` 清屏并新建线程，`Ctrl+N` 只新建线程，正在运行的轮次不被打断。`Ctrl+T` 打开完整转录，`Alt+R` 切换纯文本原始输出。

## 命令行形态的边界

- 没有图形界面、托盘、系统通知、语音输入和截图附件；桌面控制工具自己的截图仍会随工具结果回传模型。
- `cloud` 是子命令，不是斜杠命令；渠道、知识库没有命令行管理界面。
- 长期记忆、定时任务可用引擎工具管理（工具启用时），但没有专门的管理面板；数据与其他本地形态共用。
- 管理端的多用户治理、发布更新和调试面板见[管理端部署](admin-deploy.md)与[管理端使用](admin-usage.md)。

启动参数与目录见[命令行部署](cli-deploy.md)，配置层级和权限模型见[命令行运行环境](cli-runtime.md)，界面与键位见[命令行界面](cli-ui.md)。
