---
title: 安卓版运行环境
nav_title: 手机运行环境
summary: 安卓版内置的 Ubuntu 运行环境、工具清单、两套浏览器内核、权限要求与能力边界。
updated_at: 2026-12-15
---

# 安卓版运行环境

安卓版把桌面版的引擎与一套 Ubuntu 24.04 环境一起打进 APK。界面、对话、模型调用、文件与会话都在应用进程内完成；Ubuntu 运行环境只给命令工具提供 Linux 命令环境。不需要 root、服务端或电脑。

## 组成

| 部分 | 说明 |
| --- | --- |
| 系统要求 | Android 8.0（API 26）及以上，arm64-v8a；x86_64 切片只用于模拟器验证 |
| 界面 | 单列手机工作台，复用桌面版的 Slint 界面组件 |
| 命令环境 | 内置 Ubuntu 24.04 arm64 根文件系统与离线工具包，由 proot 在应用私有目录中运行，不申请 root |
| 浏览器 | 普通网页使用系统 WebView；逐帧渲染类技能使用内置 Playwright 与 Chromium |
| 数据 | 全部在应用私有目录，卸载即清除 |
| 网络 | 不监听端口、没有常驻服务、没有对外访问入口；模型与网页请求为一次性出站连接 |

## Ubuntu 运行环境

- 首次启动会自动解压约 62 MB 的 Ubuntu 24.04 根文件系统与离线工具包，页面显示进度，可以关闭进度页。
- 之后在「设置 → 运行时」查看状态、安装或重试。安装需要足够的剩余空间；失败时卡片显示原因，点击「重试」。
- 未安装或关闭「命令在 Ubuntu 中执行」时，命令工具使用 Android 自带的 `sh` / `toybox`。安装完成后可在同一页关闭开关，改回 Android 系统环境。
- 运行环境只影响命令工具；聊天、模型与本地数据仍在安卓版进程内，不依赖 Ubuntu 是否安装。
- proot 只提供文件级能力，没有块设备、FUSE 与 raw socket；`fastboot`、`mount`、`tcpdump`、USB 与蓝牙控制这类依赖内核权限的操作不可用。
- 安卓版没有交互式终端界面，命令通过智能体工具执行。

## 内置工具

根文件系统与离线工具包预装常用工具，智能体直接可用：

- **开发与脚本**：python3（含 pip、venv）、git、ripgrep、7zip、静态 ffmpeg 与 ffprobe、sqlite3、jq、tree、binutils、patchelf、upx、file、xxd、vim-tiny
- **系统与网络**：curl、wget、zip/unzip、procps、psmisc、lsof、bc、bzip2、time、iproute2、rsync、tmux、socat、netcat-openbsd、openssh-client、nmap、bind9-dnsutils、whois、mtr-tiny、iperf3、gnupg
- **字体**：fontconfig 加 DejaVu、Liberation、Noto Color Emoji、文泉驿微米黑，覆盖拉丁、等宽、中文与 emoji
- **手机镜像与恢复工具箱**：adb、simg2img、erofs-utils、debugfs、squashfs-tools、mtools/dosfstools/exfatprogs/ntfs-3g、testdisk/photorec、ddrescue、binwalk、foremost、nmap

## 两套浏览器内核

| 场景 | 用什么 | 前提 |
| --- | --- | --- |
| 普通网页操作 | 系统 WebView，在应用进程内离屏运行，不显示窗口 | 无需悬浮窗权限 |
| 逐帧渲染类技能（如知识短片） | Playwright 1.40 与 Chromium 1091，装在 `/opt/browser/chrome-linux` | 发布 APK 随包带上，离线可用 |

开发构建可以不带浏览器包，此时 WebView 仍然可用，只是渲染类技能会提示缺少运行时。

## 应用权限

「设置 → 权限管理」集中列出以下九项，点按一项跳到对应系统页，返回后自动刷新。拒绝某项不影响其它能力。

| 权限 | 用途 |
| --- | --- |
| 通知 | 运行状态、完成提醒与前台服务通知 |
| 麦克风 | 语音输入与转写 |
| 悬浮窗 | 桌面伙伴显示在其他应用上层 |
| 无障碍服务 | wunder 手机控制：界面读取、点击滑动输入与截图 |
| 电池优化 | 允许应用在后台持续执行任务 |
| 安装应用 | 在线更新与安装 APK |
| 所有文件访问 | 让工作区指向手机存储中的任意文件夹 |
| 屏幕采集 | 一次授权后可反复截图，在通知中可随时停止 |
| 通知读取 | 读取通知列表，并在需要时清除通知 |

## 能力边界

- 没有端口、常驻服务，也不提供对外访问入口。
- 与桌面版共享同一套工具语义，但托盘、全局热键、桌面控制在手机上不存在；手机控制与截图由无障碍服务和屏幕采集权限提供。
- 手机输入与权限按触屏设计，宽表格与复杂视图按需展开；详见[安卓版界面](android-ui.md)与[安卓版使用](android-usage.md)。
