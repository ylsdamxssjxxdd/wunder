---
title: 命令行运行环境
nav_title: 环境与自检
summary: 运行方式、配置层级、权限边界与故障排查。
updated_at: 2026-12-15
---

# 命令行运行环境

命令行在本机直接调用引擎，不经过服务端，也不启动图形界面。它和桌面版共用 `WUNDER_HOME`、引擎配置、SQLite 数据和 `opt/` 补充组件；单独使用时只是少一个界面。

## 组成

| 部分 | 默认位置 | 作用 |
| --- | --- | --- |
| 程序 | `<安装根>/bin/wunder-cli` | 单二进制；Windows 为 `wunder-cli.exe` |
| 引擎配置 | `$WUNDER_HOME/config/wunder.yaml` | 模型、工具、审批策略等运行配置，与桌面版共用 |
| 用户配置 | `$WUNDER_HOME/config.toml` | 命令行用户层，优先级更高 |
| 档案配置 | `$WUNDER_HOME/profiles/<name>.toml` | 用 `-p/--profile` 叠加 |
| 项目配置 | `<工作区>/.wunder/config.toml` | 随项目生效的用户层配置 |
| 运行时目录 | `$WUNDER_HOME/temp` | 会话临时文件、编辑器草稿等；`--temp-root` 可改 |
| 数据目录 | `$WUNDER_HOME/data` | SQLite 会话、历史与设置；`WUNDER_STORAGE_DATA_ROOT` 可覆盖 |
| 补充组件 | `$WUNDER_HOME/opt` | Python、Git、搜索、浏览器等 |

## 启动形态

- **交互界面**：`stdin`、`stdout`、`stderr` 全是 TTY 时进入全屏 TUI；支持鼠标、粘贴图片、拖入文件和快捷键。
- **一次性执行**：任一标准流不是 TTY 时自动降级为无界面执行，适合管道、定时脚本和 CI。
- **显式脚本入口**：需要稳定输出契约时使用 `wunder-cli exec`，配 `--json` 输出 JSONL。
- **不监听端口**：命令行没有 HTTP 服务或后台守护进程。`cloud` 相关子命令只会发起出站连接。

## 配置层级

用户配置优先级从低到高：

1. 内置默认值
2. `$WUNDER_HOME/config.toml`
3. `-p <name>` 指定的 `profiles/<name>.toml`
4. `<工作区>/.wunder/config.toml`
5. 命令行参数

常用用户配置项：

```toml
model = "my-model"
model_reasoning_effort = "medium"     # low | medium | high
approval_policy = "never"             # never | on-request | suggest
sandbox_mode = "workspace-write"      # workspace-write | read-only | danger-full-access
project_doc = true                    # 新线程快照工作区 AGENTS.md
project_doc_max_bytes = 32768
language = "zh-CN"                    # zh-CN | en-US
notify = "bell"                       # off | bell | osc9 | 命令
notify_when = "unfocused"             # always | unfocused

[provider]
base_url = "https://api.example.com/v1"
api_key = ""
max_context = 128000
```

- `/config edit` 打开编辑器修改 `~/.wunder/config.toml`，保存后立即投影到当前会话。
- `/model add` 会把新端点写入与桌面版共用的引擎配置。
- 用 `wunder-cli config validate` 检查 TOML 语法与键名；`--strict-config` 遇到未知键直接报错。
- `wunder-cli config show` 会列出每个值的来源层，排查“改了配置没生效”时先看这里。

## 权限边界

命令行的默认策略是 `approval_policy = never`、`sandbox_mode = workspace-write`：工作区内读写和执行免批准，工作区边界由沙箱约束。

| 维度 | 值 | 行为 |
| --- | --- | --- |
| 审批策略 | `never` | 从不询问，由沙箱边界兜底 |
|  | `on-request` | 写入免批，执行与受控操作需要批准 |
|  | `suggest` | 写入和执行都需要批准 |
| 沙箱范围 | `workspace-write` | 只能读写工作区目录 |
|  | `read-only` | 写入与执行需要批准；非交互时等于拒绝 |
|  | `danger-full-access` | 放开全盘访问，风险由使用者承担 |

- 交互中用 `/permissions` 查看当前策略，`/permissions never`、`/permissions workspace-write` 等直接切换。
- `!` 直接执行 shell 只在审批策略为 `never` 时可用；其他策略会提示先切换。
- 非交互执行中的写入、命令同样受审批策略和沙箱约束；`read-only` 下被拒绝的操作不会弹窗等待。
- 工作区切换后，文件工具、`!` 命令、补全和 Git 状态都以切换后的目录为边界。

## 自检与排错

`wunder-cli doctor` 检查启动目录、临时目录、项目根、用户 ID、模型、审批模式、配置文件、i18n 消息、提示词根、技能运行器与 TLS 根证书；`--verbose` 会附上生效的 `allow_commands`、`allow_paths`、`skills_paths` 等摘要。`--tls-probe <url>` 用当前证书根探测 HTTPS 地址。

按下面顺序定位：

| 现象 | 检查 |
| --- | --- |
| 提示找不到配置或路径异常 | `echo $WUNDER_HOME`、`wunder-cli config path`，确认没有被 `--config`、`-C` 覆盖 |
| 命令执行、Python、Git 不可用 | 看 `$WUNDER_HOME/opt` 是否导入补充包，或运行 `wunder-cli doctor --verbose` |
| 配置改了不生效 | `wunder-cli config show` 看来源层，检查 workspace `.wunder/config.toml` 或 profile 是否覆盖 |
| 模型请求失败 | `config show` 确认模型名与端点，`--tls-probe` 检查证书链，检查代理环境变量 |
| 写入或命令被拒绝 | `/permissions` 查看审批策略与沙箱，确认目标路径在工作区内 |
| 界面乱码或错位 | 终端编码改为 UTF-8，设置完整的 `TERM`（如 `xterm-256color`） |
| 会话状态异常 | 退出后用 `wunder-cli trajectory <session>` 查看记录，必要时用 `--temp-root` 隔离测试 |

## 命令行没有的东西

- 没有图形界面、托盘、系统通知和语音输入；图片通过粘贴、拖入或 `--attach` 附加。
- 没有 `cloud`、`channel`、`knowledge` 等斜杠命令；云端连接走 `cloud` 子命令，知识库与其他形态的入口不同。
- 没有独立的管理界面或服务端面板；需要多用户治理时使用[管理端部署](admin-deploy.md)。
- 定时任务没有专门的斜杠命令，但引擎的定时任务工具在工具启用后可用，任务数据与其他本地形态共用。

环境与启动参数见[命令行部署](cli-deploy.md)，界面交互见[命令行界面](cli-ui.md)，子命令与斜杠命令见[命令行使用](cli-usage.md)。
