#!/usr/bin/env python3
"""Wrap one square PNG into a macOS .icns container.

macOS reads the icon from the app bundle, so the release packaging step needs an
.icns next to the .exe/.ico assets. Only the PNG bytes are repacked: no image
library is required, which keeps the offline CI container dependency-free.

The container stores the PNG in the OSType slot that matches its pixel size
(ic07 = 128, ic08 = 256, ic09 = 512, ic10 = 1024, ...). Retina Finder and Dock
scale the 512 slot fine, and using the native size avoids resampling here.
"""

import argparse
import struct
import sys
from pathlib import Path

PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
# OSType per square pixel size, including the 16/32 @2x pairs.
SLOTS = {
    16: b"icp4",
    32: b"icp5",
    64: b"icp6",
    128: b"ic07",
    256: b"ic08",
    512: b"ic09",
    1024: b"ic10",
}


def png_size(data):
    if data[:8] != PNG_MAGIC or data[12:16] != b"IHDR":
        raise SystemExit("input is not a PNG image")
    return struct.unpack(">II", data[16:24])


def build_icns(png):
    width, height = png_size(png)
    if width != height:
        raise SystemExit("the icon source must be square, got %dx%d" % (width, height))
    slot = SLOTS.get(width)
    if slot is None:
        raise SystemExit(
            "unsupported icon size %d; expected one of %s"
            % (width, ", ".join(str(size) for size in sorted(SLOTS)))
        )
    body = slot + struct.pack(">I", len(png) + 8) + png
    # 'icns' magic plus the total file length covering both entries.
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def main():
    parser = argparse.ArgumentParser(description="Generate a .icns from a square PNG.")
    parser.add_argument("--input", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--size", type=int, default=0,
                        help="expected source size; fails when the PNG differs")
    arguments = parser.parse_args()

    png = arguments.input.read_bytes()
    width, height = png_size(png)
    if arguments.size and (width != arguments.size or height != arguments.size):
        raise SystemExit("expected a %dx%d icon, got %dx%d"
                         % (arguments.size, arguments.size, width, height))
    icns = build_icns(png)
    arguments.output.parent.mkdir(parents=True, exist_ok=True)
    arguments.output.write_bytes(icns)
    print("[macos-icns] %s (%dx%d, %d bytes)"
          % (arguments.output, width, height, len(icns)))


if __name__ == "__main__":
    sys.exit(main())
