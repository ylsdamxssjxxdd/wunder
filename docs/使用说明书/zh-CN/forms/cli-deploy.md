---
title: 命令行部署
nav_title: 安装命令行
summary: 安装、启动参数、目录位置与首次检查。
updated_at: 2026-12-15
---

# 命令行部署

`wunder-cli` 是同一套引擎的终端入口，单个可执行文件，不装服务、不监听端口。它可以直接跟桌面版共用安装目录和配置，也可以单独构建使用。

## 系统要求

| 平台 | 版本与产物 |
| --- | --- |
| Windows | Windows 7 x86（GNU）、Windows 10/11 x64（MSVC），程序名 `wunder-cli.exe` |
| Linux | x64 / arm64，以 Ubuntu 18.04 sysroot 构建 |
| 终端 | 支持 UTF-8 与宽字符；建议使用 xterm 兼容终端。`TERM` 过简时边框和颜色会降级为纯文本 |

## 获取与安装

1. **随桌面版安装**：安装包已把命令行放在 `<安装根>/bin/wunder-cli`，Linux 下 `<安装根>/bin/wunder` 是指向它的兼容链接。`<安装根>/opt/` 里的命令、Git、搜索、Python 等补充组件也直接复用。
2. **单独构建**：在源码目录执行 `cargo build --release -p wunder-cli`，产物为 `target/release/wunder-cli`。独立放置时可执行文件就能启动，但 `opt/` 为空，需要另外导入补充包才能使用命令执行、Python、Git 等能力。
3. 把可执行文件所在目录加入 `PATH`，或直接用完整路径启动；无需安装服务、无需管理员权限。

## 启动方式

```bash
# 进入当前目录的交互界面
wunder-cli

# 指定工作区目录
wunder-cli -C ~/project

# 带初始提问进入交互界面
wunder-cli "列出当前目录并说明项目结构"

# 非交互执行一次任务
wunder-cli exec "统计工作区里的 Markdown 文件数量"

# 从标准输入读取任务
cat task.txt | wunder-cli exec -

# 指定界面语言
wunder-cli --lang en-US
```

- 无参数时，标准输入、标准输出、标准错误都是 TTY 才进入交互界面；被重定向或接入管道时自动退化为一次性执行，适合脚本和 `curl … |` 这类调用。
- 初始 `PROMPT` 也可以直接写在 `wunder-cli` 后面，进入界面后立即发送。
- 工作区默认是启动命令时所在目录，`-C/--cd DIR` 指定其他目录。

## 常用全局参数

| 参数 | 说明 |
| --- | --- |
| `-m, --model <NAME>` | 选择模型名，覆盖配置中的默认模型 |
| `--approval-mode <MODE>` | 审批策略：`on-request`、`never`、`suggest`；旧词 `auto_edit`、`full_auto` 仍可识别 |
| `-s, --sandbox <MODE>` | 沙箱边界：`read-only`、`workspace-write`（默认）、`danger-full-access` |
| `-C, --cd <DIR>` | 指定工作目录 |
| `--session <ID>` | 打开或创建指定会话 |
| `-p, --profile <NAME>` | 叠加 `~/.wunder/profiles/<NAME>.toml` |
| `--config <PATH>` | 指定基础引擎配置；默认是 `WUNDER_HOME/config/wunder.yaml` |
| `--temp-root <DIR>` | 指定运行时临时目录；默认 `WUNDER_HOME/temp` |
| `--user <ID>` | 逻辑用户 ID，单用户默认 `local_user` |
| `--lang <LOCALE>` | 界面语言，如 `zh-CN`、`en-US` |
| `--json` | 输出 JSONL 事件流（脚本场景） |
| `--no-stream` | 关闭流式输出 |
| `--attach <FILE>` | 给下一轮附加本地文件或图片，可重复；`exec` 与 `resume` 也有自己的同名参数 |
| `--strict-config` | 用户配置出现未知键时直接报错，便于检查拼写 |

完整参数以 `wunder-cli --help` 和各子命令的 `--help` 为准。

## 数据与文件位置

| 内容 | 默认位置 | 说明 |
| --- | --- | --- |
| 程序 | `<安装根>/bin/wunder-cli` | Windows 为 `wunder-cli.exe` |
| `WUNDER_HOME` | `~/.wunder` | 可用同名环境变量覆盖 |
| 引擎配置 | `$WUNDER_HOME/config/wunder.yaml` | 与桌面版共用同一份，由程序读写 |
| 用户配置 | `$WUNDER_HOME/config.toml` | 命令行用户层配置；优先级高于引擎配置 |
| 运行状态 | `$WUNDER_HOME/temp` | 可用 `--temp-root` 覆盖；旧版 `cli/WUNDER_TEMP` 会在启动时自动迁移 |
| 会话与业务数据 | `$WUNDER_HOME/data` | 默认 SQLite 存储，与桌面版共用 |
| 补充组件 | `$WUNDER_HOME/opt` | 桌面版导入的补充包也在这里 |
| 工作区 | 启动目录或 `-C` 指定的目录 | 也是默认沙箱边界 |

`--profile`、`--temp-root`、`--config` 等参数都只影响当前进程，不会改写其他形态的启动方式。

## 首次检查

```bash
wunder-cli doctor              # 路径、配置、资源、TLS 等基础诊断
wunder-cli doctor --verbose    # 附带生效的安全与配置摘要
wunder-cli config path         # 查看引擎配置、用户配置、profile 目录位置
wunder-cli config validate     # 校验各层配置能否解析
wunder-cli tool list           # 查看当前可用工具
```

需要检查 HTTPS 连通性时用 `wunder-cli doctor --tls-probe https://<host>`，它会使用当前证书根探测目标地址。

## 升级

覆盖可执行文件即可，`WUNDER_HOME`、配置与会话数据保留不动。随桌面版升级时由安装包统一替换程序与 `opt/` 组件。升级后先运行一次 `wunder-cli doctor`，确认配置单与技能运行器仍被识别。

环境组件与桌面版共用的路径见[桌面版运行环境](desktop-runtime.md)，启动后的界面与操作见[命令行界面](cli-ui.md)和[命令行使用](cli-usage.md)。
