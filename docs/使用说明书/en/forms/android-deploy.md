---
title: Android Deployment
nav_title: Install and start
summary: Android install and first launch, system requirements, local data, updates and uninstall.
updated_at: 2026-12-15
---

# Android Deployment

Android is the Desktop's phone form. The APK ships the engine and an Ubuntu 24.04 runtime, so conversations, workspace files and commands run on the phone without a Server, a computer or root.

## Requirements

| Item | Requirement |
| --- | --- |
| OS | Android 8.0 (API 26) and up |
| CPU | arm64-v8a; the x86_64 slice is for emulator verification only |
| Storage | The APK, about 62 MB for the extracted Ubuntu runtime on first launch, and workspace files |
| Network | Needed for model calls, update checks and web access; local sessions, files and bundled tools work offline |

## Install and first launch

1. Download `wunder-android-<version>-arm64.apk`.
2. Open the APK on the phone, allow installing apps from this source when the system asks, then open wunder.
3. The first launch extracts the bundled Ubuntu 24.04 root filesystem and offline tool pack and shows the progress.
4. When it finishes, the workbench opens. You can skip this step and install later from Settings → Runtime → Install; a failed install can be retried on the same page.
5. Open Settings → Models, add at least one language model and set it as default, then return to chat and send a message. See [Android Usage](android-usage.md) for the steps.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-android-runtime-setup.png" alt="Android first-launch progress extracting the Ubuntu runtime">
    <figcaption><strong>First launch</strong>: the bundled Ubuntu 24.04 runtime extracts automatically; you can also install it later from Settings → Runtime.</figcaption>
  </figure>
</div>

## Local data

- Sessions, settings, SQLite databases and workspaces live in the app's private directory. The About page shows the workspace root under “app private directory / workspaces”.
- Uninstalling clears everything in the app's private directory. Workspace folders outside the app are not deleted by the system, but workspace bindings and session records inside the app are lost.
- Settings → Data & recovery → Back up now packages config and local databases (including WAL) into the app cache directory, keeps the latest 5 archives, and does not include workspace files.
- To restore, pick an archive from the list or enter another backup zip path under “or enter another backup path”. The restore overwrites config and databases on the next launch; fully quit and reopen the app afterwards.
- Back up workspace files separately: in the file list tap ⋮ → Save to phone to copy a file to Downloads, or bind the workspace to an existing folder on phone storage (requires All files access).

## Update and uninstall

- Online updates live under Settings → Help & about → Online update. Pick Cloud or GitHub. Cloud requires signing in under Settings → Account first; GitHub fetches public releases.
- The downloaded package is checked for size, sha256, package name and signature before it is handed to the system installer. The first update needs the Install apps permission. Updating replaces the app and keeps chats, workspaces and settings.
- Uninstalling clears the app's private directory. After reinstalling, restore config and databases from Data & recovery; keep workspace files separately.
