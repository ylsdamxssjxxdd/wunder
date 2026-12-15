---
title: 桌面版部署
nav_title: 安装与迁移
summary: 桌面版系统要求、安装包、首次启动、数据位置、迁移与卸载。
updated_at: 2026-12-15
---

# 桌面版部署

wunder 桌面版是本地 AI 工作台，个人用户的默认入口。装在自己的电脑上，程序与引擎在同一进程运行，不需要先部署服务端，也不监听端口。

## 系统与安装包

| 平台 | 要求 | 产物 |
| --- | --- | --- |
| Windows 7 | 32 位 x86（老设备） | `wunder-desktop-<版本>-win7-x86-setup.exe` |
| Windows 10/11 | 64 位 x64 | `wunder-desktop-<版本>-win10-x64-setup.exe` |
| Linux | x64 / arm64，Ubuntu 18.04 基线 | `wunder-desktop-<版本>-linux-x64.run` 或 `wunder-desktop-<版本>-linux-arm64.run` |

- **Windows**：运行安装程序。组件页默认全选桌面版、命令行与补充组件（Python、Node、Git、ripgrep、FFmpeg、7-Zip、PowerShell 等），不需要的可以逐项取消。勾选桌面版会创建桌面快捷方式与开始菜单项；安装目录默认 `%USERPROFILE%\.wunder`，可以改。
- **Linux**：给 `.run` 加执行权限后运行。安装过程没有提问，桌面版、命令行与全部补充组件一次装好，并创建应用菜单项与桌面图标；不需要 FUSE 或管理员权限。默认安装到 `~/.wunder`，可用 `--home=PATH` 或预先设置非空的 `WUNDER_HOME` 指定其他目录。检测到已有安装时原地升级，配置、会话与工作区保留。安装需要系统有 `xz`（Ubuntu 18.04 及更新版本默认自带，最小化系统请安装 `xz-utils`）。
- 另提供 `.portable` 单文件（首次启动解压到同一布局）与 `.tar.gz` 目录归档。
- 装好后桌面的可执行文件是 `bin/wunder-desktop`（Windows 为 `bin\wunder-desktop.exe`），命令行是 `bin/wunder-cli`。Linux 安装器会把 `wunder-desktop`、`wunder-cli` 与 `wunder` 命令链接到 `~/.local/bin`；Windows 安装器在勾选命令行时把 `bin` 加入当前用户 `PATH`，新开终端即可直接运行。

## 首次启动

1. 启动 wunder 桌面版，进入「默认工作区」与新会话。
2. 还没有配置模型时，输入区上方会提示「还没有配置模型，先添加一个模型再开始对话。」点「配置模型」会打开「设置 → 模型」并新建一条模型配置；也可以自己到「设置 → 模型 → 添加模型」配置。具体步骤见[桌面版使用](desktop-usage.md)。
3. 默认工作区的工作目录为空。可把文件拖进左栏「工作目录」，或新建一个绑定本地文件夹的工作区。界面说明见[桌面版界面](desktop-ui.md)。

## 本地数据

| 内容 | 位置 |
| --- | --- |
| 根目录 | 安装根（`WUNDER_HOME`），默认 `%USERPROFILE%\.wunder` 或 `~/.wunder`；非空 `WUNDER_HOME` 优先 |
| 工作区 | `<根目录>/workspace`（默认工作区；界面里新增的工作区可指向其他本地文件夹） |
| 配置 | `<根目录>/config`（`desktop.settings.json`、`wunder.yaml`、技能与提示词等） |
| 会话数据 | `<根目录>/data`（SQLite） |
| 临时目录 | `<根目录>/temp`（`WUNDER_DESKTOP_TEMP_ROOT` 或 `--temp-root` 可改） |
| 预置组件 | `<根目录>/opt`（桌面版与命令行共用） |
| 本地备份 | `<根目录>/backups`（保留最近 5 份） |
| 日志 | `<根目录>/logs`（启动日志与崩溃日志） |

备份与恢复在「设置 → 数据与恢复」里操作，只打包 `config` 与本地数据库，不包含工作区文件；工作区文件请用文件管理器单独备份。操作步骤见[桌面版使用](desktop-usage.md)。

## 迁移与卸载

- **迁移**：换机器时复制整个安装根，配置、会话、工作区和 `opt/` 组件会一起过去。在新机器上保持相同安装根路径（默认 `~/.wunder`）最省事；如果安装根或用户名变了，启动后确认左栏工作区的工作目录，需要时新建一个指向新位置的工作区。
- **启动恢复**：启动时会恢复上次未完成的任务状态，并把旧版残留的临时目录合并到 `<根目录>/temp`。
- **卸载**：Windows 从开始菜单「心舰」或系统设置里卸载；Linux 运行 `<安装根>/uninstall.sh`。卸载会移除程序、安装时选中的组件、命令链接和快捷方式，保留 `config`、`data`、`workspace`、`logs` 等用户数据。
- 在线升级见[桌面版使用](desktop-usage.md)，运行环境与预置组件版本见[桌面版运行环境](desktop-runtime.md)。
