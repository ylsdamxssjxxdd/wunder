---
title: Cloud Usage
nav_title: Sign in and use files
summary: Cloud usage: sign-in and password reset, messages and tool approvals, workspace files, quota and background runs.
updated_at: 2026-12-15
---

# Cloud Usage

The Cloud runs in a browser, and each account maps to one Cloud workspace and one agent. Day-to-day work happens in the thread tree on the left and the composer on the right.

## Sign in, register and reset a password

1. Open the address your team provides, by default `http://<host>:18001/`. If you are not signed in, you land on the login page.
2. Enter your username and password and choose Sign In to enter your agent chat page.
3. When an administrator has enabled self-registration, the login page shows Create account. Fill in username, email (optional), unit and password; you enter the chat page after registering. When self-registration is off, the entry is hidden; opening the registration page directly says "Self-service registration is disabled. Contact an administrator to create an account."
4. To recover a password, choose Reset password on the login page, fill in username, email, new password and confirmation, then Reset Password. If the account has no email or the email does not match, ask an administrator to reset the password under User management in the Admin.

<div class="docs-preview-grid">
  <figure>
    <img src="/docs/images/guide-cloud-login.png" alt="wunder Cloud login page: username, password, Sign In, Create account and Reset password">
    <figcaption><strong>Sign in</strong>: enter username and password; Create account and Reset password sit below.</figcaption>
  </figure>
  <figure>
    <img src="/docs/images/guide-cloud-reset.png" alt="wunder Cloud reset password form: username, email, new password, confirmation and Reset Password">
    <figcaption><strong>Reset password</strong>: username, email and a new password reset the account directly; the email must match the one on file.</figcaption>
  </figure>
</div>

## Sending messages and handling approvals

1. Choose `+` beside Cloud workspace on the left to create a thread, state the goal in the composer and send it. The composer accepts multiple lines; Send key in Settings → General can be Enter, Ctrl + Enter or No shortcut hint.
2. To hand files to the model, drop them onto the composer, or upload them to the working directory first and let the agent read them. `+` holds the agent's preset questions and only fills the draft; type `/` for slash commands.
3. Messages sent while a reply is running enter the Queued strip above the composer. Drag to reorder, edit or remove them, or choose Interject to interrupt the current reply and send this message next. A queued message never answers an approval or an inquiry for you.
4. When a tool needs confirmation, a Tool Approval card appears above the composer with the summary, tool and type (Command execution / Patch write), and the command or patch content. Choose:
   - **Deny**: skip this step and tell the model it was denied;
   - **Approve once**: allow this single call;
   - **Approve session**: stop asking for the same tool later in this thread.
   An administrator configures the approval mode in Preset agents in the Admin: Full auto (default), confirm commands, or confirm every write and command.
5. If the model backend returns "Quota balance is insufficient. Please wait for the next grant or contact an administrator.", the model request is not sent. Check the remaining quota in Settings → Account or ask an administrator to adjust it.

<img src="/docs/images/guide-cloud-approval.png" alt="Cloud Tool Approval card: summary, command, Deny, Approve once, Approve session">
*Figure 1: The Tool Approval card. Review the summary and command first, then choose Deny, Approve once or Approve session.*

## Workspace and files

- Each Cloud account has one fixed Cloud workspace; file tools read and write only inside that folder. Files are not cleaned up automatically: uploads and generated files stay on the Server.
- **Upload**: choose the upload button in the working directory toolbar to pick files (uploaded to the current folder), or drag files and folders onto the working directory. One upload batch can total up to 1 GB; chat attachments can total up to 200 MB per upload, and a chat attachment that must be saved long-term into the workspace is capped at 10 MB each.
- **Search and clear**: the magnifier searches by file name; the broom clears the entire working directory and deletes all files and subfolders permanently; refresh reloads the tree.
- **Multi-select**: Ctrl / ⌘ click toggles one item, Shift click selects a range; the context menu then downloads or deletes the selection in bulk.
- **Context menu**: files offer Refresh, Preview, Download, New folder, New file, Move up one level, Rename, Quote in chat, Properties and Delete; folders also offer Open and Download as zip; empty space offers refresh, new items, download the current folder as zip or clear.
- **Preview and edit**: double-click a file or choose Preview. Text and Markdown switch between Source, Preview and Edit and can be saved in place; HTML opens on its rendered view; images, SVG, PDF, audio, video and GLB / glTF models preview directly. Word, spreadsheet, presentation and drawio flowchart files can be edited online when the matching editing service is enabled; otherwise download them for local editing.

<img src="/docs/images/guide-cloud-file-preview.png" alt="Cloud file preview dialog: rendered Markdown with Edit, Save and Download buttons">
*Figure 2: File preview. Markdown switches between rendered preview, source and edit; Save writes back to the workspace, and Download keeps a local copy.*

## Quota and account

- Settings → Account shows your profile, statistics, remaining quota, daily grant and 14-day run / token / quota trends.
- Regular users receive 1000 credits per day, granted once on the first use of the day; unused balances accumulate, and days without use are not backfilled. Each model request costs 1 credit, including the next model call in a tool loop, compaction summaries and failed retries. Streaming chunks, running a tool on its own and history replay do not consume credits.
- Administrator accounts are not limited by quota balance. An administrator can set the balance directly or grant / deduct credits under User management in the Admin; members cannot raise their own quota. See [Quota and token usage](../concepts/quota-and-token-usage.md) for the full rules.
- The same page also edits your avatar, username and password, signs you out, and opens the Behold Wunder 3D view.

<img src="/docs/images/guide-cloud-settings-account.png" alt="Cloud Settings, Account page: statistics, remaining quota, daily grant and quota rule">
*Figure 3: Settings → Account. Below the statistics sit the remaining quota, daily grant and the "Each model request costs 1 credit" rule; further down are the 14-day trends, Log out and Behold Wunder.*

## Background runs and threads

- Threads run on the Server. Switching or creating threads, refreshing the page or going briefly offline does not cancel a running thread. After reconnecting, state and pending approvals are restored from saved events without reopening the page.
- Right-click a thread row or hover it to Rename, open Trajectory or Archive. The trajectory view lays out input, model and tool lanes by turn, supports search and exports the log.
- Archived threads disappear from the left column; restore or permanently delete them in Settings → Archived threads.
- My devices lists interlinked devices (Desktop, Android and CLI). For first-time setup, sign in to the same Server and account under Settings → Account on the target Desktop or Android device and turn on Allow remote local access (device summary only); turn on Share workspace and threads as well when files and threads should be readable. Then switch to that device from the device selector at the top of the Cloud sidebar, pick a workspace and open or create threads. Settings → My devices toggles Allow device connection, opens the remote workspace, clears the snapshot and removes the device. See [Device interlink](../capabilities/interlink.md) for grants and limits.

## Boundaries

- **No interactive terminal**: the browser cannot run commands directly; the agent runs commands in the Server sandbox and you can watch background task output from the left of the composer. Use [Desktop](desktop-usage.md) for an interactive terminal.
- **No access to un-uploaded local files**: the Cloud workspace lives on the Server. To work with local folders directly, use Desktop or access an authorized remote workspace through device interlink.
- **Cloud and the Admin are separate interfaces**: Cloud serves members, the Admin serves administrators. Ordinary members never see the Admin; models and quota are managed by administrators.
- **Administrators decide which models you can use**: the composer only switches among models configured and granted to you. If the list is empty or access is denied, contact an administrator.
