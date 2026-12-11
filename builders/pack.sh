#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "$0")/.." && pwd -P)"
arch=""
desktop_archive=""
cli=""
supplement=""
output_dir=""
makensis=""
compression="lzma"
core_only=0
build=1

usage() {
  cat <<'EOF'
Usage:
  build.sh pack -a linux-x64|linux-arm64|win7-x86 [options]

Aliases: linux-x86/x64, linux-arm/arm64, win7.

By default Desktop and CLI are rebuilt before packaging. Use --no-build in CI
or when the input artifacts already exist.

Options:
  -a, --arch            Target. Defaults to the host Linux architecture.
      --no-build        Only assemble existing artifacts.
      --desktop-archive PATH
                        Linux AppDir tar.gz. Defaults to target/slint/dist/.
      --cli PATH        CLI ELF/PE. Defaults to target/cli/dist/.
      --supplement PATH Supplement archive. Defaults to build outputs, then the
                        offline supplement-prebuilt cache.
  -o, --output-dir DIR  Defaults to target/installer/dist/<target>/.
      --core-only       Exclude optional supplement components.
      --makensis PATH   NSIS compiler for win7-x86.
      --compression     lzma (default, 8 MB dictionary), zlib, bzip2 or none.
  -h, --help            Show this help.
EOF
}

fail() { echo "[wunder-pack] $*" >&2; exit 2; }

normalize_arch() {
  case "$1" in
    linux-x64|linux-x86|x64|amd64) printf '%s\n' linux-x64 ;;
    linux-arm64|linux-arm|arm64|aarch64) printf '%s\n' linux-arm64 ;;
    win7-x86|win7|win32|windows-x86) printf '%s\n' win7-x86 ;;
    *) return 1 ;;
  esac
}

while (($#)); do
  case "$1" in
    -a|--arch)
      shift
      (($#)) || fail "missing value after $1"
      arch="$(normalize_arch "$1")" || fail "unsupported architecture: $1"
      ;;
    --desktop-archive)
      shift
      (($#)) || fail "missing value after --desktop-archive"
      desktop_archive="$1"
      ;;
    --cli)
      shift
      (($#)) || fail "missing value after --cli"
      cli="$1"
      ;;
    --supplement)
      shift
      (($#)) || fail "missing value after --supplement"
      supplement="$1"
      ;;
    -o|--output-dir)
      shift
      (($#)) || fail "missing value after $1"
      output_dir="$1"
      ;;
    --makensis)
      shift
      (($#)) || fail "missing value after --makensis"
      makensis="$1"
      ;;
    --compression)
      shift
      (($#)) || fail "missing value after --compression"
      compression="$1"
      ;;
    --core-only) core_only=1 ;;
    --no-build) build=0 ;;
    -h|--help) usage; exit 0 ;;
    *) fail "unsupported option: $1" ;;
  esac
  shift
done

if [[ -z "$arch" ]]; then
  case "$(uname -m)" in
    x86_64|amd64) arch="linux-x64" ;;
    aarch64|arm64) arch="linux-arm64" ;;
    *) fail "could not infer the host architecture; pass -a linux-x64|linux-arm64|win7-x86" ;;
  esac
fi
case "$compression" in
  lzma|zlib|bzip2|none) ;;
  *) fail "unsupported compression: $compression" ;;
esac
if [[ "$arch" != win7-x86 ]]; then
  [[ -z "$makensis" ]] || fail "--makensis is only valid for win7-x86"
  [[ "$compression" == lzma ]] || fail "--compression is only valid for win7-x86"
else
  [[ -z "$desktop_archive" ]] || fail "use the default win7 desktop PE, not --desktop-archive"
fi

python=""
for candidate in python3 python; do
  if command -v "$candidate" >/dev/null 2>&1 &&
    "$candidate" -c 'import sys; raise SystemExit(0 if sys.version_info[0] == 3 else 1)' >/dev/null 2>&1; then
    python="$candidate"
    break
  fi
done
[[ -n "$python" ]] || fail "Python 3 is required to assemble installers"

if ((build)); then
  echo "[wunder-pack] building Desktop for $arch"
  bash "$repo_root/build.sh" -t desktop -a "$arch"
  echo "[wunder-pack] building CLI for $arch"
  bash "$repo_root/build.sh" -t cli -a "$arch"
else
  echo "[wunder-pack] reusing existing Desktop/CLI artifacts for $arch"
fi

if [[ "$arch" == win7-x86 ]]; then
  version="$($python -c 'import json,sys; print(json.load(open(sys.argv[1], encoding="utf-8"))["version"])' "$repo_root/config/app_version.json")"
  cli_path="$repo_root/target/cli/dist/win7-x86/wunder-cli-$version-win7-x86.exe"
  [[ -z "$cli" ]] || cli_path="$cli"
  args=(
    --arch win7-x86
    --desktop "$repo_root/target/slint/dist/win7-x86/wunder-desktop-$version-win7-x86.exe"
    --cli "$cli_path"
    --compression "$compression"
  )
  [[ -z "$supplement" ]] || args+=(--supplement "$supplement")
  args+=(--output-dir "${output_dir:-$repo_root/target/installer/dist/win7-x86}")
  [[ -z "$makensis" ]] || args+=(--makensis "$makensis")
  ((core_only == 0)) || args+=(--core-only)
  exec "$python" "$repo_root/packaging/windows/scripts/build_windows_installer.py" "${args[@]}"
fi

args=(--arch "${arch#linux-}")
[[ -z "$desktop_archive" ]] || args+=(--desktop-archive "$desktop_archive")
[[ -z "$cli" ]] || args+=(--cli "$cli")
[[ -z "$supplement" ]] || args+=(--supplement "$supplement")
[[ -z "$output_dir" ]] || args+=(--output-dir "$output_dir")
((core_only == 0)) || args+=(--core-only)
exec "$python" "$repo_root/packaging/linux/scripts/build_linux_installer.py" "${args[@]}"
