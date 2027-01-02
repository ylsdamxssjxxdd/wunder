---
title: 桌面版运行环境
nav_title: 运行环境
summary: 桌面版的单进程结构、安装根下的预置组件与版本、运行时设置、系统依赖、数据库和端口。
updated_at: 2026-12-15
---

# 桌面版运行环境

桌面版把引擎装进同一个进程：界面、智能体调度与工具执行都在本机跑，不经本机 HTTP/WebSocket 中转，不需要另外起服务。它依赖程序本体和安装根下的预置组件，模型调用、网页抓取和云端访问按需发起出站请求。

## 组成

| 部分 | 位置 | 作用 |
| --- | --- | --- |
| 程序本体 | Windows：`bin/wunder-desktop.exe`；Linux：`app/desktop/` | 界面（Slint）与引擎，自带所需运行库 |
| 启动入口 | Windows：`bin/wunder-desktop.exe`；Linux：`bin/wunder-desktop` | Linux 启动器导出 `WUNDER_HOME` 后执行 `app/desktop/AppRun` |
| 预置组件 | `<安装根>/opt/` | Python、Node、Git、Bash、ripgrep、FFmpeg、7-Zip、PowerShell、浏览器 |
| 配置与数据 | `<安装根>/config/`、`<安装根>/data/` | `desktop.settings.json`、`wunder.yaml`、技能、SQLite 会话与日志 |
| 临时目录 | `<安装根>/temp/` | 会话临时文件、截图与浏览器临时帧 |

## 预置组件

桌面版与命令行共用同一份 `opt/`，装桌面版就等于装好了命令行的运行环境。组件版本跟随补充包走，不随程序本体升级。

| 组件 | 版本 | 给谁用 |
| --- | --- | --- |
| `opt/python` | Windows 7 为 3.8.10；Windows 10+ 为 3.13.7；Linux 为 3.13.18 | 智能体写脚本、跑 Python 工具 |
| `opt/node`（Windows 10+）或 Playwright 驱动 | Windows 10+ 为 Node.js 26 LTS；Windows 7 与 Linux 使用 Playwright 驱动自带的 Node（Win7 为 x86 桥接） | `.js` / `.ts` 脚本与 npm 工具 |
| `opt/git` | Windows 7 为 MinGit 2.46.2；Windows 10+ 为 MinGit 2.56.1；Linux 为 2.46.2 源码编译 | clone、补丁、仓库操作 |
| `opt/bash`（Windows）或系统 bash（Linux） | Windows 7 为 2.46.2、Windows 10+ 为 2.56.1 的 bash 闭包；Linux 使用系统 bash | 写文件的 `.sh` 语法校验 |
| `opt/rg` | Windows 7 为 14.1.0；Windows 10+ 为 16.0.0；Linux 为 14.1.1 | 搜索内容与命令行检索 |
| `opt/ffmpeg` | Windows 7 与 Linux 为静态 4.4.1（不含 `ffprobe`）；Windows 10+ 为静态 6.1.1（含 `ffprobe`） | 抽帧、抽音轨、转码 |
| `opt/7zip` | Windows 7 与 Linux 为 25.01；Windows 10+ 为 26.06 | 压缩包打包与解压，含 `.7z` / `.rar` |
| `opt/browser` | Windows 7 内置 Supermium 150（Chromium 150，平铺在 `chrome-win/`）；Windows 10+ 使用系统 Edge/Chrome；Linux amd64 为 Chrome for Testing 130，arm64 为 Chromium 130（Playwright 注册表布局） | 浏览器工具的离线内核；Windows 7 由 `WUNDER_BROWSER_BIN` 指向，Linux 由 `PLAYWRIGHT_BROWSERS_PATH` 指向 |
| `opt/powershell` | Windows 7 为 PowerShell 7.1.7；Windows 10+ 为 7.7.0 | Windows 命令执行的默认 shell |

## 更改路径与导入补充包

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-desktop-runtime.png" alt="桌面版设置运行时页：Python、Git、rg、FFmpeg、浏览器、shell、Node、Bash 路径输入框与导入补充包按钮">
  <figcaption><strong>运行时设置</strong>：每类工具可指定可执行文件路径，留空自动检测；底部「导入补充包…」把包里的组件解压到共享 `opt/`，桌面版与命令行共用。</figcaption>
</figure>

- 在「设置 → 运行时」点「导入补充包…」，选择携带 `opt/` 运行树的 zip 或 tar.gz 补充包。导入会覆盖包内对应组件目录，写入 `$WUNDER_HOME/opt`（默认 `~/.wunder/opt`）；设置了 `WUNDER_HOME` 时使用该目录。
- 每项路径留空则自动检测；手填后保存，对新启动的工具生效。`.py` 使用 Python，`.js` / `.ts` 使用 Node，`.sh` 使用 Bash，`.ps1` 使用上面的 shell 路径；命令执行使用 shell 路径与预置 PowerShell（Windows）。
- 使用系统 Python、Git 或自定义安装位置时，把对应可执行文件路径填入相应栏即可，不必移动安装根下的组件。

## 系统依赖

- Windows 7 x86 或 Windows 10/11 x64；Linux 以 Ubuntu 18.04 为基线（glibc 2.27），更老的 glibc 不行，更新的发行版可用。
- 界面与运行库都打进程序本体，系统不需要另装 GTK 或 Python；Windows 10/11 的浏览器功能使用系统 Edge/Chrome。
- 安装 `.run` 时需要系统有 `xz`（Ubuntu 18.04 及更新版本默认自带；最小化系统补 `xz-utils`）。装好之后运行不再依赖它，也不需要 FUSE。
- Windows 7 的便携 PowerShell 需要系统已装 Universal CRT（KB2999226）与 Visual C++ 2015-2019 运行库；缺失时会自动回退到系统 Windows PowerShell，命令执行仍可用。

## 数据库、端口与网络

- 状态存在 `<根目录>/data` 下的本地 SQLite，没有外部数据库；备份与恢复在「设置 → 数据与恢复」里完成。
- 默认不监听任何端口，没有可供外部访问的管理地址；需要跨机能力时使用云端工作区或设备互通。只有给旧客户端保留的兼容桥接模式才会在 `127.0.0.1:18123` 提供端口，日常原生启动不涉及。
- 连模型、抓网页、访问云端这类动作由一次性的出站请求完成，不常驻端口。

## 装好之后先自检

1. 设置里能打开「MCP」或「技能」，说明配置与组件目录被识别到。
2. 在对话里让它跑一句 `python -V` 或 `git --version`，版本对得上上表就是通的。
3. 跑不起来时先检查「设置 → 运行时」的路径，确认补充包已导入，并确认进程是否用了预期的安装根——设置了非空的 `WUNDER_HOME` 时以它为准，会绕过安装根标记。

命令行的 `wunder-cli doctor` 能做更细的检查，见[命令行运行环境](cli-runtime.md)。提示词、技能和模型配置的日常操作见[桌面版使用](desktop-usage.md)。
