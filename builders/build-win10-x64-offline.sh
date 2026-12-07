#!/usr/bin/env bash
# Cross-build the Windows 10/11 x64 Slint desktop executable from an x86_64
# Linux host with the kylin-x86 offline SDK. The standard x86_64-pc-windows-msvc
# target is built with cargo-xwin: clang-cl/lld-link compile and link against
# the pre-cached MSVC CRT + Windows SDK, while nightly's rust-src supplies std
# through -Z build-std. The CRT is static so the exe does not need VC++ runtime
# DLLs on the target machine.
set -euo pipefail

repo_root="${WUNDER_REPO_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
offline_root="${WUNDER_OFFLINE_ROOT:-${WUNDER_BUILDER_ROOT:-$repo_root/../Rust-builder/kylin-x86}/offline}"
offline_root="$(cd "$offline_root" && pwd -P)"
toolchain="$offline_root/rust/toolchains/nightly-2026-03-14-x86_64-unknown-linux-gnu"
vendor_root="${WUNDER_CARGO_VENDOR:-$offline_root/cargo-vendor-slint}"
manifest="$repo_root/crates/wunder-desktop/frontend/Cargo.toml"
target="x86_64-pc-windows-msvc"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target/win10-x64/cargo}"
cargo_home="${CARGO_HOME:-$repo_root/target/win10-x64/cargo-home}"
output_dir="${WUNDER_OUTPUT_DIR:-$repo_root/target/slint/dist/win10-x64}"
xwin_cache="${WUNDER_XWIN_CACHE:-${XWIN_CACHE_DIR:-$HOME/.cache/cargo-xwin}}"

fail() { echo "[wunder-desktop-win10-x64] $*" >&2; exit 2; }
require_file() { [[ -f "$1" ]] || fail "required file is missing: $1"; }

[[ "$(uname -m)" == x86_64 ]] || fail "x86_64 Linux host required (MSVC cross compiler)"
for tool in cargo-xwin clang-cl lld-link llvm-rc llvm-cvtres llvm-objdump python3; do
    command -v "$tool" >/dev/null || fail "$tool is missing (install cargo-xwin and LLVM 18 in the builder image)"
done
require_file "$manifest"
[[ -x "$toolchain/bin/cargo" && -x "$toolchain/bin/rustc" ]] || fail "Rust toolchain missing: $toolchain/bin"
[[ -d "$toolchain/lib/rustlib/src/rust" ]] || fail "rust-src component missing (required by -Z build-std): $toolchain"
[[ -d "$vendor_root" ]] || fail "shared offline Cargo vendor is missing: $vendor_root"
[[ -s "$xwin_cache/xwin/DONE" ]] || fail "cargo-xwin cache is missing: $xwin_cache/xwin (run cargo xwin cache xwin --xwin-arch x86_64 on the preparation host)"
grep -qw x86_64 "$xwin_cache/xwin/DONE" || fail "cargo-xwin cache has no x86_64 CRT/SDK: $xwin_cache/xwin/DONE"

export RUSTC="$toolchain/bin/rustc"
export PATH="$toolchain/bin:$PATH"
export CARGO_HOME="$cargo_home"
export CARGO_TARGET_DIR="$target_dir"
export CARGO_NET_OFFLINE=true
export XWIN_CACHE_DIR="$xwin_cache"
export XWIN_ARCH=x86_64
export XWIN_VERSION=17
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+crt-static"
export RAYON_NUM_THREADS="${WUNDER_BUILD_JOBS:-2}"
unset GCC_EXEC_PREFIX COMPILER_PATH LIBRARY_PATH
# CLI --config outranks every config file: cargo >=1.96 resolves its config
# home from the passwd entry rather than HOME or CARGO_HOME, so a
# developer-wide ~/.cargo/config.toml (mirror setups) would otherwise defeat
# the vendored configuration written into the per-build cargo home.
WUNDER_VENDORED_CONFIG=(--config 'source.crates-io.replace-with="vendored-sources"')

mkdir -p "$cargo_home" "$target_dir" "$output_dir"
cat > "$cargo_home/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "$vendor_root"
[net]
offline = true
EOF

echo "[wunder-desktop-win10-x64] cargo: $(cargo --version)"
cd "$repo_root"
cargo xwin build "${WUNDER_VENDORED_CONFIG[@]}" --xwin-arch x86_64 --xwin-version 17 \
  -Z build-std=std,panic_abort --locked --offline --release \
  --manifest-path "$manifest" --bin wunder-desktop \
  --target "$target" -j "${WUNDER_BUILD_JOBS:-2}"

exe="$target_dir/$target/release/wunder-desktop.exe"
require_file "$exe"
machine="$(python3 - "$exe" <<'PY'
import struct, sys
with open(sys.argv[1], "rb") as stream:
    data = stream.read(0x400)
pe = struct.unpack_from("<I", data, 0x3C)[0]
print(hex(struct.unpack_from("<H", data, pe + 4)[0]))
PY
)"
[[ "$machine" == "0x8664" ]] || fail "expected a 64-bit x86-64 Windows PE, got machine $machine"
grep -aq 'PerMonitorV2' "$exe" || fail 'Windows 10 manifest (PerMonitorV2) is missing from the desktop exe'
imports="$(llvm-objdump -p "$exe")" || fail 'llvm-objdump failed to inspect PE imports'
blocked="$(printf '%s\n' "$imports" | grep -Ei 'DLL Name: (vcruntime|msvcp|ucrtbase|api-ms-win-crt|libwinpthread|libgcc_s|libstdc\+\+)' | sort -u || true)"
[[ -z "$blocked" ]] || fail "Win10 产物引入了未随包的运行时 DLL: $(printf '%s' "$blocked" | tr '\n' ' ')"
version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -n 1)"
[[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.+-]*$ ]] || fail 'invalid package version'
release="$output_dir/wunder-desktop-$version-win10-x64.exe"
cp -f "$exe" "$release"
printf '%s\n' "$imports" > "$target_dir/imports.txt"
echo "[wunder-desktop-win10-x64] PE gate passed."
echo "[wunder-desktop-win10-x64] produced: $release"
