# Timeline scroll probe

Fixture for `tests/scripts/timeline_scroll_regression.py`.  It is not part of
the shipped UI.

The probe imports the production `crates/wunder-desktop/frontend/ui/timeline.slint`
and instantiates the real `TimelineView` with `mobile: true`.  A test-only copy
of that file adds eight read-only `out property` mirrors (`obs-column-y`,
`obs-content-y`, `obs-content-height`, `obs-visible-height`,
`obs-follow-output`, `obs-back-to-latest`, `obs-follow-pending`,
`obs-gesture-frames`).  The generator removes the injected block again and
re-compares the bytes, so no other line can drift.

`main.rs` drives twelve scenarios with real `WindowEvent::PointerScrolled`
input, real `InternalEvent::Touch` drags, real row-model growth/shrink, real
pane-height changes and the real `scroll-restore-revision/y/tail` properties.
Every 16 ms it records the live geometry.  `take_snapshot()` saves PNG evidence
at representative frames.

Two of them pin the reading-position memory:

- `detached-clamp-restore` — a detached reader at y=-1615; the content shrinks
  to 12 rows (legal range now ends at -429) and the pane then grows to 1200px
  (legal range ends at -1175).  The viewport may clamp to those nearest legal
  offsets, must stay detached, and must return to -1615 when the geometry comes
  back.
- `restore-y-follow-switch` — explicit `scroll-restore-y=-900` (follow off),
  then `scroll-restore-tail=true` (follow on and pinned to the tail), then
  `scroll-restore-y=-700` again; the restored offset must survive later
  streaming rows without turning into a follow.

Run it with:

```sh
python3 tests/scripts/timeline_scroll_regression.py
```

The script writes per-frame CSV/JSON, screenshots and `summary.md` under
`temp/timeline-scroll-regression/out/`.  It builds with the repository's
vendored Slint 1.19.1 and runs the window on Xvfb when available.  No Android
device is involved: this is the host Slint renderer with the mobile layout
flag, not adb/emulator evidence.

When the shared `TimelineView` exposes `max-scroll-distance` (positive overflow,
so `tail-gap = scroll-y + max-scroll-distance`), the fixture can read those two
public properties instead of the injected mirrors.  The current mirrors compute
the same quantity from the production `ScrollView`, so the scenarios do not
depend on that future API.
