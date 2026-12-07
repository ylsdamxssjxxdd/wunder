#!/usr/bin/env bash
# Unified release entry for the Linux ARM64 build host. Root build.sh forwards
# here so all architecture-specific builders remain under builders/.
set -euo pipefail

repo_root="${WUNDER_REPO_ROOT:-$(cd -- "$(dirname -- "$0")/.." && pwd -P)}"
host_os="$(uname -s)"
host_arch="$(uname -m)"
case "$host_arch" in
  aarch64|arm64) host_profile=kylin-arm ;;
  x86_64) host_profile=kylin-x86 ;;
  *) echo "[wunder-build] unsupported build host: ${host_arch:-unknown}" >&2; exit 2 ;;
esac
builder_root="${WUNDER_BUILDER_ROOT:-$repo_root/../Rust-builder/$host_profile}"
offline_root="${WUNDER_OFFLINE_ROOT:-$builder_root/offline}"
# The Docker image is an ARM64 Ubuntu 18.04 builder and always reads kylin-arm,
# even when the host itself defaults to kylin-x86.
docker_builder_root="${WUNDER_DOCKER_BUILDER_ROOT:-$repo_root/../Rust-builder/kylin-arm}"
target=""
arch=""
build_all=0
mode=native

usage() {
  cat <<'EOF'
Usage:
  build.sh -t desktop|cli -a linux-arm64|linux-x64|win7-x86|win10-x64|macos-x64|macos-arm64 [--native|--docker]
  build.sh -all [--native|--docker]

Options:
  -t, -target, --target  Build one program: desktop or cli.
  -a, -arch, --arch      Select one distribution architecture.
                         linux-arm64: Desktop AppDir archive or CLI ELF.
                         linux-x64: Desktop AppDir archive or CLI ELF.
                         win7-x86:    Win7-compatible Desktop or CLI PE
                                      (i686-win7-windows-gnu with -Z build-std).
                         win10-x64:   Windows 10/11 x64 Desktop or CLI PE
                                      (x86_64-pc-windows-msvc via cargo-xwin,
                                      x86_64 host only).
                         macos-x64 / macos-arm64:
                                      Mach-O Desktop bundle input or CLI binary,
                                      packaged with build.sh pack-macos.
  -all, --all            Build every distribution available on this host: both programs for
                         Linux ARM64, Linux x64 and Win7 x86, plus macOS arm64. Linux Desktop
                         outputs are AppDir archives. macOS x64 只有显式 `-a macos-x64` 才构建。
                         macOS is added on Darwin, or on Linux when the SDK carries the
                         prefabricated macos-cross tree (packaging/gitea/prepare-macos-cross.sh).
  --native         Build directly on this Linux host (default).
  --docker         Run the ARM64 Ubuntu 18.04 build image. Requires Rust-builder/kylin-arm.

Host profiles (chosen from uname -m, override the SDK with WUNDER_BUILDER_ROOT):
  aarch64  Rust-builder/kylin-arm builds every target natively.
  x86_64   Rust-builder/kylin-x86 builds Linux x64 natively and cross-builds
           Linux ARM64, Win7 x86 and Win10 x64 with the SDK toolchains.

macOS targets use the Xcode command line tools on Darwin, and the osxcross tree
from the offline SDK on Linux; neither path needs Rosetta or a Mac in CI.

On Windows, use build.bat. Its win7-x86 target uses Rust-builder/win7 directly.
EOF
}

normalize_arch() {
  case "$1" in
    linux-arm64|arm64) printf '%s\n' linux-arm64 ;;
    linux-x64|x64|linux-x86_64) printf '%s\n' linux-x64 ;;
    win7-x86|win7|win32-x86|win32|windows-x86) printf '%s\n' win7-x86 ;;
    win10-x64|win10|windows-x64) printf '%s\n' win10-x64 ;;
    macos-x64|macos-x86_64|macos64) printf '%s\n' macos-x64 ;;
    macos-arm64|macos-aarch64|macosm1) printf '%s\n' macos-arm64 ;;
    *) return 1 ;;
  esac
}

fail() {
  echo "[wunder-build] $*" >&2
  exit 2
}

while (($#)); do
  case "$1" in
    -t|-target|--target)
      shift
      (($#)) || fail "missing value after -t"
      target="$1"
      ;;
    -a|-arch|--arch)
      shift
      (($#)) || fail "missing value after -a"
      arch="$(normalize_arch "$1")" || fail "unsupported architecture: $1"
      ;;
    -all|--all) build_all=1 ;;
    --native) mode=native ;;
    --docker) mode=docker ;;
    -h|--help) usage; exit 0 ;;
    *) fail "unsupported option: $1" ;;
  esac
  shift
done

if [[ "$build_all" == 1 ]]; then
  [[ -z "$target" && -z "$arch" ]] || fail "-all already selects every program and architecture; do not combine it with --target or --arch"
else
  [[ "$target" == desktop || "$target" == cli ]] || fail "--target must be desktop or cli"
  [[ -n "$arch" ]] || fail "--arch is required unless -all is used"
fi

# Build only the requested target in an isolated container. All architecture
# selection is forwarded as arguments instead of being reconstructed from a
# shell string, preventing an empty optional argument from changing the call.
run_in_docker() {
  command -v docker >/dev/null 2>&1 || fail "Docker is required for --docker"
  [[ "$build_all" == 1 || "$arch" != macos-* ]] \
    || fail "macOS targets run on the host toolchain, not in the Linux Docker image; drop --docker"
  [[ -d "$docker_builder_root/offline" ]] || fail "kylin-arm offline SDK is missing: $docker_builder_root/offline (set WUNDER_DOCKER_BUILDER_ROOT)"

  local -a docker_args=(
    run --rm --network none --platform linux/arm64
    -e WUNDER_IN_DOCKER=1
    -e WUNDER_REPO_ROOT=/workspace
    -e WUNDER_BUILDER_ROOT=/builder/kylin-arm
    -e WUNDER_OFFLINE_ROOT=/builder/kylin-arm/offline
    -v "$repo_root:/workspace"
    -v "$docker_builder_root:/builder/kylin-arm:ro"
  )
  local -a nested_args=(--native)
  if [[ "$build_all" == 1 ]]; then
    nested_args+=(-all)
  else
    nested_args+=(-t "$target" -a "$arch")
  fi
  exec docker "${docker_args[@]}" -w /workspace "${WUNDER_SLINT_LINUX_DOCKER_IMAGE:-rcho-slint-arm64-ubuntu18:latest}" bash /workspace/build.sh "${nested_args[@]}"
}

if [[ "$mode" == docker && "${WUNDER_IN_DOCKER:-0}" != 1 ]]; then
  run_in_docker
fi

[[ "$host_os" == Linux || "$host_os" == Darwin ]] \
  || fail "Linux or macOS host required; use build.bat on Windows"
# macOS builds do not read the Linux SDK on Darwin, so only demand it when the
# selected work actually needs it.
needs_linux_sdk=0
if [[ "$build_all" == 1 ]]; then
  needs_linux_sdk=1
elif [[ "$arch" != macos-* ]]; then
  needs_linux_sdk=1
fi
if [[ "$needs_linux_sdk" == 1 ]]; then
  [[ "$host_os" == Linux ]] || fail "Linux and Win7 targets require a Linux host; use build.bat on Windows"
  [[ -d "$offline_root" ]] || fail "offline SDK is missing: $offline_root (expected the $host_profile profile)"
fi

# The macOS cross tree is optional in -all: kits prepared without it simply
# skip the macOS entries instead of failing every other architecture. A tree
# without darwin std counts as unprepared, otherwise -all would fail on its
# last two entries after hours of work.
macos_available=0
if [[ "$host_os" == Darwin ]]; then
  macos_available=1
elif [[ -x "${WUNDER_MACOS_CROSS_ROOT:-$offline_root/macos-cross}/osxcross/target/bin/oa64-clang" ]]; then
  for toolchain in "$offline_root"/rust/toolchains/*; do
    if [[ -d "$toolchain/lib/rustlib/aarch64-apple-darwin/lib" ]]; then
      macos_available=1
      break
    fi
  done
fi

run_builder() {
  local script="$1"
  shift
  WUNDER_REPO_ROOT="$repo_root" \
    WUNDER_BUILDER_ROOT="$builder_root" \
    WUNDER_OFFLINE_ROOT="$offline_root" \
    "$@" bash "$script"
}

# macOS 不带 -a 之外的参数：交叉树路径单独透传，避免把 -a 当成 env 的选项。
run_macos_builder() {
  local script="$1"
  local mac_arch="$2"
  WUNDER_REPO_ROOT="$repo_root" \
    WUNDER_BUILDER_ROOT="$builder_root" \
    WUNDER_OFFLINE_ROOT="$offline_root" \
    WUNDER_MACOS_CROSS_ROOT="${WUNDER_MACOS_CROSS_ROOT:-$offline_root/macos-cross}" \
    bash "$script" -a "$mac_arch"
}

build_one() {
  local selected_target="$1"
  local selected_arch="$2"
  local script=""

  case "$selected_arch:$selected_target" in
    linux-arm64:desktop)
      run_builder "$repo_root/builders/build-linux-arm64-desktop.sh" env
      ;;
    linux-arm64:cli)
      run_builder "$repo_root/builders/build-cli-linux-arm64-offline.sh" env
      ;;
    linux-x64:desktop)
      run_builder "$repo_root/builders/build-linux-x64-desktop.sh" env
      ;;
    linux-x64:cli)
      run_builder "$repo_root/builders/build-cli-linux-x64-offline.sh" env
      ;;
    win7-x86:desktop)
      if [[ "$host_arch" == x86_64 ]]; then
        run_builder "$repo_root/builders/build-win7-x86-offline.sh" env
      else
        run_builder "$repo_root/builders/build-win7-arm64-offline.sh" env
      fi
      ;;
    win7-x86:cli)
      if [[ "$host_arch" == x86_64 ]]; then
        run_builder "$repo_root/builders/build-cli-win7-x86-offline.sh" env
      else
        run_builder "$repo_root/builders/build-cli-win7-arm64-offline.sh" env
      fi
      ;;
    win10-x64:desktop)
      run_builder "$repo_root/builders/build-win10-x64-offline.sh" env
      ;;
    win10-x64:cli)
      run_builder "$repo_root/builders/build-cli-win10-x64-offline.sh" env
      ;;
    macos-x64:desktop)
      run_macos_builder "$repo_root/builders/build-macos-desktop.sh" x64
      ;;
    macos-x64:cli)
      run_macos_builder "$repo_root/builders/build-macos-cli.sh" x64
      ;;
    macos-arm64:desktop)
      run_macos_builder "$repo_root/builders/build-macos-desktop.sh" arm64
      ;;
    macos-arm64:cli)
      run_macos_builder "$repo_root/builders/build-macos-cli.sh" arm64
      ;;
    *) fail "unsupported build matrix entry: $selected_target/$selected_arch" ;;
  esac
}

if [[ "$build_all" == 1 ]]; then
  build_one desktop linux-arm64
  build_one cli linux-arm64
  build_one desktop linux-x64
  build_one cli linux-x64
  build_one desktop win7-x86
  build_one cli win7-x86
  if [[ "$host_arch" == x86_64 ]] && command -v cargo-xwin >/dev/null && command -v clang-cl >/dev/null; then
    build_one desktop win10-x64
    build_one cli win10-x64
  else
    echo "[wunder-build] cargo-xwin/clang-cl are absent; skipping win10-x64 (x86_64 host with MSVC cross tools required)"
  fi
  # macOS 默认只出 Apple Silicon；Intel 版留作显式 `-a macos-x64` 的按需构建。
  # 双架构只在准备好的宿主上追加，且永远是最后两项：-all 的失败点不应该落在
  # 没有预制的 Linux 套件上。
  if [[ "$macos_available" == 1 ]]; then
    build_one desktop macos-arm64
    build_one cli macos-arm64
  else
    echo "[wunder-build] macOS cross tree is absent; skipping macos-arm64 (see packaging/gitea/prepare-macos-cross.sh)"
  fi
else
  if [[ "$arch" == macos-* && "$macos_available" == 0 ]]; then
    fail "macOS cross tree is missing or carries no darwin std: ${WUNDER_MACOS_CROSS_ROOT:-$offline_root/macos-cross} (run packaging/gitea/prepare-macos-cross.sh)"
  fi
  build_one "$target" "$arch"
fi
