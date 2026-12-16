#!/usr/bin/env python3
"""Build the C6 halo icon family. Keep existing eva01 filenames for distributors.

Run from a checkout with Pillow: python scripts/generate_eva01_icons.py
The four authoritative small grids (16, 20, 24, 32) are checked in; 24/32 are
exact nearest-neighbour upscales of 20 so every small size shares one silhouette.
"""

from __future__ import annotations

import struct
from pathlib import Path
from xml.sax.saxutils import escape

from PIL import Image, ImageDraw


ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "crates" / "wunder-desktop" / "frontend" / "assets"
IMAGES = ROOT / "images"
SOURCE = IMAGES / "brand"
ICO = IMAGES / "eva01-head.ico"
ANDROID = ROOT / "crates/wunder-android/android/app/src/main/res"
DESIGN = ROOT / "docs/wunder美术设计稿/desktop/assets"
ICO_SIZES = (16, 20, 24, 32, 48, 64, 128, 256)
TRAY_SIZES = (16, 20, 24, 32)


def render(size: int) -> Image.Image:
    # Use the nearest authoritative grid above the target. Integer multiples stay
    # pixel-exact; fractional scales use Lanczos filtering to keep the halo intact.
    grid = next((n for n in (16, 20, 24, 32, 64, 128) if n >= size), 128)
    with Image.open(SOURCE / f"{grid}.png") as source:
        if source.size != (grid, grid) or source.mode != "RGBA":
            raise ValueError(f"invalid {grid}px icon master")
        if size == grid:
            return source.copy()
        if size % grid == 0:
            return source.resize((size, size), Image.Resampling.NEAREST)
        return source.resize((size, size), Image.Resampling.LANCZOS)


def write_svg() -> None:
    # Browser tabs draw favicons at 16 logical pixels: build the SVG from the
    # same 16px grid as the desktop title bar instead of the 64px master, or
    # the tab shows a different picture from the app icon.
    image = render(16)
    with Image.open(SOURCE / "64.png") as master:
        description = master.info.get("Description", "wunder · 心舰")
    paths: dict[str, list[str]] = {}
    for y in range(image.height):
        x = 0
        while x < image.width:
            pixel = image.getpixel((x, y))
            end = x + 1
            while end < image.width and image.getpixel((end, y)) == pixel:
                end += 1
            if pixel[3]:
                colour = "#%02x%02x%02x" % pixel[:3]
                paths.setdefault(colour, []).append(f"M{x} {y}H{end}v1H{x}Z")
            x = end
    lines = [
        '<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" '
        'viewBox="0 0 16 16" shape-rendering="crispEdges">',
        '<title>wunder · 心舰</title>',
        f'<desc>{escape(description)}</desc>',
    ]
    for colour, spans in paths.items():
        lines.append(f'<path fill="{colour}" d="{"".join(spans)}"/>')
    svg = ('\n'.join([*lines, '</svg>', ''])).encode('utf-8')
    for target in (IMAGES, ROOT / 'frontend/public', ROOT / 'web/images', ROOT / 'web/docs/assets'):
        (target / 'eva01-head.svg').write_bytes(svg)
    (ROOT / 'frontend/public/favicon.svg').write_bytes(svg)


def android_icons() -> None:
    # Launchers apply their own adaptive mask to 108dp. Keep the entire
    # silhouette inside the central 66dp circle, including both wingtips.
    for density, dp in [('mdpi', 1), ('hdpi', 1.5), ('xhdpi', 2), ('xxhdpi', 3), ('xxxhdpi', 4)]:
        folder = ANDROID / f'mipmap-{density}'
        side = int(108 * dp)
        foreground = Image.new('RGBA', (side, side))
        pad = int(22 * dp)
        foreground.alpha_composite(render(int(64 * dp)), (pad, pad))
        foreground.save(folder / 'ic_launcher_foreground.png', optimize=True)

        # Pre-Android 8 launchers need baked masks. Match ic_launcher_background.
        side = int(48 * dp)
        art = render(int(40 * dp))
        inset = (side - art.width) // 2
        for suffix, radius in [('', side // 4), ('_round', side // 2)]:
            mask = Image.new('L', (4 * side, 4 * side))
            ImageDraw.Draw(mask).rounded_rectangle(
                (0, 0, mask.width - 1, mask.height - 1), 4 * radius, fill=255
            )
            icon = Image.new('RGBA', (side, side), '#FFF6E6')
            icon.alpha_composite(art, (inset, inset))
            icon.putalpha(mask.resize(icon.size, Image.Resampling.LANCZOS))
            icon.save(folder / f'ic_launcher{suffix}.png', optimize=True)


def dib(image: Image.Image) -> bytes:
    image = image.convert("RGBA")
    width, height = image.size
    xor = bytearray()
    pixels = image.load()
    for y in range(height - 1, -1, -1):
        for x in range(width):
            red, green, blue, alpha = pixels[x, y]
            xor.extend((blue, green, red, alpha))
    stride = ((width + 31) // 32) * 4
    # The AND mask is the pre-alpha fallback: set a bit for fully transparent
    # pixels so Win7's non-DWM icon paths (classic tray/theme) cut out the
    # silhouette instead of painting a dark rectangle around it.
    and_mask = bytearray(stride * height)
    for row, y in enumerate(range(height - 1, -1, -1)):
        for x in range(width):
            if pixels[x, y][3] == 0:
                and_mask[row * stride + x // 8] |= 0x80 >> (x % 8)
    header = struct.pack(
        "<IiiHHIIiiII",
        40,
        width,
        height * 2,
        1,
        32,
        0,
        len(xor) + len(and_mask),
        0,
        0,
        0,
        0,
    )
    return header + xor + and_mask


def write_ico(frames: dict[int, Image.Image]) -> None:
    entries = []
    payloads = []
    offset = 6 + 16 * len(frames)
    for size, image in frames.items():
        payload = dib(image)
        dimension = 0 if size == 256 else size
        entries.append(
            struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(payload), offset)
        )
        payloads.append(payload)
        offset += len(payload)
    ICO.write_bytes(struct.pack("<HHH", 0, 1, len(entries)) + b"".join(entries) + b"".join(payloads))


def main() -> None:
    render(512).save(IMAGES / "eva01-head.png", optimize=True)
    write_svg()
    android_icons()
    frames = {size: render(size) for size in ICO_SIZES}
    for target in (ASSETS, DESIGN):
        frames[256].save(target / "app-icon.png", optimize=True)
    write_ico(frames)

    for size in TRAY_SIZES:
        taskbar = frames[size]
        taskbar.save(ASSETS / f"app-icon-{size}.png", optimize=True)
        (ASSETS / f"app-icon-{size}.rgba").write_bytes(taskbar.tobytes())

    print(f"wrote {ICO.relative_to(ROOT)} ({ICO.stat().st_size} bytes, {len(frames)} frames)")
    print(f"wrote {len(TRAY_SIZES)} window/tray icon frames to {(ASSETS / 'app-icon-16.png').relative_to(ROOT)}")


if __name__ == "__main__":
    main()
