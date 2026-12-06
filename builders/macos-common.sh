#!/usr/bin/env bash
# Shared macOS build environment for builders/build-macos-*.sh.
#
# Two modes, selected by the host:
#   native  — running on Darwin, uses the installed Xcode command line tools.
#   cross   — running on Linux with the prefabricated osxcross tree from the
#             offline SDK (macos-cross/), so a Linux CI worker can emit Mach-O
#             without a Mac in the loop.
#
# Callers set WUNDER_MACOS_ARCH (x64|arm64) and then call macos_init.
# Everything here stays compatible with the macOS 3.2 /bin/bash the native
# build runs under: no associative arrays, no ${var,,}, no mapfile.

macos_fail() { echo "[wunder-macos] $*" >&2; exit 2; }
macos_require_file() { [[ -f "$1" ]] || macos_fail "required file is missing: $1"; }
macos_require_dir() { [[ -d "$1" ]] || macos_fail "required directory is missing: $1"; }
macos_require_command() { command -v "$1" >/dev/null 2>&1 || macos_fail "required command is unavailable: $1"; }

# Map the release architecture token onto the Rust target triple.
macos_init() {
  mac_arch="${WUNDER_MACOS_ARCH:?WUNDER_MACOS_ARCH (x64|arm64) is required}"
  case "$mac_arch" in
    x64) mac_triple="x86_64-apple-darwin" ;;
    arm64) mac_triple="aarch64-apple-darwin" ;;
    *) macos_fail "unsupported macOS architecture: $mac_arch (use x64 or arm64)" ;;
  esac
  mac_triple_env="$(printf '%s' "$mac_triple" | tr '-' '_')"
  mac_deployment="${WUNDER_MACOSX_DEPLOYMENT_TARGET:-11.0}"
  export MACOSX_DEPLOYMENT_TARGET="$mac_deployment"
  mac_ldflags="-mmacosx-version-min=$mac_deployment"

  if [[ "$(uname -s)" == Darwin ]]; then
    mac_native=1
    macos_require_command xcrun
    mac_sdk="${WUNDER_MACOS_SDK:-$(xcrun --sdk macosx --show-sdk-path)}"
    macos_require_dir "$mac_sdk"
    mac_cc="$(xcrun --find clang)"
    mac_cxx="$(xcrun --find clang++)"
    mac_ar="$(xcrun --find ar)"
    mac_strip="$(xcrun --find strip)"
    mac_otool="$(xcrun --find otool)"
  else
    mac_native=0
    if [[ -n "${WUNDER_MACOS_CROSS_ROOT:-}" ]]; then
      mac_cross_root="$WUNDER_MACOS_CROSS_ROOT"
    elif [[ -n "${WUNDER_OFFLINE_ROOT:-}" ]]; then
      mac_cross_root="$WUNDER_OFFLINE_ROOT/macos-cross"
    else
      macos_fail "set WUNDER_MACOS_CROSS_ROOT (or WUNDER_OFFLINE_ROOT) to the prefabricated macos-cross tree"
    fi
    mac_toolchain="$mac_cross_root/osxcross/target"
    macos_require_dir "$mac_toolchain"
    case "$mac_arch" in
      x64) mac_cc_name=o64-clang; mac_cxx_name=o64-clang++ ;;
      arm64) mac_cc_name=oa64-clang; mac_cxx_name=oa64-clang++ ;;
    esac
    mac_bin="$mac_toolchain/bin"
    mac_cc="$mac_bin/$mac_cc_name"
    mac_cxx="$mac_bin/$mac_cxx_name"
    [[ -x "$mac_cc" ]] || macos_fail "osxcross clang wrapper is missing: $mac_cc"
    [[ -x "$mac_cxx" ]] || macos_fail "osxcross clang++ wrapper is missing: $mac_cxx"
    # clang 驱动按 target 前缀在 PATH 里找 `<triple>-ld`；osxcross 的 bin 不在前面时
    # 它会回落到宿主的 GNU ld，链接阶段才报 unrecognised emulation mode: llvm。
    export PATH="$mac_bin:$PATH"
    # osxcross 的 ld 依赖同树 target/lib 里的 libtapi；它自身的 RUNPATH 记的是打包时的
    # 临时目录，套件换个挂载点就失效，这里显式补上运行库搜索路径。
    export LD_LIBRARY_PATH="$mac_toolchain/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    mac_ar="$(command -v llvm-ar || command -v ar)"
    [[ -n "$mac_ar" ]] || macos_fail "llvm-ar/ar is required to archive macOS objects"
    mac_strip="$(command -v llvm-strip || true)"
    mac_otool=""
    if [[ -d "$mac_toolchain/SDK" ]]; then
      mac_sdk="$(find "$mac_toolchain/SDK" -maxdepth 1 -name 'MacOSX*.sdk' -print | sort | tail -n 1)"
    fi
    [[ -n "${mac_sdk:-}" && -d "$mac_sdk" ]] || macos_fail "the osxcross tree carries no MacOSX*.sdk under $mac_toolchain/SDK"
  fi
  # cc 驱动的 apple 分支（ring、libsqlite3-sys 等 C 依赖）会读 SDKROOT 追加 -isysroot。
  export SDKROOT="$mac_sdk"
  export "CC_$mac_triple_env=$mac_cc"
  export "CXX_$mac_triple_env=$mac_cxx"
  export "AR_$mac_triple_env=$mac_ar"
  export "CFLAGS_$mac_triple_env=$mac_ldflags"
  export "CXXFLAGS_$mac_triple_env=$mac_ldflags"
  export "CARGO_TARGET_$(printf '%s' "$mac_triple" | tr 'a-z-' 'A-Z_')_LINKER=$mac_cc"
}

# Pick the SDK Rust toolchain that actually carries this target's std. The
# desktop shell needs >= 1.95, so the nightly comes first; the CLI can fall back
# to the stable toolchain. Native builds keep the rustup-selected toolchain and
# only verify the target std is installed.
macos_pick_toolchain() {
  local offline_root="$1"
  local wanted="$2"
  if [[ "$mac_native" == 1 ]]; then
    macos_require_command cargo
    macos_require_command rustc
    [[ -d "$(rustc --print target-libdir --target "$mac_triple")" ]] \
      || macos_fail "Rust std for $mac_triple is not installed; run: rustup target add $mac_triple"
    mac_rust_root=""
    return 0
  fi
  local host_dir name candidate
  host_dir="$(uname -m)"
  case "$host_dir" in
    x86_64) host_dir=x86_64-unknown-linux-gnu ;;
    aarch64|arm64) host_dir=aarch64-unknown-linux-gnu ;;
    *) macos_fail "a Linux x86_64 or aarch64 worker is required for the macOS cross build" ;;
  esac
  for name in $wanted; do
    candidate="$offline_root/rust/toolchains/$name-$host_dir"
    if [[ -x "$candidate/bin/cargo" && -d "$candidate/lib/rustlib/$mac_triple/lib" ]]; then
      mac_rust_root="$candidate"
      export PATH="$candidate/bin:$PATH"
      return 0
    fi
  done
  macos_fail "none of the SDK Rust toolchains ($wanted) carry the $mac_triple std; rerun packaging/gitea/prepare-macos-cross.sh"
}

# Write the per-build Cargo home: vendored crates plus the target linker and
# deployment floor. Shared by the desktop frontend workspace and the CLI
# workspace, which both read $CARGO_HOME/config.toml.
macos_write_cargo_config() {
  local cargo_home="$1"
  local vendor_root="$2"
  mkdir -p "$cargo_home"
  cat > "$cargo_home/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "$vendor_root"
[target.$mac_triple]
linker = "$mac_cc"
rustflags = ["-C", "link-arg=$mac_ldflags"]
[net]
offline = true
EOF
}

# Mach-O sniffing without Apple tooling: the cpu type of a 64-bit little-endian
# image is enough to gate architecture drift in CI.
macos_check_macho() {
  local path="$1" expected="$2"
  macos_require_file "$path"
  local magic
  magic="$(od -An -tx1 -N4 "$path" | tr -d ' \n')"
  [[ "$magic" == "cffaedfe" ]] || macos_fail "not a 64-bit little-endian Mach-O image: $path"
  local cpu
  cpu="$(od -An -tx1 -j4 -N4 "$path" | tr -d ' \n')"
  case "$expected" in
    x64) [[ "$cpu" == "07000001" ]] || macos_fail "expected an x86_64 Mach-O, got cpu bytes $cpu: $path" ;;
    arm64) [[ "$cpu" == "0c000001" ]] || macos_fail "expected an arm64 Mach-O, got cpu bytes $cpu: $path" ;;
    *) macos_fail "unknown Mach-O architecture request: $expected" ;;
  esac
}
