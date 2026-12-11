#!/usr/bin/env bash
# Build Linux x64 Slint using an amd64 or ARM64 Linux host and offline SDK.
set -euo pipefail

repo_root="${WUNDER_REPO_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
source "$repo_root/builders/offline-rust-toolchain.sh"
host_profile=kylin-arm
[[ "$(uname -m)" != x86_64 ]] || host_profile=kylin-x86
offline_root="${WUNDER_OFFLINE_ROOT:-${WUNDER_BUILDER_ROOT:-$repo_root/../Rust-builder/$host_profile}/offline}"
offline_root="$(cd "$offline_root" && pwd -P)"
sdk="$offline_root/linux-amd64-ubuntu18/root"
if [[ "$(uname -m)" == x86_64 ]]; then
  rust="$offline_root/rust/toolchains/nightly-2026-03-14-x86_64-unknown-linux-gnu"
  # Accept the initial SDK export with an extra directory level.
  [[ -x "$rust/bin/cargo" ]] || rust="$rust/nightly-2026-03-14-x86_64-unknown-linux-gnu"
else
  rust="$(wunder_select_offline_rust_toolchain "$offline_root" aarch64-unknown-linux-gnu)"
fi
target="x86_64-unknown-linux-gnu"
manifest="$repo_root/crates/wunder-desktop/frontend/Cargo.toml"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target/linux-x64-ubuntu18-slint/cargo}"
output_dir="${WUNDER_OUTPUT_DIR:-$repo_root/target/slint/dist/linux-x64}"
max_glibc="${WUNDER_SLINT_LINUX_MAX_GLIBC:-2.27}"

fail() { echo "[wunder-desktop-linux-x64] $*" >&2; exit 2; }
require_file() { [[ -f "$1" ]] || fail "required file is missing: $1"; }
require_command() { command -v "$1" >/dev/null 2>&1 || fail "required command is unavailable: $1"; }

[[ "$(uname -m)" == aarch64 || "$(uname -m)" == x86_64 ]] || fail "x86_64 or ARM64 Linux host required"
require_file "$manifest"
[[ -d "$sdk" ]] || fail "Ubuntu 18.04 x64 SDK is missing: $sdk"
[[ -x "$rust/bin/cargo" ]] || fail "Rust host toolchain is missing: $rust/bin/cargo"
[[ -d "$rust/lib/rustlib/$target/lib" ]] || fail "Rust std for $target is missing: $rust/lib/rustlib/$target/lib"
vendor_root="${WUNDER_CARGO_VENDOR:-$offline_root/cargo-vendor-slint}"
[[ -d "$vendor_root" ]] || fail "offline Cargo vendor is missing: $vendor_root"
export PATH="$rust/bin:$PATH"
if [[ "$(uname -m)" == aarch64 ]]; then export PATH="$rust/bin:$sdk/usr/bin:$PATH"; fi
if [[ "$(uname -m)" == aarch64 ]]; then export LD_LIBRARY_PATH="$sdk/usr/lib/aarch64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"; fi
export WUNDER_AMD64_SDK_ROOT="$sdk"
unset GCC_EXEC_PREFIX COMPILER_PATH LIBRARY_PATH
# The repo may be checked out without the executable bit on builder scripts;
# cargo needs a directly executable linker wrapper.
x64_cc="$repo_root/builders/linux-x64-cross-cc.sh"
if [[ ! -x "$x64_cc" ]]; then
  mkdir -p "$target_dir"
  x64_cc="$target_dir/linux-x64-cross-cc.sh"
  cp -f "$repo_root/builders/linux-x64-cross-cc.sh" "$x64_cc"
  chmod 755 "$x64_cc"
fi
alsa_linker=""
for candidate in "$sdk/usr/x86_64-linux-gnu/lib/libasound.so" "$sdk/usr/lib/x86_64-linux-gnu/libasound.so" "$sdk/lib/x86_64-linux-gnu/libasound.so"; do
  if [[ -e "$candidate" ]]; then alsa_linker="$candidate"; break; fi
done
[[ -n "$alsa_linker" ]] || fail "ALSA linker library is missing from the x64 SDK; run builders/prepare-linux-x64-runtime-sysroot.sh once in x86_64 Ubuntu 18.04"
for tool in cc x86_64-linux-gnu-readelf x86_64-linux-gnu-strip awk grep sed sort tail; do
  require_command "$tool"
done

# CLI --config outranks every config file: cargo >=1.96 resolves its config
# home from the passwd entry rather than HOME or CARGO_HOME, so a
# developer-wide ~/.cargo/config.toml (mirror setups) would otherwise defeat
# the vendored configuration written into the per-build cargo home.
WUNDER_VENDORED_CONFIG=(--config 'source.crates-io.replace-with="vendored-sources"')
export CARGO_HOME="${CARGO_HOME:-$repo_root/target/linux-x64-ubuntu18-slint/cargo-home}"
export CARGO_TARGET_DIR="$target_dir"
export CARGO_NET_OFFLINE=true
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$x64_cc"
export CC_x86_64_unknown_linux_gnu="$x64_cc"
export CXX_x86_64_unknown_linux_gnu="$x64_cc --cxx"
export AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar
export CFLAGS_x86_64_unknown_linux_gnu="--sysroot=$sdk -I$sdk/usr/x86_64-linux-gnu/include"
export CXXFLAGS_x86_64_unknown_linux_gnu="$CFLAGS_x86_64_unknown_linux_gnu"
export PKG_CONFIG_SYSROOT_DIR_x86_64_unknown_linux_gnu="$sdk"
export PKG_CONFIG_LIBDIR_x86_64_unknown_linux_gnu="$sdk/usr/lib/x86_64-linux-gnu/pkgconfig:$sdk/usr/share/pkgconfig"
export PKG_CONFIG_ALLOW_CROSS=1

mkdir -p "$CARGO_HOME" "$target_dir" "$output_dir"
cat > "$CARGO_HOME/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "$vendor_root"
[target.$target]
linker = "$x64_cc"
rustflags = ["-C", "link-arg=--sysroot=$sdk", "-C", "link-arg=-L$sdk/usr/x86_64-linux-gnu/lib"]
[net]
offline = true
EOF

echo "[wunder-desktop-linux-x64] cargo: $(cargo --version)"
echo "[wunder-desktop-linux-x64] sysroot: $sdk"
cd "$repo_root"
cargo "${WUNDER_VENDORED_CONFIG[@]}" build --locked --offline --release --manifest-path "$manifest" \
  --bin wunder-desktop --target "$target" -j "${WUNDER_BUILD_JOBS:-2}"

binary="$target_dir/$target/release/wunder-desktop"
require_file "$binary"
version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -n 1)"
[[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.+-]*$ ]] || fail "could not read a safe package version"
release_binary="$output_dir/wunder-desktop-$version-linux-x64"
cp -f "$binary" "$release_binary"
x86_64-linux-gnu-strip --strip-all --strip-unneeded "$release_binary"
# The SDK image ships mawk, whose regex lacks [[:space:]]; trim with sed.
machine="$(LC_ALL=C x86_64-linux-gnu-readelf -h "$release_binary" | LC_ALL=C awk -F: '/Machine:/{print $2}' | LC_ALL=C sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
[[ "$machine" == "Advanced Micro Devices X86-64" ]] || fail "expected x86-64 ELF, got: ${machine:-unknown}"
required_glibc="$(LC_ALL=C x86_64-linux-gnu-readelf --version-info "$release_binary" | LC_ALL=C grep -oE 'GLIBC_[0-9.]+' | LC_ALL=C sed 's/GLIBC_//' | LC_ALL=C sort -Vu | LC_ALL=C tail -n 1 || true)"
[[ -n "$required_glibc" ]] || fail "could not determine executable GLIBC requirement"
[[ "$(printf '%s\n%s\n' "$max_glibc" "$required_glibc" | LC_ALL=C sort -V | tail -n 1)" == "$max_glibc" ]] || fail "GLIBC_$required_glibc exceeds release limit GLIBC_$max_glibc"
echo "[wunder-desktop-linux-x64] produced: $release_binary (GLIBC_$required_glibc)"
