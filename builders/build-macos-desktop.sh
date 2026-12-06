#!/usr/bin/env bash
# Build the wunder desktop shell (Slint) for macOS.
#
# Native macOS host: uses the installed Xcode command line tools and rustup.
# Linux worker: cross compiles with the prefabricated osxcross tree from the
# offline SDK, so CI never needs Apple hardware. The resulting binary is a
# single-architecture Mach-O; pack-macos.sh wraps it into the .app bundle.
set -euo pipefail

repo_root="${WUNDER_REPO_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
# shellcheck source=builders/macos-common.sh
. "$repo_root/builders/macos-common.sh"

arch=""
while (($#)); do
  case "$1" in
    -a|--arch) shift; (($#)) || macos_fail "missing value after --arch"; arch="$1" ;;
    -h|--help)
      cat <<'EOF'
Usage: builders/build-macos-desktop.sh -a x64|arm64

Environment:
  WUNDER_MACOS_CROSS_ROOT  osxcross tree for Linux workers (default:
                           $WUNDER_OFFLINE_ROOT/macos-cross)
  WUNDER_OFFLINE_ROOT      offline SDK root used for the Rust toolchains
  CARGO_HOME, CARGO_TARGET_DIR, WUNDER_OUTPUT_DIR
EOF
      exit 0
      ;;
    *) macos_fail "unsupported option: $1" ;;
  esac
  shift
done
[[ -n "$arch" ]] || macos_fail "-a x64|arm64 is required"
WUNDER_MACOS_ARCH="$arch"
export WUNDER_MACOS_ARCH
macos_init

manifest="$repo_root/crates/wunder-desktop/frontend/Cargo.toml"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target/desktop-macos-$arch/cargo}"
cargo_home="${CARGO_HOME:-$repo_root/target/desktop-macos-$arch/cargo-home}"
output_dir="${WUNDER_OUTPUT_DIR:-$repo_root/target/slint/dist/macos-$arch}"
macos_require_file "$manifest"

if [[ "$mac_native" == 1 ]]; then
  macos_pick_toolchain "" "unused"
  vendor_root=""
else
  offline_root="${WUNDER_OFFLINE_ROOT:-$repo_root/../Rust-builder/kylin-x86/offline}"
  [[ -d "$offline_root" ]] || macos_fail "offline SDK is missing: $offline_root"
  vendor_root="${WUNDER_CARGO_VENDOR:-$offline_root/cargo-vendor-slint}"
  macos_require_dir "$vendor_root"
  macos_pick_toolchain "$offline_root" "nightly-2026-03-14 1.95.0 1.92.0"
fi

export CARGO_TARGET_DIR="$target_dir"
mkdir -p "$cargo_home" "$target_dir" "$output_dir"
# macOS 自带的是 bash 3.2：`set -u` 下展开空数组会直接报 unbound variable，
# 所以离线标志用普通字符串，空串展开后自然消失。
offline_flag=""
if [[ "$mac_native" == 0 ]]; then
  # The cross build gets its own cargo home so the vendored source replacement
  # and linker settings cannot leak into a developer's registry setup.
  export CARGO_HOME="$cargo_home"
  export CARGO_NET_OFFLINE=true
  offline_flag=--offline
  macos_write_cargo_config "$cargo_home" "$vendor_root"
elif [[ "${CARGO_NET_OFFLINE:-}" == true ]]; then
  offline_flag=--offline
fi

cd "$repo_root"
echo "[wunder-desktop-macos-$arch] cargo: $(cargo --version)"
# shellcheck disable=SC2086 # 空串必须消失，不能变成空参数
if [[ "$mac_native" == 1 ]]; then
  cargo build --locked $offline_flag --release --manifest-path "$manifest" \
    --bin wunder-desktop --target "$mac_triple" -j "${WUNDER_BUILD_JOBS:-4}"
else
  cargo --config 'source.crates-io.replace-with="vendored-sources"' \
    build --locked $offline_flag --release --manifest-path "$manifest" \
    --bin wunder-desktop --target "$mac_triple" -j "${WUNDER_BUILD_JOBS:-4}"
fi

binary="$target_dir/$mac_triple/release/wunder-desktop"
macos_check_macho "$binary" "$arch"
version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -n 1)"
[[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.+-]*$ ]] || macos_fail "could not read a safe package version"
release_binary="$output_dir/wunder-desktop-$version-macos-$arch"
cp -f "$binary" "$release_binary"
chmod 755 "$release_binary"
echo "[wunder-desktop-macos-$arch] produced: $release_binary"
