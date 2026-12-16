#!/usr/bin/env python3
"""Regenerate the greeting marks at the exact pixel grids they are drawn on.

The 40 logical px greeting is drawn at each device pixel ratio so the halo
and wingtips are not point-sampled by the Slint software renderer.

Outputs:
- web: 40 / 80 / 120 px for DPR 1 / 2 / 3 (the browser picks via srcset);
- desktop and Android: `eva01-mark.png` for DPR 1 plus `eva01-mark-<px>.png`
  for the other ratios (see DEVICE_RATIOS).

Usage: python3 scripts/generate_eva01_mark.py
"""

from pathlib import Path

from PIL import Image

from generate_eva01_icons import DESIGN, render

ROOT = Path(__file__).resolve().parents[1]
WEB = ROOT / "frontend" / "public"
DESKTOP = ROOT / "crates" / "wunder-desktop" / "frontend" / "assets"

# The greeting slot is 40 logical px. These ratios cover the scaling steps the
# platforms actually offer (Windows 100-400 %, GTK/Wayland 100-300 %, Android
# density buckets); anything in between picks the nearest step, which costs at
# most a few percent of resampling instead of the old 4x point sampling.
DEVICE_RATIOS = (1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0, 3.5, 4.0)
SLOT = 40
FILL = 0.92


def build(size: int) -> Image.Image:
    # Even margins keep bilateral pixel art centred in the greeting slot.
    side = round(size * FILL / 2) * 2
    inset = (size - side) // 2
    canvas = Image.new("RGBA", (size, size))
    canvas.alpha_composite(render(side), (inset, inset))
    return canvas


def save(size: int, target: Path) -> None:
    build(size).save(target, optimize=True)
    print(f"wrote {target.relative_to(ROOT)} ({size}px)")


def main() -> None:
    save(40, WEB / "eva01-mark.png")
    save(80, WEB / "eva01-mark@2x.png")
    save(120, WEB / "eva01-mark@3x.png")
    save(80, DESIGN / "eva01-mark.png")
    for ratio in DEVICE_RATIOS:
        pixels = round(SLOT * ratio)
        name = "eva01-mark.png" if ratio == 1.0 else f"eva01-mark-{pixels}.png"
        save(pixels, DESKTOP / name)


if __name__ == "__main__":
    main()
