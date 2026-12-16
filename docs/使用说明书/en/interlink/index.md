---
title: Sign in to Cloud on a local device
nav_title: Local sign-in
summary: Signing in lets you use Cloud threads on your computer or phone. Enable local sharing only to operate that device from a browser.
updated_at: 2026-12-16
---

# Sign in to Cloud on a local device

If you’re already signed in to wunder, go to [Local to Cloud](local-device.md) or [Cloud to local](cloud-control.md).

## Sign in on Desktop

1. In wunder Desktop, click **Settings** at the bottom left and choose **Account**.
2. Under **Cloud account**, enter the **wunder Server address** supplied by your administrator, for example `https://cloud.example.com`. Include the protocol and any port. Do not use a model endpoint or the path to a browser sign-in page.
3. Enter the **Username** and **Password** you use in [Cloud](../forms/cloud-usage.md) and click **Sign in**. Leave both sharing switches off for now.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-interlink-login.png" alt="Desktop Account settings with the server address, username, password and Sign in button below the fields">
  <figcaption>The address shown is an example. When you see Connected and your username, close Settings and switch devices at the top of the sidebar.</figcaption>
</figure>

If you only have the browser URL, ask your administrator for the address to use in local apps. The [default deployment](../forms/cloud-deploy.md) can use different ports for the Server and the Cloud website. Enter your password in the sign-in form, never in chat.

## Choose where to work

- **Continue a browser task on your computer**: click **Local** at the top left, choose **Cloud** and open a [Cloud thread](local-device.md). No need to share your computer’s files.
- **Use files on your computer from a browser**: [enable both sharing switches](cloud-control.md) in Account on that computer, then select it in Cloud. **Sync basic settings** only syncs preferences such as your theme and avatar, not workspaces.

## Sign in on Android or the CLI

**Android**: open the top-left menu in chat, then **Settings → Account** at the bottom of the drawer. Enter the same server address, username and password, and tap **Sign in**. Check your username, device and connection status under Cloud account.

**CLI**: replace the example address with yours. Run the first command and enter your username and password at the prompts. Run the second to check your sign-in status.

```bash
wunder-cli cloud login --server https://cloud.example.com
wunder-cli cloud status
```

See [CLI usage](../forms/cli-usage.md) for more commands. If sign-in succeeds but files are missing in the browser, check [My devices and sharing](devices.md) before changing any model settings.
