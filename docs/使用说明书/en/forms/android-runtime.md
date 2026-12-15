---
title: Android Runtime
nav_title: Android runtime
summary: The bundled Ubuntu runtime, tool list, two browser engines, app permissions and capability boundaries on Android.
updated_at: 2026-12-15
---

# Android Runtime

Android packs the Desktop engine together with an Ubuntu 24.04 environment into the APK. The UI, conversations, model calls, files and sessions all run inside the app process; Ubuntu only supplies the Linux command environment for command tools. No root, Server or computer is needed.

## Parts

| Part | Notes |
| --- | --- |
| Requirements | Android 8.0 (API 26) and up, arm64-v8a; the x86_64 slice is for emulator checks only |
| UI | Single-column phone workbench reusing the Desktop Slint components |
| Command environment | Bundled Ubuntu 24.04 arm64 rootfs and offline tool pack, run by proot in the app's private directory without requesting root |
| Browser | System WebView for ordinary web work; bundled Playwright and Chromium for frame-by-frame rendering skills |
| Data | Entirely in the app's private directory; uninstalling clears it |
| Network | No listening ports, no background service and no inbound entry point; model and web requests are one-off outbound calls |

## Ubuntu runtime

- The first launch extracts the about 62 MB Ubuntu 24.04 rootfs and offline tool pack and shows progress; the progress page can be dismissed.
- After that, Settings → Runtime shows the state and offers Install or Retry. Installation needs enough free space; a failure shows the reason on the card and can be retried with Retry.
- Before installation, or when “Run commands in Ubuntu” is turned off, command tools use Android's built-in `sh` / `toybox`. Once installed, the same page lets you turn that switch off to return to the Android environment.
- The runtime only affects command tools; chat, models and local data stay in the app process whether Ubuntu is installed or not.
- proot provides file-level capabilities only: no block devices, FUSE or raw sockets. Operations that need kernel privileges, such as `fastboot`, `mount`, `tcpdump`, USB and Bluetooth control, are unavailable.
- Android has no interactive terminal screen; commands run through agent tools.

## Bundled tools

The rootfs and offline tool pack include the usual tools, ready for the agent:

- **Development and scripts**: python3 (with pip and venv), git, ripgrep, 7zip, static ffmpeg and ffprobe, sqlite3, jq, tree, binutils, patchelf, upx, file, xxd, vim-tiny
- **System and network**: curl, wget, zip/unzip, procps, psmisc, lsof, bc, bzip2, time, iproute2, rsync, tmux, socat, netcat-openbsd, openssh-client, nmap, bind9-dnsutils, whois, mtr-tiny, iperf3, gnupg
- **Fonts**: fontconfig plus DejaVu, Liberation, Noto Color Emoji and WenQuanYi Micro Hei, covering Latin, monospace, Chinese and emoji
- **Phone image and recovery toolbox**: adb, simg2img, erofs-utils, debugfs, squashfs-tools, mtools/dosfstools/exfatprogs/ntfs-3g, testdisk/photorec, ddrescue, binwalk, foremost, nmap

## Two browser engines

| Case | What runs | Requirement |
| --- | --- | --- |
| Ordinary web work | System WebView, running off-screen inside the app process without a window | No overlay permission needed |
| Frame-by-frame rendering skills (e.g. knowledge shorts) | Playwright 1.40 with Chromium 1091, installed at `/opt/browser/chrome-linux` | Shipped in release APKs, works offline |

Development builds may omit the browser pack; WebView still works, but rendering skills report a missing runtime.

## App permissions

Settings → Permissions lists the nine items below. Tap one to jump to the matching system page; the list refreshes automatically on return. Denying one does not affect the others.

| Permission | Used for |
| --- | --- |
| Notifications | Run status, completion alerts and the foreground service notification |
| Microphone | Voice input and transcription |
| Overlay | Showing the desktop companion over other apps |
| Accessibility service | wunder phone control: reading screens, taps, swipes, typing and screenshots |
| Battery optimization | Letting the app keep running tasks in the background |
| Install apps | Online updates and APK installation |
| All files access | Pointing a workspace at any folder on phone storage |
| Screen capture | Reusable screenshots after one authorization; stop anytime from the notification |
| Notification access | Reading the notification list and clearing notifications when needed |

## Boundaries

- No ports, no background service and no inbound access.
- Tool semantics match Desktop, but tray, global hotkeys and desktop control do not exist on a phone; phone control and screenshots come from the accessibility service and screen capture permission.
- Phone input and permissions are designed for touch; wide tables and complex views unfold on demand. See [Android Interface](android-ui.md) and [Android Usage](android-usage.md).
