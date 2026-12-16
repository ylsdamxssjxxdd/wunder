#!/usr/bin/env bash
# Stage 安卓版's bundled proot Ubuntu runtime.
#
# The rootfs and the static proot/busybox binaries are not committed: they are
# tens of megabytes and are reused from a reference Android terminal
# implementation (the rootfs is recompressed losslessly to the APK's xz
# settings). Point WUNDER_UBUNTU_SRC at that checkout once, then rebuild the
# APK.
#
#   WUNDER_UBUNTU_SRC=/path/to/operit-terminal builders/stage-android-ubuntu.sh
#
# Expected inputs under WUNDER_UBUNTU_SRC:
#   src/main/assets/ubuntu-noble-aarch64-pd-v4.18.0.tar.xz
#   src/main/jniLibs/arm64-v8a/liboperit_proot.so
#   src/main/jniLibs/arm64-v8a/liboperit_loader.so
#   src/main/jniLibs/arm64-v8a/libbusybox.so
#
# The binaries go into jniLibs because Android 10+ cannot execve anything under
# the app's private data directory; UbuntuRuntime symlinks them from the
# package-managed native library directory at install time.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP="$ROOT/crates/wunder-android/android/app/src/main"
DEST_ASSETS="$APP/assets/ubuntu"
DEST_LIBS="$APP/jniLibs/arm64-v8a"
SRC="${WUNDER_UBUNTU_SRC:-}"

# The device unpacks these archives with the bundled busybox 1.36, whose xz
# decoder has no BCJ support. An archive compressed with xz --arm64/--x86
# passes xz -t on the host but fails on-device with
# "tar: corrupted data" + "tar: short read" after the APK is installed.
require_plain_xz() {
    local archive="$1"
    if xz --robot --list -vv "$archive" \
        | awk -F '\t' '$1 == "block" { print $NF }' \
        | grep -qE -- '--(arm64|armthumb|arm|x86|powerpc|ia64|sparc)( |$)'; then
        echo "BCJ filter in $archive: the bundled busybox cannot decode it" >&2
        exit 2
    fi
}

if [ -z "$SRC" ]; then
    echo "WUNDER_UBUNTU_SRC is not set; point it at the reference terminal checkout." >&2
    exit 2
fi

ROOTFS="$SRC/src/main/assets/ubuntu-noble-aarch64-pd-v4.18.0.tar.xz"
LIBS="$SRC/src/main/jniLibs/arm64-v8a"

for file in "$ROOTFS" "$LIBS/liboperit_proot.so" "$LIBS/liboperit_loader.so" "$LIBS/libbusybox.so"; do
    if [ ! -f "$file" ]; then
        echo "missing input: $file" >&2
        exit 2
    fi
done

mkdir -p "$DEST_ASSETS" "$DEST_LIBS"
cp -f "$ROOTFS" "$DEST_ASSETS/rootfs.tar.xz"
# The upstream proot-distro archive ships an xz -6 stream. Recompress it at 9e
# to match the overlays. The filter must stay plain LZMA2: BCJ (--arm64) is
# rejected by the device-side busybox (see require_plain_xz above).
xz -dc "$DEST_ASSETS/rootfs.tar.xz" \
    | xz -T0 -9e -c > "$DEST_ASSETS/rootfs.tar.xz.new"
mv -f "$DEST_ASSETS/rootfs.tar.xz.new" "$DEST_ASSETS/rootfs.tar.xz"
require_plain_xz "$DEST_ASSETS/rootfs.tar.xz"
cp -f "$LIBS/liboperit_proot.so" "$DEST_LIBS/liboperit_proot.so"
cp -f "$LIBS/liboperit_loader.so" "$DEST_LIBS/liboperit_loader.so"
cp -f "$LIBS/libbusybox.so" "$DEST_LIBS/libbusybox.so"
# Only change the files just staged. A second run already has a packs/ directory.
chmod 644 "$DEST_ASSETS/rootfs.tar.xz" "$DEST_LIBS"/liboperit_*.so

# Offline tool pack: python3, git, ripgrep, ffmpeg and 7zip overlaid on the
# same rootfs. Built by builders/build-android-ubuntu-pack.sh so the APK needs
# no network at install time.
PACKS="${WUNDER_PACKS_SRC:-}"
if [ -n "$PACKS" ]; then
    # The pack builder includes the ABI; pre-staged bundles omit it.
    common_pack="$PACKS/common.tar.xz"
    if [ ! -f "$common_pack" ]; then
        common_pack="$PACKS/common-arm64.tar.xz"
    fi
    if [ ! -f "$common_pack" ]; then
        echo "missing input: $PACKS/common.tar.xz or $common_pack" >&2
        exit 2
    fi
    mkdir -p "$DEST_ASSETS/packs"
    chmod u+rwx "$DEST_ASSETS/packs"
    cp -f "$common_pack" "$DEST_ASSETS/packs/common.tar.xz"
    chmod 644 "$DEST_ASSETS/packs/common.tar.xz"
    require_plain_xz "$DEST_ASSETS/packs/common.tar.xz"
    # Browser overlay: Playwright + offline Chromium. Release builds bundle it
    # so 知识短片 renders out of the box; a dev build without it still installs,
    # but browser_* tools and browser-backed skills report the missing runtime.
    if [ -f "$PACKS/browser.tar.xz" ]; then
        cp -f "$PACKS/browser.tar.xz" "$DEST_ASSETS/packs/browser.tar.xz"
        chmod 644 "$DEST_ASSETS/packs/browser.tar.xz"
        require_plain_xz "$DEST_ASSETS/packs/browser.tar.xz"
    else
        echo "[stage-android-ubuntu] WARN: $PACKS/browser.tar.xz missing; the APK will not include a browser" >&2
    fi
fi

cat > "$DEST_ASSETS/NOTICE.txt" <<'EOF'
Bundled Ubuntu runtime for 安卓版
=============================

rootfs.tar.xz
  Ubuntu 24.04 LTS (noble) arm64 root filesystem, exported by proot-distro.
  Ubuntu is distributed under the licenses of its component packages; see
  /usr/share/doc/*/copyright inside the root filesystem.

liboperit_proot.so, liboperit_loader.so, libbusybox.so
  Static Android arm64 builds reused from a reference Android terminal
  implementation. proot is GPL-2.0-or-later; busybox is GPL-2.0-only.
  The reference project is LGPL-3.0. This application is a non-commercial
  project and reuses these unmodified binaries with the author's permission.

packs/common.tar.xz
  Offline tool overlay built from Ubuntu 24.04 arm64 packages: Python 3
  (PSF-2.0), Git and OpenSSH (GPL-2.0 / BSD), ripgrep (MIT / Unlicense),
  FFmpeg (LGPL-2.1-or-later, parts GPL) and 7-Zip (LGPL-2.1-or-later with
  the unRAR restriction). Source packages are available from
  https://ports.ubuntu.com/ubuntu-ports/ under the Ubuntu archive; each
  package's copyright file is installed under /usr/share/doc.
  Fonts are bundled for Latin, CJK and emoji rendering: DejaVu
  (Bitstream Vera license), Liberation (SIL OFL 1.1), Noto Color Emoji
  (SIL OFL 1.1, Apache-2.0) and WenQuanYi Micro Hei (Apache-2.0 or
  GPL-3.0-or-later with font embedding exception); see the matching
  /usr/share/doc/*/copyright files inside the rootfs.
  The overlay also provides the common runtime CLI set (curl, wget,
  zip/unzip, procps, psmisc, lsof, bc, bzip2, time, python alias and
  iproute2) under the licenses of their respective Ubuntu packages.
  The overlay also contains preinstalled PyPI wheels (numpy, pandas,
  matplotlib, opencv-python-headless, h5py, lxml, pillow, python-docx,
  python-pptx, openpyxl, sqlalchemy and others); each wheel keeps its
  license metadata under /usr/local/lib/python3.12/dist-packages/*.dist-info.

packs/browser.tar.xz
  Playwright (Apache-2.0) and its Chromium build, bundled by release builds
  so browser-backed skills such as 知识短片 run without downloading anything.
  Chromium is distributed under its component licenses; see
  /opt/browser/chrome-linux/LICENSE inside the installed rootfs.

Launcher icon
  Redrawn and recoloured after AAA Wunder (Remake!!) by Moon ji woo,
  https://sketchfab.com/3d-models/aaa-wunder-remake-ea08cb9c7e9a4dbeb7cd07449159b1c7
  CC BY 4.0: https://creativecommons.org/licenses/by/4.0/

The binaries are executed locally on the device inside the app sandbox; no
network service is started by the runtime itself.
EOF

du -sh "$DEST_ASSETS" "$DEST_LIBS"/liboperit_*.so
