---
title: Browser Tool
summary: Use the built-in browser to open pages, log in, click and fill forms, manage tabs, wait for dynamic content, upload files, answer dialogs, inspect console and network, take screenshots and run batches, with troubleshooting for stale refs and common errors.
updated_at: 2026-12-15
---

# Browser Tool

The browser is bundled with the application and needs no extra install. The model calls one `browser` action tool and chooses one action per call; the old `browser_*` tool names no longer work. When you have a public URL and only need its body, prefer [Web Fetch](web-fetch.md). Use the browser when you need to click, log in, fill forms, switch tabs, wait for scripts to render, take screenshots or inspect interactive page elements.

## When it is available

Both the browser tool and the browser runtime switches must be enabled. wunder Desktop and wunder CLI bundle the runtime; wunder Android uses the system WebView; wunder Server and wunder Cloud are configured by an administrator. Once enabled, browser capability appears automatically without adding it to a built-in tool allowlist. Local `file://` files (including paths outside the workspace) are allowed by default, while private-network addresses remain blocked; set `browser.security.deny_file_scheme: true` to restrict navigation to `http://` and `https://` only.

## Typical requests

- "Open `https://example.com/login`, sign in with the credentials I provide, then save the orders page screenshot to `deliverables/orders.png`."
- "Open this online document in a new tab, read the body and summarize the key points."
- "Type a keyword into the search box and submit it, wait for the results list, then list the first five titles and links."
- "Change the dropdown to 'East Region', tick the agreement box, then click Submit."
- "Upload `data/samples.csv` from the workspace and wait for the upload confirmation."
- "If a confirmation dialog appears, do not confirm yet; show me the text first." Or "Accept confirmation dialogs automatically."
- "Set the viewport to 1280x720 and check how the layout holds up at desktop size."
- "The page seems unresponsive; check the console for errors and which requests failed."
- "Check how the local preview page `site/index.html` renders."

## Operation flow

The usual flow is: open the page, read interactive elements and structure, click or type, wait for a condition, then read the body or take a screenshot to confirm. Page elements are addressed by refs from an observation, by CSS selector or by visible text. Ordinary DOM updates, single-page-app re-renders or a same-URL refresh do not immediately invalidate a ref; the tool relocates it by its recorded selector and waits up to about 0.8 seconds during a brief page refresh. Only a real navigation to another document where the selector also fails requires a fresh observation.

Text observation returns at most 12000 characters per page by default with a next-page cursor, and up to 40000 characters per request. Cursors are signed and bound to the tab, page identity and content digest; after page content changes or a browser restart, old cursors are rejected and you must observe again. Observations skip links and icon buttons without accessible names and merge duplicate controls, so a link repeated dozens of times in a navigation bar does not drown out the body.

Screenshots save to the workspace at `temp/browser/screenshots/browser_shot_<n>.png` by default, or to a workspace-relative path you choose. The screenshot remains a workspace attachment, and a scaled-down copy is appended as an image for the model in the next round. The result also includes a frame summary covering blankness, dominant colors and luminance, useful for telling whether the page rendered at all.

## Actions at a glance

| Group | Action | Purpose |
| --- | --- | --- |
| Navigation | `navigate`, `back` | Open a URL or workspace preview, or go back |
| Tabs | `tabs_list`, `tabs_new`, `tabs_select`, `tabs_close` | List, create, select or close tabs |
| Observation | `observe_refs`, `observe_text` | Read the accessibility snapshot and clickable refs; page through page text |
| Interaction | `click`, `type`, `hover`, `select`, `press`, `drag`, `scroll` | Click, type, hover, choose an option, press a key, drag, scroll |
| Waiting | `wait` | Wait for load state, selector, text, URL or a bounded time |
| Evidence | `screenshot` | Capture and save a workspace attachment |
| Browser state | `resize`, `file_upload`, `dialog` | Set a logical viewport, upload workspace files, answer dialogs |
| Diagnostics | `console`, `network` | Read console output and page errors, recent requests and failures |
| Batch | `batch` | Run 1–10 dependent steps in order |

## Action details

- `navigate`: use a full `url` for external pages, or `path` (workspace-relative or absolute inside the workspace) for a local page preview through the internal preview origin, with no need to start an HTTP server. `navigate` does not attach page text by default; call `observe_text` when you need it. A relative path passed as `url` also opens as a preview when the file exists.
- `back`: return to the previous page.
- `tabs_list`, `tabs_new`: list tabs or open a new one; `tabs_new` may also take `url`. `tabs_select` and `tabs_close` require exactly one of `target_id` or `index`.
- `observe_refs`: returns actionable element refs. Limit text with `max_chars` and snapshot time with `snapshot_timeout_ms`.
- `observe_text`: pages through page text using the previous `cursor`; limit with `max_chars`. Valid only for the same unchanged page.
- `screenshot`: optional workspace `path` and `full_page`. The file stays in the workspace; the model sees a scaled copy with a long edge up to 1280 and height up to 2000, and fails beyond 8 MiB.
- `click`, `hover`: exactly one of `ref`, `selector` or visible `text`; `click` accepts `double_click` and a timeout.
- `type`: requires `text` and one of `ref` or `selector`; it overwrites the field, and `submit` submits it.
- `select`: target element plus `value`, which may be an option value, visible label, or an array of 1–64 values for multi-select.
- `press`: a `key` such as `Enter`, `Tab` or `Ctrl+L`, optionally scoped to an element; otherwise it goes to the focused element.
- `drag`: element drags use `from_ref` and `to_ref` (or selectors); canvas drags use `from_x`, `from_y`, `to_x`, `to_y`, with optional `steps`.
- `scroll`: at least one non-zero `delta_x` or `delta_y`; optional viewport coordinates `x` and `y` dispatch a wheel event there, so canvas pages receive it too.
- `wait`: `wait_ms`, or conditions `selector`, `text`, `url`, `load_state` (load / DOM ready / network idle) and `state` (visible / hidden / attached / detached). Prefer a known condition over a fixed wait. Default timeout 5 seconds, adjustable to 120 seconds.
- `resize`: width and height each between 240 and 3840 CSS pixels. It changes the page's logical viewport independent of device screen size; wunder Android lays out off-screen at that viewport without a floating window.
- `file_upload`: `files` takes 1–16 workspace paths (relative or absolute inside the workspace), with a `ref`/`selector` pointing at a file input, or after clicking an upload control to handle its file chooser. Paths outside the workspace, `..` segments and symlinks leaving it are rejected.
- `dialog`: answers alert, confirm and prompt dialogs. Playwright needs an armed answer before the dialog fires; without one the dialog is dismissed. `accept` accepts or cancels, and `prompt_text` fills prompt input. A dialog blocks rendering, so a click that opens one cannot wait for a later call: arm the answer first, then repeat the action. Android WebView answers after the dialog appears.
- `console`: reads the tab's console output and uncaught errors with a bounded cache; `clear` empties it after reading.
- `network`: lists recent requests, responses and failures with a bounded cache; `clear` empties it. Response bodies are not included. On Android only request-level events are recorded, without response status or body.
- `batch`: runs 1–10 ordered steps, each with a `kind`; batches cannot nest. Clicks, typing, scrolling, selecting, dragging, key presses, back, waiting and text reads can be combined for dependent flows such as filling a form, submitting and gathering evidence. Text reads share the 12000-character batch budget and keep truncation state and cursor.

Every action is strictly validated; cross-action fields are rejected with a hint naming the action that owns the field. One call performs one action. `evaluate`, raw JavaScript, browser state changes and closing the browser session are not model actions.

## Limits and platform differences

- Observations default to 12000 characters and allow up to 40000 per request; batches allow 10 steps; one upload takes up to 16 files; screenshots for model viewing are capped at 1280 by 2000 and reject files over 8 MiB.
- Browser sessions, tabs, download sizes and timeouts are bounded by runtime configuration; local `file://` files are allowed by default and private networks are blocked by default.
- wunder Android uses system WebView: `network` has no response status or body, while `console` and `file_upload` match desktop/cloud semantics; dialog timing differs from Playwright. wunder Desktop and wunder Cloud use the bundled Playwright provider for full capability.

## When something goes wrong

- **Tool unavailable**: check that both the browser tool and runtime are enabled; on wunder Server and wunder Cloud ask an administrator to confirm configuration.
- **Ref stale or element not found**: observe the page again for new refs; wait for loading after a refresh. If a selector misses, use a ref from the observation or visible text.
- **Click seems to do nothing**: inspect the page or screenshot after the action; the control may be covered, need scrolling into view, or have opened a new tab. Prefer conditional waits.
- **Dialogs make clicks look ignored**: under Playwright, arm a dialog answer first and repeat the click; the action result also reports a dialog that was dismissed automatically.
- **Text cursor rejected**: the page changed or the browser restarted; observe again before reading text and do not reuse the old cursor.
- **Upload fails**: confirm the file is inside the current workspace with no path escape; when no file chooser appears, locate the upload control from an observation.
- **Console or network is empty**: events are recorded only for the current tab with a bounded cache; refresh or operate in a new tab. For response status, use wunder Desktop or wunder Cloud.
- **Page blocked or will not open**: confirm the address is public http/https; private addresses need administrator allowance. For a login session, let the browser log in instead of using Web Fetch.
