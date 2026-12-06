#!/usr/bin/env bash
# Cross-build the Windows 10/11 x64 CLI from an x86_64 Linux host with the
# kylin-x86 offline SDK. Shares the standard x86_64-pc-windows-gnu target and
# the host MinGW64 toolchain with build-win10-x64-offline.sh.
set -euo pipefail

repo_root="${WUNDER_REPO_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
offline_root="${WUNDER_OFFLINE_ROOT:-${WUNDER_BUILDER_ROOT:-$repo_root/../Rust-builder/kylin-x86}/offline}"
offline_root="$(cd "$offline_root" && pwd -P)"
toolchain="$offline_root/rust/toolchains/nightly-2026-03-14-x86_64-unknown-linux-gnu"
vendor_root="${WUNDER_CARGO_VENDOR:-$offline_root/cargo-vendor-slint}"
manifest="$repo_root/Cargo.toml"
target="x86_64-pc-windows-gnu"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target/cli-win10-x64/cargo}"
cargo_home="${CARGO_HOME:-$repo_root/target/cli-win10-x64/cargo-home}"
output_dir="${WUNDER_CLI_OUTPUT_DIR:-$repo_root/target/cli/dist/win10-x64}"

fail() { echo "[wunder-cli-win10-x64] $*" >&2; exit 2; }
require_file() { [[ -f "$1" ]] || fail "required file is missing: $1"; }

[[ "$(uname -m)" == x86_64 ]] || fail "x86_64 Linux host required (MinGW64 cross compiler)"
command -v x86_64-w64-mingw32-gcc >/dev/null || fail "x86_64-w64-mingw32-gcc is missing (install gcc-mingw-w64-x86-64 in the builder image)"
require_file "$manifest"
[[ -x "$toolchain/bin/cargo" && -x "$toolchain/bin/rustc" ]] || fail "Rust toolchain missing: $toolchain/bin"
[[ -d "$toolchain/lib/rustlib/src/rust" ]] || fail "rust-src component missing (required by -Z build-std): $toolchain"
[[ -d "$vendor_root" ]] || fail "shared offline Cargo vendor is missing: $vendor_root"

export RUSTC="$toolchain/bin/rustc"
export PATH="$toolchain/bin:$PATH"
export CARGO_HOME="$cargo_home"
export CARGO_TARGET_DIR="$target_dir"
export CARGO_NET_OFFLINE=true
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export RANLIB_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ranlib
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc
export RAYON_NUM_THREADS="${WUNDER_BUILD_JOBS:-2}"
unset GCC_EXEC_PREFIX COMPILER_PATH LIBRARY_PATH
WUNDER_VENDORED_CONFIG=(--config 'source.crates-io.replace-with="vendored-sources"')

mkdir -p "$cargo_home" "$target_dir" "$output_dir"
cat > "$cargo_home/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "$vendor_root"
[target.$target]
linker = "x86_64-w64-mingw32-gcc"
ar = "x86_64-w64-mingw32-ar"
[net]
offline = true
EOF

echo "[wunder-cli-win10-x64] cargo: $(cargo --version)"
cd "$repo_root"
cargo "${WUNDER_VENDORED_CONFIG[@]}" -Z build-std=std,panic_abort build --locked --offline --release \
  -p wunder-cli --bin wunder-cli --target "$target" -j "${WUNDER_BUILD_JOBS:-2}"

exe="$target_dir/$target/release/wunder-cli.exe"
require_file "$exe"
x86_64-w64-mingw32-objdump -f "$exe" > "$target_dir/pe-headers.txt"
grep -q 'pei-x86-64' "$target_dir/pe-headers.txt" || fail 'expected a 64-bit x86-64 Windows PE'
imports="$(x86_64-w64-mingw32-objdump -p "$exe")"
blocked="$(printf '%s\n' "$imports" | grep -Ei 'libwinpthread[-_.0-9a-zA-Z]*\.dll|libgcc_s[-_.0-9a-zA-Z]*\.dll|libstdc\+\+[-_.0-9a-zA-Z]*\.dll' | sort -u || true)"
[[ -z "$blocked" ]] || fail "Win10 产物引入了未随包的 MinGW 运行库 DLL: $(printf '%s' "$blocked" | tr '\n' ' ')"
x86_64-w64-mingw32-strip --strip-all "$exe"
version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -n 1)"
[[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.+-]*$ ]] || fail 'invalid package version'
release="$output_dir/wunder-cli-$version-win10-x64.exe"
cp -f "$exe" "$release"
printf '%s\n' "$imports" > "$target_dir/imports.txt"
echo "[wunder-cli-win10-x64] PE gate passed."
echo "[wunder-cli-win10-x64] produced: $release"
