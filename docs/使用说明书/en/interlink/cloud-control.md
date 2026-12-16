---
title: Operate a local device from Cloud
nav_title: Cloud to local
summary: Enable sharing on the target computer or phone, then choose that device, open a workspace and send a task from your browser.
updated_at: 2026-12-16
---

# Operate a local device from Cloud

## 1. Enable sharing on the target device

**For a CLI target**, sign in to the same account, run `wunder-cli cloud share full`, then start `wunder-cli` and keep its interactive session open. A one-shot command alone does not maintain a connection. In another terminal, use `wunder-cli cloud share` to check the scope or `wunder-cli cloud share off` to disable access. Summary sharing does not permit thread control.

[Sign in](index.md) on the computer or phone you want to use. **Permitted remote actions do not prompt for individual confirmation on the device.** Check the account and scope first. Enable the following only when you need remote access.

1. Open **Settings → Account**. On Android, find the switches under Interlink and sync.
2. Turn on **Allow remote local access**. This shares a device summary only. Files and thread contents are not yet accessible.
3. Turn on **Share workspace and threads** as well. Keep the app running and the device online. No inbound port is needed.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-interlink-account.png" alt="Desktop Account shows Connected and the two orange switches for remote access and workspace sharing">
  <figcaption>Check the bottom two switches. Sync basic settings at the top is for preferences only.</figcaption>
</figure>

## 2. Choose a device and workspace in the browser

Sign in to [Cloud](../forms/cloud-usage.md) on **the same Server with the same account**. Click the arrow beside **Cloud** at the top left and select your online device. The example uses a demo computer. Expand the target workspace and open a thread or click **+** beside the workspace to start one.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-interlink-cloud-picker.png" alt="Cloud device picker showing a green status dot next to the demo computer and an offline CLI device">
    <figcaption><strong>Choose a computer</strong>: select the demo computer marked with a green dot.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-interlink-cloud-workspace.png" alt="The selected computer shows two threads and a plus button next to the document workspace">
    <figcaption><strong>Choose a workspace</strong>: check the computer name at the top, then start a thread on the workspace row.</figcaption>
  </figure>
</div>

## 3. Verify with a local file

On the target computer, put two different lines of non-sensitive text in `interlink-sample.txt` in the workspace folder. In the browser, check the device and workspace, refresh **Working directory** and look for the file. Send this in the new remote thread:

> Read only interlink-sample.txt in the current working directory. Quote the second line exactly. Do not change any files.

Compare the reply with the original on the computer. Choose **Local** on that computer and open the thread in the same workspace to check the task history. You can also stop a running task there. The file stays local, but its contents may go to the model provider. Interlink does not sync the whole folder to Cloud.

The composer’s **+** shows preset questions from the thread’s agent on the target device. Leaving the page does not stop the task. Reopen a running thread and click **Stop** in Cloud to cancel it.

## 4. End remote access

Choosing Cloud in the browser changes the workspace. **It does not turn off sharing.** Turn off **Allow remote local access** on the target device. If it is out of reach, disconnect it in [My devices](devices.md). If a workspace is missing or you cannot send a task, check [device status and permissions](devices.md).
