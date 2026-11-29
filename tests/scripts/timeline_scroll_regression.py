#!/usr/bin/env python3
"""Behavioural regression for the real Slint transcript scroll anchoring.

This is not a source scan.  It compiles the production `TimelineView` from
`crates/wunder-desktop/frontend/ui/timeline.slint` with the repository's
vendored Slint 1.19.1, instantiates it with `mobile: true`, feeds real
`WindowEvent` wheel/touch input and real layout changes, then samples the live
scroll geometry every 16 ms.

The only UI-side addition is a test-only copy of the same file with eight
read-only `out property` mirrors (`obs-column-y`, `obs-content-y`, ...).  No
timer, layout, callback or production file is modified; the generator asserts
that removing the injected block reproduces the original byte for byte.

Two revisions are exercised by default:

  after   the working tree (must keep the reader anchored)
  before  f20314069 (the commit this fix was based on; its FOLLOW frames still
          lag by 22–160 px, and a passive clamp re-arms follow and yanks a
          detached reader 1386 px to the tail)

Twelve scenarios cover stream growth, row-height growth, viewport changes,
phase-less wheel return, real touch detach/return, explicit y/tail restores,
and the reading-position memory: when the geometry temporarily hides the
detached offset the viewport may clamp to the nearest legal coordinate, but
must return to the same visible y once the geometry comes back.

Each scenario runs in a separate process.  The probe records the raw
rows-column.y and scroll.content-y, then derives visible-y = column.y +
content-y and tail-gap = visible-y - tail (tail = min(0, visible-height -
content-height)).  It also records the estimated first/last visible row, the
follow flag and the "back to latest" flag, and saves real raster snapshots.

Usage:
  python3 tests/scripts/timeline_scroll_regression.py
  python3 tests/scripts/timeline_scroll_regression.py --no-before
  python3 tests/scripts/timeline_scroll_regression.py --target-dir /tmp/t

Exit code 0 only when the working tree passes every invariant and the pre-fix
revision still reproduces the regressions.
"""

import argparse
import csv
import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FRONTEND = ROOT / "crates" / "wunder-desktop" / "frontend"
TIMELINE_REL = "crates/wunder-desktop/frontend/ui/timeline.slint"
TIMELINE = ROOT / TIMELINE_REL
FIXTURE = Path(__file__).resolve().parent / "timeline_probe"
WORK = ROOT / "temp" / "timeline-scroll-regression"
DEFAULT_BEFORE = "f20314069"

MARKER = "    in property <int> stream-revision: 0;\n"
OBS_BLOCK = """
    // TEST-ONLY raw observation outputs; injected by the probe generator.
    // No layout, callback or timer is added: they only publish existing values.
    // tail-gap is derived by the probe from rows-column.y + content-y, not from
    // a single native content-y property.
    out property <length> obs-column-y: rows-column.y;
    out property <length> obs-content-y: rows-scroll.content-y;
    out property <length> obs-content-height: rows-scroll.content-height;
    out property <length> obs-visible-height: rows-scroll.visible-height;
    out property <bool> obs-follow-output: root.follow-output;
    out property <bool> obs-back-to-latest: root.back-to-latest;
    out property <int> obs-follow-pending: root.follow-pending ? 1 : 0;
    out property <int> obs-gesture-frames: root.gesture-frames;
"""

SCENARIOS = [
    "post-send-clamp",
    "return-clamp",
    "stream-follow",
    "row-grow-follow",
    "detached-stream",
    "viewport-follow",
    "restore-tail",
    "phase-less-return",
    "restore-edge",
    "touch-detach-return",
    "detached-clamp-restore",
    "restore-y-follow-switch",
]


def sha256(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def inject_observations(source, label):
    if source.count(MARKER) != 1:
        raise SystemExit(f"{label}: expected exactly one stream-revision marker, got {source.count(MARKER)}")
    observed = source.replace(MARKER, MARKER + OBS_BLOCK, 1)
    # The injected block must be the *only* difference, otherwise this test is
    # no longer exercising the production component.
    if observed.replace(OBS_BLOCK, "", 1) != source:
        raise SystemExit(f"{label}: observation injection changed unrelated text")
    return observed


def git_show(ref):
    result = subprocess.run(
        ["git", "-C", str(ROOT), "show", f"{ref}:{TIMELINE_REL}"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip() or f"git show {ref} failed")
    return result.stdout


def prepare_probe(work, target_dir):
    work.mkdir(parents=True, exist_ok=True)
    probe = work / "probe"
    if probe.exists():
        shutil.rmtree(probe)
    shutil.copytree(FIXTURE, probe)

    # The fixture imports every real sheet next to it; symlinks keep this test
    # tied to the production UI instead of a stale copy.
    for sheet in (FRONTEND / "ui").glob("*.slint"):
        link = probe / "ui" / sheet.name
        if link.exists() or link.is_symlink():
            link.unlink()
        link.symlink_to(sheet.resolve())
    assets = probe / "assets"
    if assets.exists() or assets.is_symlink():
        assets.unlink()
    assets.symlink_to((FRONTEND / "assets").resolve())

    template = (probe / "Cargo.toml.in").read_text(encoding="utf-8")
    cargo_toml = template.replace("@VENDOR@", str((FRONTEND / "vendor").resolve()))
    (probe / "Cargo.toml").write_text(cargo_toml, encoding="utf-8")
    (probe / "Cargo.toml.in").unlink()

    # Pin to the exact dependency set the desktop shell already builds offline.
    shutil.copy2(FRONTEND / "Cargo.lock", probe / "Cargo.lock")
    binary = target_dir / "release" / ("timeline-probe.exe" if os.name == "nt" else "timeline-probe")
    return probe, binary


def rebuild(probe, target_dir):
    env = dict(os.environ)
    env["CARGO_TARGET_DIR"] = str(target_dir)
    result = subprocess.run(
        ["cargo", "build", "--offline", "--release"],
        cwd=str(probe),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    if result.returncode != 0:
        print(result.stdout[-8000:], file=sys.stderr)
        raise SystemExit("probe rebuild failed")


def runner_prefix():
    if (
        os.name != "nt"
        and os.environ.get("TIMELINE_PROBE_XVFB", "1") != "0"
        and shutil.which("xvfb-run")
    ):
        return ["xvfb-run", "-a"]
    return []


def run_scenario(binary, probe, scenario, out_path):
    out_path = out_path.resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.setdefault("SLINT_BACKEND", "winit-software")
    env.setdefault("SLINT_SCALE_FACTOR", "1")
    cmd = runner_prefix() + [str(binary), scenario, str(out_path)]
    result = subprocess.run(
        cmd,
        cwd=str(probe),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        timeout=90,
    )
    if result.returncode != 0:
        print(result.stdout[-4000:], file=sys.stderr)
        raise RuntimeError(f"{scenario} probe exited {result.returncode}")
    data = json.loads(out_path.read_text(encoding="utf-8"))
    if not data.get("frames"):
        raise RuntimeError(f"{scenario}: no frames recorded")
    return data


def visible_rows(frame):
    # The fixture uses equal three-line rows.  content-height includes the 24px
    # transcript top inset; the estimate is cross-checked against the saved
    # raster frames in the report.
    rows_count = frame.get("rows", 0)
    if rows_count <= 0:
        return (None, None)
    row_height = max(1.0, (frame["content_height"] - 24.0) / rows_count)
    top = int(max(0.0, -frame["visible_y"] - 24.0) // row_height)
    bottom = int(max(0.0, -frame["visible_y"] + frame["visible_height"] - 24.0) // row_height)
    return (min(top, rows_count - 1), min(bottom, rows_count - 1))


def write_csv(path, data):
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle)
        writer.writerow(
            ["frame", "phase", "rows_column_y", "scroll_content_y", "visible_y",
             "content_height", "visible_height", "tail_y", "tail_gap",
             "max_scroll_distance", "public_scroll_y", "scroll_y_delta",
             "following", "back_to_latest", "follow_pending", "gesture_frames",
             "pane_height", "first_visible_row", "last_visible_row"]
        )
        for frame in data["frames"]:
            top, bottom = visible_rows(frame)
            writer.writerow(
                [frame["frame"], frame["phase"], frame["rows_column_y"], frame["scroll_content_y"],
                 frame["visible_y"], frame["content_height"], frame["visible_height"],
                 frame["tail_y"], frame["tail_gap"], frame["max_scroll_distance"],
                 frame["public_scroll_y"], frame["scroll_y_delta"],
                 int(frame["following"]), int(frame["back_to_latest"]),
                 frame["follow_pending"], frame["gesture_frames"], frame["pane_height"],
                 "" if top is None else f"{top:04d}", "" if bottom is None else f"{bottom:04d}"]
            )


class Checks:
    def __init__(self, label):
        self.label = label
        self.failures = []

    def check(self, ok, message):
        if not ok:
            self.failures.append(message)

    def finish(self):
        if self.failures:
            print(f"FAIL {self.label}", file=sys.stderr)
            for failure in self.failures:
                print(f"  - {failure}", file=sys.stderr)


def clamp_frames(data):
    frames = data["frames"]
    start = None
    for i, frame in enumerate(frames):
        if frame["pane_height"] >= 640.0 and start is None:
            start = i
            break
    return frames[start:] if start is not None else []


def group_by_phase(frames):
    groups = []
    for frame in frames:
        if groups and groups[-1][0] == frame["phase"]:
            groups[-1][1].append(frame)
        else:
            groups.append((frame["phase"], [frame]))
    return groups


def follow_gap_stats(frames):
    gaps = [abs(f["tail_gap"]) for f in frames if f["following"]]
    if not gaps:
        return 0.0, None
    worst = max(gaps)
    worst_frame = next(f["frame"] for f in frames if f["following"] and abs(f["tail_gap"]) == worst)
    return worst, worst_frame


def phase_frames(data, phase):
    return [f for f in data["frames"] if f["phase"] == phase]


def clamp_expected(y, tail):
    """Nearest legal offset: the tail is the most negative position, 0 the top."""
    return min(0.0, max(tail, y))


def worst_drift(frames, expected):
    worst = 0.0
    worst_frame = None
    for frame in frames:
        delta = abs(frame["visible_y"] - expected(frame))
        if worst_frame is None or delta > worst:
            worst = delta
            worst_frame = frame["frame"]
    return worst, worst_frame


def check_after(label, data):
    checks = Checks(label)
    scenario = data["scenario"]
    frames = data["frames"]
    last = frames[-1]
    following = [f for f in frames if f["following"]]
    max_follow_gap, worst_follow_frame = follow_gap_stats(frames)

    checks.check(
        max(f["content_height"] - f["visible_height"] for f in frames) > 1000,
        f"{scenario}: fixture does not overflow the viewport",
    )
    checks.check(len(following) > 0, f"{scenario}: never followed the tail at all")
    # The hard requirement: while FOLLOW is on, the *visible* tail gap is <= 1px
    # on every recorded frame, not only after a settling period.  tail_gap is
    # derived from rows-column.y + scroll.content-y - tail, never from the
    # native content-y alone.
    checks.check(
        max_follow_gap <= 1.0,
        f"{scenario}: FOLLOW frame {worst_follow_frame} visible tail-gap {max_follow_gap:.1f}px > 1",
    )

    if scenario in ("post-send-clamp", "return-clamp"):
        post = clamp_frames(data)
        checks.check(bool(post), f"{scenario}: viewport never grew to 640px")
        if post:
            checks.check(
                not any(f["following"] for f in post),
                f"{scenario}: clamp re-armed follow-output (frames={[f['frame'] for f in post if f['following']][:6]})",
            )
            checks.check(
                last["tail_gap"] > 500.0,
                f"{scenario}: final visible tail gap {last['tail_gap']:.1f}px, expected the reader to stay >500px above the tail",
            )
            # The passive clamp is temporary.  The current component keeps the
            # reader's *intended* offset (the pre-clamp visible y) and lets the
            # native content-y re-sync to it once the geometry comes back; it
            # no longer treats the clamped content-y as a new permanent target.
            # The stable quantity is therefore the rendered visible-y, not the
            # native content-y (which legitimately moves 40px here).
            clamp_start = next((i for i, f in enumerate(frames) if f["pane_height"] >= 640.0), len(frames))
            before_growth = frames[clamp_start - 1] if clamp_start > 0 else frames[0]
            checks.check(
                abs(last["visible_y"] - before_growth["visible_y"]) <= 1.0,
                f"{scenario}: visible-y ended at {last['visible_y']:.1f} instead of the "
                f"pre-clamp reading y {before_growth['visible_y']:.1f}",
            )
            checks.check(last["back_to_latest"], f"{scenario}: back-to-latest disappeared")
    elif scenario == "stream-follow":
        checks.check(all(f["following"] for f in frames), f"{scenario}: follow-output dropped while streaming at the tail")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected 0")
        checks.check(abs(last["visible_y"] - last["tail_y"]) <= 1.0, f"{scenario}: final visible-y != tail-y")
    elif scenario == "row-grow-follow":
        checks.check(all(f["following"] for f in frames), f"{scenario}: follow-output dropped while a row grew")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected 0")
        checks.check(abs(last["visible_y"] - last["tail_y"]) <= 1.0, f"{scenario}: final visible-y != tail-y")
        checks.check(frames[-1]["content_height"] > frames[0]["content_height"] + 100.0,
                     f"{scenario}: fixture did not grow the last row")
        checks.check(frames[-1]["rows"] == frames[0]["rows"], f"{scenario}: rows were appended instead of grown")
    elif scenario == "detached-stream":
        after_wheel = [f for f in frames if f["frame"] >= 24]
        checks.check(not any(f["following"] for f in after_wheel), f"{scenario}: streaming stole the reader's detached position")
        checks.check(last["tail_gap"] > 700.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected history to stay detached")
        ys = [f["scroll_content_y"] for f in after_wheel]
        checks.check(max(ys) - min(ys) < 1.0, f"{scenario}: native content-y moved {max(ys) - min(ys):.1f}px while the reader was detached")
        checks.check(last["back_to_latest"], f"{scenario}: back-to-latest missing while reading history")
    elif scenario == "viewport-follow":
        checks.check(all(f["following"] for f in frames), f"{scenario}: viewport resize dropped follow-output")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected 0")
        checks.check(abs(last["visible_y"] - last["tail_y"]) <= 1.0, f"{scenario}: final visible-y != tail-y")
    elif scenario == "restore-tail":
        checks.check(all(f["following"] for f in frames), f"{scenario}: restored tail did not stay following")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: restored tail ended {last['tail_gap']:.1f}px above the tail")
        checks.check(abs(last["visible_y"] - last["tail_y"]) <= 1.0, f"{scenario}: restored tail visible-y != tail-y")
    elif scenario == "phase-less-return":
        rearm = [f for f in frames if f["frame"] >= 41 and f["following"]]
        checks.check(bool(rearm), f"{scenario}: phase-less wheel back to the tail did not re-arm follow-output")
        checks.check(last["following"], f"{scenario}: did not end following after the return gesture")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected 0")
        checks.check(not last["back_to_latest"], f"{scenario}: back-to-latest still offered at the tail")
    elif scenario == "restore-edge":
        after = [f for f in frames if f["frame"] >= 41]
        checks.check(not any(f["following"] for f in after), f"{scenario}: exact-tail restore without tail flag re-armed follow-output")
        anchor = next((f for f in after if abs(f["tail_gap"]) <= 1.0), None)
        checks.check(anchor is not None, f"{scenario}: restore never landed exactly on the tail")
        if anchor:
            checks.check(abs(last["scroll_content_y"] - anchor["scroll_content_y"]) < 1.0,
                         f"{scenario}: exact-tail restore drifted after growth")
        checks.check(last["tail_gap"] > 500.0, f"{scenario}: final gap {last['tail_gap']:.1f}px, expected detached history")
    elif scenario == "touch-detach-return":
        after_detach = [f for f in frames if f["frame"] >= 28]
        checks.check(any(not f["following"] for f in after_detach), f"{scenario}: touch drag never detached follow-output")
        rearm = [f for f in after_detach if f["following"]]
        checks.check(bool(rearm), f"{scenario}: touch return to the tail did not re-arm follow-output")
        checks.check(last["following"], f"{scenario}: did not end following after the touch return")
        checks.check(last["tail_gap"] <= 1.0, f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected 0")
    elif scenario == "detached-clamp-restore":
        # A detached reader keeps an *intended* y.  When the geometry hides
        # that offset (rows removed, or the pane grows), the viewport may clamp
        # to the nearest legal offset, but it must not adopt the clamp as the
        # new target and must not re-arm follow-output.  When the geometry comes
        # back the reader has to land exactly on the y they were reading.
        anchor = phase_frames(data, "reading-anchor")
        checks.check(bool(anchor), f"{scenario}: reading anchor phase never sampled")
        reading = anchor[len(anchor) // 2]["visible_y"] if anchor else 0.0
        if anchor:
            checks.check(not anchor[-1]["following"], f"{scenario}: reader never detached before the clamp")
            checks.check(anchor[-1]["tail_gap"] > 100.0,
                         f"{scenario}: detached reading position only {anchor[-1]['tail_gap']:.1f}px above the tail")
        groups = {name: phase_frames(data, name) for name in (
            "content-shrinks", "content-regrows", "viewport-grows", "viewport-restored")}
        for name, group in groups.items():
            checks.check(bool(group), f"{scenario}: phase {name} never sampled")
        clamped = ("content-shrinks", "viewport-grows")
        restored = ("content-regrows", "viewport-restored")
        for name in clamped:
            group = groups[name]
            checks.check(any(abs(reading - f["tail_y"]) > 100.0 for f in group),
                         f"{scenario}: {name} did not push the reading y out of range")
            worst, worst_frame = worst_drift(group, lambda f: clamp_expected(reading, f["tail_y"]))
            checks.check(worst <= 1.0,
                         f"{scenario}: {name} frame {worst_frame} visible-y is {worst:.1f}px away from the nearest legal offset")
            checks.check(not any(f["following"] for f in group),
                         f"{scenario}: {name} re-armed follow-output on a passive clamp")
        for name in restored:
            group = groups[name]
            if group:
                checks.check(abs(group[-1]["visible_y"] - reading) <= 1.0,
                             f"{scenario}: {name} ended at {group[-1]['visible_y']:.1f}px instead of the reading y {reading:.1f}px")
            checks.check(not any(f["following"] for f in group),
                         f"{scenario}: {name} turned the geometry restore into a follow")
        checks.check(abs(last["visible_y"] - reading) <= 1.0,
                     f"{scenario}: final visible-y {last['visible_y']:.1f}px differs from the reading y {reading:.1f}px")
        checks.check(last["tail_gap"] > 100.0,
                     f"{scenario}: final visible gap {last['tail_gap']:.1f}px, expected the reader to stay above the tail")
    elif scenario == "restore-y-follow-switch":
        # One revision trigger, two meanings: an exact y with follow off, then
        # the tail flag.  Each must land on its own target and neither may leak
        # into the other, including while the transcript grows afterwards.
        restored = phase_frames(data, "restore-y-detached")
        tail_follow = phase_frames(data, "restore-tail-follow")
        follow_growth = phase_frames(data, "follow-growth")
        again = phase_frames(data, "restore-y-again")
        detached_growth = phase_frames(data, "detached-growth")
        for name, group in (("restore-y-detached", restored), ("restore-tail-follow", tail_follow),
                            ("follow-growth", follow_growth), ("restore-y-again", again),
                            ("detached-growth", detached_growth)):
            checks.check(bool(group), f"{scenario}: phase {name} never sampled")
        if restored:
            checks.check(abs(restored[-1]["visible_y"] + 900.0) <= 1.0,
                         f"{scenario}: y restore landed at {restored[-1]['visible_y']:.1f}px, expected -900")
            checks.check(not restored[-1]["following"],
                         f"{scenario}: y restore without the tail flag armed follow-output")
        if tail_follow:
            checks.check(all(f["following"] for f in tail_follow),
                         f"{scenario}: tail restore did not arm follow-output")
            checks.check(all(f["tail_gap"] <= 1.0 for f in tail_follow),
                         f"{scenario}: tail restore left a visible gap")
        checks.check(bool(follow_growth) and all(f["following"] for f in follow_growth),
                     f"{scenario}: streaming after a tail restore dropped follow-output")
        if again:
            checks.check(abs(again[-1]["visible_y"] + 700.0) <= 1.0,
                         f"{scenario}: second y restore landed at {again[-1]['visible_y']:.1f}px, expected -700")
            checks.check(not again[-1]["following"],
                         f"{scenario}: y restore after follow stayed armed")
        if detached_growth:
            checks.check(all(not f["following"] for f in detached_growth),
                         f"{scenario}: growth dragged the restored reader back to the tail")
            checks.check(all(abs(f["visible_y"] + 700.0) <= 1.0 for f in detached_growth),
                         f"{scenario}: restored y drifted while the transcript grew")
            checks.check(detached_growth[-1]["tail_gap"] > 200.0,
                         f"{scenario}: final visible gap {detached_growth[-1]['tail_gap']:.1f}px, expected detached history")

    checks.finish()
    return checks.failures


def check_before(label, data):
    """Baseline f20314069 expectations.

    What that revision already gets right: the post-send/return clamp is not
    re-armed, because the viewport growth there is not read as a gesture.

    What it still lacks, and this script must keep proving:

    * the mobile layout-time anchor: the rendered tail gap lags one frame
      behind growth/resize (154/22/160/154 px in the fixtures);
    * reading-position memory: when rows are removed under a detached reader,
      the passive ScrollView clamp fires `scrolled`, that revision treats it as
      a return gesture, re-arms follow-output and yanks the viewport 1386 px to
      the tail.  When the geometry comes back the reader stays on the tail
      instead of the original reading y.

    A future baseline that accidentally passes would make this regression
    ineffective.
    """
    checks = Checks(label)
    scenario = data["scenario"]
    frames = data["frames"]
    last = frames[-1]
    max_follow_gap, worst_frame = follow_gap_stats(frames)

    if scenario in ("stream-follow", "row-grow-follow", "viewport-follow", "restore-tail"):
        checks.check(
            max_follow_gap > 1.0,
            f"{scenario}: baseline unexpectedly kept every FOLLOW frame within 1px "
            f"(max={max_follow_gap:.1f} at frame {worst_frame}); the regression would be useless",
        )
    elif scenario in ("post-send-clamp", "return-clamp"):
        post = clamp_frames(data)
        checks.check(bool(post), f"{scenario}: viewport never grew to 640px")
        if post:
            checks.check(
                not any(f["following"] for f in post),
                f"{scenario}: baseline unexpectedly re-armed follow-output after the clamp",
            )
            checks.check(last["tail_gap"] > 500.0, f"{scenario}: baseline did not stay detached after growth")
            checks.check(last["back_to_latest"], f"{scenario}: baseline lost back-to-latest")
    elif scenario == "detached-stream":
        checks.check(not last["following"] and last["tail_gap"] > 700.0, f"{scenario}: baseline did not stay detached")
    elif scenario == "phase-less-return":
        checks.check(last["following"] and last["tail_gap"] <= 1.0, f"{scenario}: baseline did not re-arm at the tail")
    elif scenario == "restore-edge":
        checks.check(not last["following"] and last["tail_gap"] > 500.0, f"{scenario}: baseline re-armed on an exact-tail restore")
    elif scenario == "touch-detach-return":
        checks.check(last["following"] and last["tail_gap"] <= 1.0, f"{scenario}: baseline did not re-arm after touch")
    elif scenario == "detached-clamp-restore":
        anchor = phase_frames(data, "reading-anchor")
        reading = anchor[len(anchor) // 2]["visible_y"] if anchor else 0.0
        regrow = phase_frames(data, "content-regrows") or frames[-1:]
        checks.check(
            abs(regrow[-1]["visible_y"] - reading) > 1.0,
            f"{scenario}: baseline unexpectedly returned to the reading y ({reading:.1f}px); "
            "the regression would be useless",
        )
        # f20314069 has no reading-y memory: the ScrollView's passive clamp to
        # the new tail also fires `scrolled`, which that revision treats as a
        # reader gesture and re-arms follow-output.  The reader is then yanked
        # from the clamped offset to the tail (a 1386px jump here).
        checks.check(
            any(f["following"] for f in frames if f["frame"] >= 24),
            f"{scenario}: baseline no longer re-arms follow-output on a passive clamp",
        )
        checks.check(last["following"] and last["tail_gap"] <= 1.0,
                     f"{scenario}: baseline did not end yanked onto the tail")
    elif scenario == "restore-y-follow-switch":
        # Both revisions restore an explicit y and arm follow from the tail
        # flag; this scenario guards that semantics rather than differentiating
        # the two, so it asserts the shared contract only.
        restored = phase_frames(data, "restore-y-detached")
        again = phase_frames(data, "restore-y-again")
        if restored:
            checks.check(abs(restored[-1]["visible_y"] + 900.0) <= 1.0,
                         f"{scenario}: baseline explicit y restore landed at {restored[-1]['visible_y']:.1f}px")
        if again:
            checks.check(abs(again[-1]["visible_y"] + 700.0) <= 1.0,
                         f"{scenario}: baseline second y restore landed at {again[-1]['visible_y']:.1f}px")
        checks.check(not last["following"], f"{scenario}: baseline ended following after the y restore")
    checks.finish()
    return checks.failures


def summarise(data):
    frames = data["frames"]
    last = frames[-1]
    gaps = [f["tail_gap"] for f in frames]
    backtracks = [gaps[i] - gaps[i + 1] for i in range(len(gaps) - 1)]
    max_follow_gap, max_follow_frame = follow_gap_stats(frames)
    return {
        "scenario": data["scenario"],
        "frames": len(frames),
        "max_follow_gap": round(max_follow_gap, 2),
        "max_follow_frame": max_follow_frame,
        "regression": data.get("regression", False),
        "final_scroll_content_y": round(last["scroll_content_y"], 2),
        "final_visible_y": round(last["visible_y"], 2),
        "final_tail_gap": round(last["tail_gap"], 2),
        "final_following": last["following"],
        "final_back_to_latest": last["back_to_latest"],
        "max_tail_gap": round(max(gaps), 2),
        "max_gap_backtrack": round(max(backtracks or [0.0]), 2),
        "following_frames": sum(1 for f in frames if f["following"]),
    }


def evidence(work, out, after, before):
    shots = {
        "after": Path(after["shots"]),
        "before": Path(before["shots"]) if before else None,
    }
    dest = out / "evidence"
    dest.mkdir(parents=True, exist_ok=True)
    written = []
    for label, directory in shots.items():
        if not directory:
            continue
        for png in sorted(directory.glob("*.png")):
            if any(png.name.startswith(prefix) for prefix in (
                "post-send-clamp-090", "return-clamp-094",
                "stream-follow-014", "row-grow-follow-013", "viewport-follow-037",
                "detached-clamp-restore-022", "detached-clamp-restore-030",
                "detached-clamp-restore-042", "detached-clamp-restore-054",
                "restore-y-follow-switch-022", "restore-y-follow-switch-034",
                "restore-y-follow-switch-050", "restore-y-follow-switch-064",
            )):
                target = dest / f"{label}-{png.name}"
                shutil.copy2(png, target)
                written.append(target)
    return written


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--before-ref", default=DEFAULT_BEFORE, help=f"pre-fix git revision (default {DEFAULT_BEFORE})")
    parser.add_argument("--no-before", action="store_true", help="only exercise the working tree")
    parser.add_argument("--target-dir", type=Path, default=FRONTEND / "target", help="cargo target dir (default: frontend target cache)")
    parser.add_argument("--out", type=Path, default=WORK / "out", help="report and screenshot directory")
    args = parser.parse_args()

    if not TIMELINE.exists():
        raise SystemExit(f"missing {TIMELINE}")
    after_source = TIMELINE.read_text(encoding="utf-8")
    before_source = None
    if not args.no_before:
        try:
            before_source = git_show(args.before_ref)
        except RuntimeError as error:
            print(f"WARN cannot load {args.before_ref}: {error}", file=sys.stderr)

    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    probe, binary = prepare_probe(WORK, args.target_dir)
    failures = []
    results = {}

    variants = [("after", after_source)]
    if before_source:
        variants.append(("before", before_source))

    for label, source in variants:
        (probe / "ui" / "timeline_observed.slint").write_text(
            inject_observations(source, label), encoding="utf-8"
        )
        rebuild(probe, args.target_dir)
        results[label] = {}
        for scenario in SCENARIOS:
            out_path = args.out / f"{label}-{scenario}.json"
            data = run_scenario(binary, probe, scenario, out_path)
            data["source_sha256"] = sha256(source)
            data["rows_count"] = data.get("rows_count", 0)
            write_csv(args.out / f"{label}-{scenario}.csv", data)
            results[label][scenario] = data
            print(
                f"{label:6} {scenario:18} frames={len(data['frames']):3} "
                f"final_gap={data['frames'][-1]['tail_gap']:7.1f} "
                f"follow_gap={summarise(data)['max_follow_gap']:6.1f} "
                f"follow={str(data['frames'][-1]['following']):5} "
                f"regression={str(data.get('regression')):5}"
            )
            if label == "after":
                failures += check_after(f"after/{scenario}", data)
            else:
                failures += check_before(f"before/{scenario}", data)

    # The two revisions must be the same component apart from the fix.
    if before_source:
        if results["after"]["post-send-clamp"]["source_sha256"] == results["before"]["post-send-clamp"]["source_sha256"]:
            failures.append("before and after timeline.slint are identical; the regression comparison is meaningless")

    shots = []
    for scenario in ("post-send-clamp", "return-clamp", "stream-follow",
                     "row-grow-follow", "viewport-follow",
                     "detached-clamp-restore", "restore-y-follow-switch"):
        shots += evidence(WORK, args.out, results["after"][scenario],
                          results.get("before", {}).get(scenario))
    for png in shots:
        if png.stat().st_size < 10_000:
            failures.append(f"suspicious screenshot: {png} ({png.stat().st_size} bytes)")

    summary = {
        "slint": "1.19.1",
        "mobile": True,
        "timeline": str(TIMELINE),
        "after_sha256": sha256(after_source),
        "before_ref": None if not before_source else args.before_ref,
        "before_sha256": None if not before_source else sha256(before_source),
        "target_dir": str(args.target_dir),
        "scenarios": {label: [summarise(data) for data in runs.values()] for label, runs in results.items()},
        "failures": failures,
        "evidence": [str(p) for p in shots],
    }
    (args.out / "summary.json").write_text(json.dumps(summary, indent=2, ensure_ascii=False), encoding="utf-8")

    lines = [
        "# Timeline scroll anchoring regression",
        "",
        f"- Slint: 1.19.1, `mobile: true`",
        f"- after: `{TIMELINE}` sha256 `{summary['after_sha256'][:16]}`",
        f"- before: `{args.before_ref}` `{summary['before_sha256'][:16] if summary['before_sha256'] else 'skipped'}`",
        f"- target: `{args.target_dir}`",
        "",
        "| variant | scenario | frames | max gap | max FOLLOW gap | final gap | final follow |",
        "| --- | --- | ---: | ---: | ---: | ---: | --- |",
    ]
    for label in results:
        for row in summary["scenarios"][label]:
            lines.append(
                f"| {label} | {row['scenario']} | {row['frames']} | {row['max_tail_gap']:.1f} | "
                f"{row['max_follow_gap']:.1f} | {row['final_tail_gap']:.1f} | {row['final_following']} |"
            )
    if shots:
        lines += ["", "## Screenshots", ""]
        lines += [f"- `{p}`" for p in shots]
    lines += ["", "## Result", "", "PASS" if not failures else "FAIL"]
    if failures:
        lines += [""] + [f"- {failure}" for failure in failures]
    (args.out / "summary.md").write_text("\n".join(lines) + "\n", encoding="utf-8")

    print()
    print((args.out / "summary.md").read_text(encoding="utf-8"))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
