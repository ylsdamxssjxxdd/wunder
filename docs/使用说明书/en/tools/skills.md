---
title: Import a skill and try it with an agent
nav_title: Use a skill
summary: Save instructions, examples and optional scripts for recurring jobs. Test a new skill on a copy before using it on your own files.
updated_at: 2026-12-15
---

# Import a skill and try it with an agent

A skill helps when you check every document against the same rules. For a one-off change in wording, put the instructions in your message instead.

## Import an archive

1. On Desktop or Cloud, open Settings → Skills. Check whether a suitable skill already exists. Global read-only skills cannot be edited here.
2. Obtain an archive from a trusted source. Inspect its `SKILL.md` first. Check the name, purpose and files it expects to work with. Skills can include executable scripts.
3. Click the import icon and select the archive. Select the imported skill and check that its instructions are available. If a name conflicts, compare the versions before replacing your changes.
4. Check that the skill is selected in the agent's tools or capabilities. Try a new thread so you aren't testing an earlier set of instructions.

<figure class="docs-preview-hero">
  <img src="/docs/images/guide-cloud-skill-settings.png" alt="Cloud skill settings with refresh, import and export at the upper right">
  <figcaption>Cloud distinguishes custom and built-in skills in the list. Use the up arrow to import.</figcaption>
</figure>

## Read the instructions, then try a sample

- “Read the proofreading skill and list the checks and inputs. Don't run scripts.” Use the name shown in your list. If names overlap, select a match or qualify a shared skill with `owner@skill`.
- “Use those checks on the sample copy. List suggestions without editing the original.” Check which skill the agent read and compare its output with the list of checks.
- [Reading a skill](skill-call.md) doesn't run its scripts. A skill containing only instructions is valid. Confirm the input and output locations before running any scripts.

## Troubleshooting

- **Import failed**: Check that the archive contains a skill directory with `SKILL.md` and a name and description in its header. If the current environment can't extract your format, repack as ZIP.
- **Imported but not used**: Refresh, check the exact name, account and agent selection. After an edit, compare results in a new thread. See [Prompts and skills](../concepts/prompt-and-skills.md).
- **Instructions load but the script doesn't run**: Check whether execution is part of the task. Automatic Python entry detection looks for `run.py`, `skill.py`, then `main.py`. Verify dependencies where the task actually runs, then try a smaller input to check timeouts and file permissions.
