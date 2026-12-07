---
title: 兼容性
summary: 桌面版与命令行在 Windows 7 32 位、Windows 10/11 64 位与 Ubuntu 18.04 上的离线构建链、软件渲染与终端适配。
updated_at: 2026-12-07
---

# 兼容性

## 系统支持

| 系统 | 做法 |
| --- | --- |
| Windows 7 32 位 | 专用 `i686-win7-windows-gnu` Tier 3 目标 + build-std 离线工具链 |
| Windows 10/11 64 位 | 标准 `x86_64-pc-windows-msvc` 目标 + 现代 Rust 工具链（静态 CRT、PerMonitorV2 DPI、长路径、Segment Heap 清单） |
| Ubuntu 18.04 x64 / arm64 | 离线构建链与 sysroot |

## 运行环境约束

- **界面不依赖 GPU**：Slint 走软件渲染。
- **构建不依赖联网**：Windows 7 32 位、Windows 10+ 64 位与 Ubuntu 18.04 三条链都有离线构建脚本，Ubuntu 侧另配 sysroot。
- **命令会话适配旧终端**：命令会话用 winpty 承载，输出按 GBK 解码。
- **启动检查**：启动时做恢复扫描与自检。

各条构建链离线可用，界面不依赖 GPU，命令会话适配旧终端——Windows 7 32 位、Windows 10/11 64 位与 Ubuntu 18.04（x64 / arm64）上都可以直接安装运行桌面版与命令行。

## 限制

- 构建脚本仍残留 Tauri 死链——指向已不存在的目录，属工程缺口，不代表能力。
- win7 互通节点不声明 `tool.exec`，旧设备的能力面因此收窄。
