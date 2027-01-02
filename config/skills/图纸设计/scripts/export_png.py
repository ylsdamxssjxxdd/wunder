#!/usr/bin/env python3
"""Rasterize the first SVG in a diagram HTML file with Playwright."""

from __future__ import annotations

import argparse
import math
import os
import pathlib
import sys

from playwright.sync_api import TimeoutError as PlaywrightTimeoutError, sync_playwright

NETWORK_IDLE_TIMEOUT_MS = 15_000
FALLBACK_SETTLE_MS = 4_000

# The supplement unpacks into WUNDER_HOME as opt/python and opt/browser, so a
# launcher without a Playwright-managed Chromium still resolves one. Mirrors the
# discovery in the engine's browser bridge. Win7 packs stage Supermium in the
# flat opt/browser/chrome-win tree; Linux packs use the registry layout.
BROWSER_LAYOUTS = (
    ("chrome-win", "chrome.exe"),
    ("chrome-win64", "chrome.exe"),
    ("chrome-linux64", "chrome"),
    ("chrome-linux-arm64", "chrome"),
    ("chrome-linux", "chrome"),
)


def _browser_dirs(exe_dir: pathlib.Path):
    for base in (exe_dir.parent, exe_dir.parent.parent, exe_dir.parent.parent.parent):
        for candidate in (base / "opt" / "browser", base / "browser"):
            if candidate.is_dir():
                yield candidate


def resolve_bundled_browser() -> pathlib.Path | None:
    override = os.environ.get("WUNDER_BROWSER_BIN", "").strip()
    if override:
        return pathlib.Path(override)
    exe_dir = pathlib.Path(sys.executable).resolve().parent
    for browser_dir in _browser_dirs(exe_dir):
        for layout in BROWSER_LAYOUTS:
            candidate = browser_dir.joinpath(*layout)
            if candidate.is_file():
                return candidate
        # Older packs staged the browser in Playwright's revision layout.
        for registry in sorted(browser_dir.glob("chromium-*")):
            for layout in BROWSER_LAYOUTS:
                candidate = registry.joinpath(*layout)
                if candidate.is_file():
                    return candidate
    return None


def use_bundled_playwright_browsers() -> bool:
    """Point Playwright at a browser registry shipped next to the interpreter."""
    if os.environ.get("PLAYWRIGHT_BROWSERS_PATH"):
        return True
    # The runtime sets this on Windows 10/11 when a Win7 pack's 32-bit
    # Supermium is still lying around; that tree must not become the registry.
    if os.environ.get("WUNDER_BUNDLED_BROWSER", "1") == "0":
        return False
    exe_dir = pathlib.Path(sys.executable).resolve().parent
    for candidate in (
        exe_dir / "ms-playwright",
        exe_dir.parent / "ms-playwright",
        exe_dir.parent.parent / "ms-playwright",
    ):
        if candidate.is_dir():
            os.environ["PLAYWRIGHT_BROWSERS_PATH"] = str(candidate)
            return True
    for browser_dir in _browser_dirs(exe_dir):
        if any(browser_dir.glob("chromium-*")):
            os.environ["PLAYWRIGHT_BROWSERS_PATH"] = str(browser_dir)
            return True
    return False


def exact_size_scale(value: str) -> float:
    try:
        scale = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("scale must be a number") from exc
    if not math.isfinite(scale) or not 1 <= scale <= 4:
        raise argparse.ArgumentTypeError("scale must be between 1 and 4")
    return scale


def rasterize(
    src: pathlib.Path,
    out: pathlib.Path,
    scale: float = 2,
    *,
    network_idle_timeout_ms: int = NETWORK_IDLE_TIMEOUT_MS,
    fallback_settle_ms: int = FALLBACK_SETTLE_MS,
) -> None:
    with sync_playwright() as playwright:
        launch_kwargs = {}
        if not use_bundled_playwright_browsers():
            browser_bin = resolve_bundled_browser()
            if browser_bin is not None:
                launch_kwargs["executable_path"] = str(browser_bin)
        browser = playwright.chromium.launch(**launch_kwargs)
        try:
            page = browser.new_page(device_scale_factor=scale)
            page.goto(
                src.resolve().as_uri() + "?motion=static",
                wait_until="domcontentloaded",
            )
            try:
                page.wait_for_load_state("networkidle", timeout=network_idle_timeout_ms)
            except PlaywrightTimeoutError:
                # Proxied networks may stall webfont subrequests past any deadline.
                # Cancel the outstanding load so capture cannot block on it again.
                page.evaluate("window.stop()")
                page.wait_for_timeout(fallback_settle_ms)
                print(
                    "warning: webfont request stalled - captured with fallback "
                    "typography; the PNG may not match the intended fonts",
                    file=sys.stderr,
                )
            page.evaluate("document.fonts.ready")
            if not page.locator("[data-motion-root]").evaluate_all(
                "roots => roots.every(root => root.dataset.frame === 'static')"
            ):
                raise RuntimeError("motion export requires a complete static frame")
            svg = page.locator("svg").first
            # Capture at one CSS pixel per viewBox unit before applying the multiplier.
            svg.evaluate(
                """el => {
                    const box = el.viewBox.baseVal;
                    if (![box.width, box.height].every(n => Number.isFinite(n) && n > 0))
                        throw new Error('PNG export requires a nonzero finite viewBox');
                    for (const [axis, size] of [['width', box.width], ['height', box.height]])
                        for (const prefix of ['', 'min-', 'max-'])
                            el.style.setProperty(prefix + axis, size + 'px', 'important');
                }"""
            )
            # Release every clipping ancestor so a wide SVG is captured whole.
            svg.evaluate(
                "el => { for (let a = el.parentElement; a; a = a.parentElement) "
                "a.style.setProperty('overflow', 'visible', 'important'); }"
            )
            svg.screenshot(path=out, omit_background=True)
        finally:
            browser.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=pathlib.Path, help="diagram HTML input")
    parser.add_argument("out", type=pathlib.Path, help="PNG output")
    parser.add_argument("scale", nargs="?", type=exact_size_scale, default=2)
    args = parser.parse_args()
    rasterize(args.src, args.out, args.scale)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
