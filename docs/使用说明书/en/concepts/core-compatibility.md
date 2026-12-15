---
title: Compatibility
summary: How Desktop and CLI support Windows 7 32-bit, Windows 10/11 64-bit, and Ubuntu 18.04, the offline runtime constraints, and capability boundaries on older devices.
updated_at: 2026-12-15
---

# Compatibility

## Supported systems

| System | Support |
| --- | --- |
| Windows 7 32-bit | Dedicated offline build chain and runtime toolchain |
| Windows 10 / 11 64-bit | Standard 64-bit build chain with static runtime libraries, high-DPI support, and long paths |
| Ubuntu 18.04 x64 / arm64 | Offline build chain and matching system runtime libraries |

Desktop and CLI both cover the systems above. Installation and upgrade steps are on [Desktop deployment](../forms/desktop-deploy.md) and [CLI deployment](../forms/cli-deploy.md).

## Runtime constraints

- **No GPU required**: Desktop uses software rendering and displays correctly on integrated graphics or remote desktop sessions.
- **Offline build and installation**: All three build chains provide offline scripts and dependency packages, so target machines do not need network access for runtime libraries.
- **Older terminal compatibility**: Command sessions run through a compatibility layer on older terminals and decode output as GBK.
- **Startup checks**: On startup the program runs a recovery scan and self-check; work left behind by an abnormal exit is recovered or marked first.

## Boundaries

- Windows 7 interlink nodes do not advertise command execution. Remote control of such a device cannot execute commands, while other file and session operations remain available within the granted scope.
- Under software rendering, emoji use monochrome glyphs. Body and UI fonts are bundled with the program and do not depend on system fonts.
- When installation or startup fails on older devices, check the system components and runtime versions listed on the deployment page first.
