---
title: Check connections and stop sharing in My devices
nav_title: My devices and troubleshooting
summary: Find the setting to change from the device card. Disconnecting, clearing a snapshot and removing a device have different effects.
updated_at: 2026-12-16
---

# Check connections and stop sharing in My devices

## Find the device

In Cloud, click your account at the bottom left, open **Settings → My devices** and click **Refresh** at the top right. Find the computer, phone or CLI by name and type. Browser sessions are not listed.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-interlink-cloud-devices.png" alt="My devices: the online demo computer can open its remote workspace, while the offline CLI cannot despite allowing connections">
  <figcaption>Both example devices allow connections. Only the computer on the left is online and ready to open.</figcaption>
</figure>

Click **Open remote workspace** to [choose a workspace and send a task](cloud-control.md). If the button is unavailable, check the **Access** row first.

## Restore access

| What you see | Next step |
| --- | --- |
| Device missing | Check the [server address and username](index.md) in Settings → Account on the device. Sign in to the same account as in the browser, then refresh. |
| Disabled in Cloud | Confirm that you still use the device, then turn on **Allow device connection** on its card. |
| Disconnected. Check device sharing. | Keep the local app open and online. Check **Allow remote local access**, wait for the connection and refresh. |
| No workspace access | Check **Share workspace and threads**. The first switch alone can bring the device online without sharing files or threads. |
| Disabled by administrator, or you can read but cannot act | Ask the administrator to check [device permissions](../capabilities/interlink.md). Permission to read files does not grant permission to send messages or edit files. |

After a disconnect, reopen the original thread and check its latest message and the target file. A task may already have run. Do not immediately repeat a write or deletion.

## Stop access

- **Disconnect temporarily**: stop any tasks you no longer want running. Turn off **Allow device connection** and confirm **Disconnect**. The device stays signed in. You can also turn off **Allow remote local access** on the device itself.
- **Delete Cloud listings**: stop sharing first and click **Clear snapshot**. The snapshot contains directory, thread and task listings, not a backup of local files. Sharing again can rebuild it.
- **Retire a device**: verify its name, click **Remove device** and confirm. This signs the device out and disconnects it without deleting local files or threads. Signing in again registers it anew.
