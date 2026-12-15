---
title: Workspaces, working folders and saved files
nav_title: Manage files
summary: Check which device ran the task before following a relative path. A new thread can still use the same folder.
updated_at: 2026-12-15
---

# Workspaces, working folders and saved files

A **workspace** holds files and folders. The **working folder** is where a task starts looking. If you're already in `Drafts`, ask for `notes.txt`. Asking for `Drafts/notes.txt` can send the agent one level too deep.

## Make the input available

- [Desktop](../forms/desktop-usage.md): Choose a separate folder for this task. Add copies of the inputs and check the working folder. Avoid granting access to an entire drive to reach one file.
- [Android](../forms/android-usage.md): Open the workspace from the conversation drawer. After using the file picker, check the filename in the destination. To use an output in another app, save it to the phone from the file menu.
- [Cloud](../forms/cloud-usage.md): Upload the file and wait for it to appear. Pasting a path from your computer doesn't transfer the file. Editing a downloaded copy won't change the cloud original.
- [CLI](../forms/cli-usage.md): Check the working directory at startup. For a [connected device](../capabilities/interlink.md), confirm the device name and the remote folder. Identically named folders may contain different files.

## Create an output you can find

1. Ask: “List only the filenames and sizes in this folder. Skip subfolders.” If the input is missing, check the directory and the upload.
2. Ask: “Save the first paragraph of notes.txt as excerpt.txt. Pick another name if it already exists. Report the relative path you actually used.”
3. Refresh the file list and compare the result with the original. To share it, save a copy somewhere the recipient can access.

## Working on the same files in two threads

Threads have separate conversations but can share files. Use different output folders for parallel edits and merge only after review. Starting a new thread doesn't back up files, and restoring an archived conversation won't recover a deleted original.

If you can see a file but cannot write to its folder, save a copy in a writable folder. For similar names, ask the agent to [search by name or content](../tools/workspace-files.md) and show the candidate paths before proceeding.
