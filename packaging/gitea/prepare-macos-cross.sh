#!/usr/bin/env bash
# 预制 macOS 交叉构建环境，供离线 CI 套件在 Linux worker 上产出 Mach-O。
#
# 产物是套件 SDK 根目录下的 macos-cross/：
#   macos-cross/osxcross/target/bin/oa64-clang 等包装器与 cctools
#   macos-cross/osxcross/target/SDK/MacOSX*.sdk
#   macos-cross/manifest.json
# Rust 侧没有单独的交叉编译器：只需把 darwin 的 std 装进套件里的工具链
# （rust/toolchains/*/lib/rustlib/<triple>），本脚本的 --install-rust-std 负责这一步。
#
# 在准备机（有网络）运行，之后 CI 全程离线。macOS SDK 不能随仓库分发，
# 需要自备：Xcode 里的 MacOSX*.sdk 目录或其 tar 打包，--sdk 接受两者。
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"

sdk_input=""
osxcross_source=""
osxcross_dir=""
output_dir=""
sdk_root=""
docker_image=""
jobs="${JOBS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)}"
rust_std_tarballs=()
install_rust_std=1
make_tarball=0
incremental=0
keep_work=0

usage() {
  cat <<'EOF'
用法: packaging/gitea/prepare-macos-cross.sh --sdk PATH [选项]

必需:
  --sdk PATH              MacOSX*.sdk 目录，或包含它的 .tar/.tar.gz/.tar.xz。
                          来源：Xcode.app/Contents/Developer/Platforms/
                          MacOSX.platform/Developer/SDKs/MacOSX*.sdk。

交叉工具链来源（三选一）:
  --osxcross-tar PATH     osxcross 源码 tar 包（离线准备机）
  --osxcross-dir PATH     已编译好的 osxcross 目录（含 target/bin 与 target/SDK）
  --download              从 GitHub 拉取 osxcross 源码（需网络；OSXCROSS_REF 可换分支）

输出与套件:
  -o, --output DIR        默认写入套件 SDK 的 macos-cross/
  --sdk-root DIR          显式指定套件 SDK 根目录（默认取 $WUNDER_OFFLINE_ROOT
                          或相邻的 Rust-builder/<profile>/offline）
  --install-rust-std      把两个 darwin 目标装进套件 Rust 工具链（默认开启）
  --no-rust-std           不改动套件 Rust 工具链
  --rust-std PATH         离线 rust-std tar.xz（可重复），代替 rustup 联网安装
  --tarball               额外打包成 macos-cross-<host>.tar.gz，便于单独转运
  --docker-image IMAGE    在容器里编译 osxcross，用与 CI worker 一致的 glibc 基线
  --incremental           output 已有编译结果时保留，只补缺
  --keep-work             保留临时编译目录
  -h, --help              显示本帮助
EOF
}

fail() { echo "[prepare-macos-cross] $*" >&2; exit 2; }
log() { echo "[prepare-macos-cross] $*"; }
warn() { echo "[prepare-macos-cross] WARN: $*" >&2; }

while (($#)); do
  case "$1" in
    --sdk) shift; (($#)) || fail "--sdk 缺少参数"; sdk_input="$1" ;;
    --osxcross-tar) shift; (($#)) || fail "--osxcross-tar 缺少参数"; osxcross_source="$1" ;;
    --osxcross-dir) shift; (($#)) || fail "--osxcross-dir 缺少参数"; osxcross_dir="$1" ;;
    --download) osxcross_source="download" ;;
    -o|--output) shift; (($#)) || fail "--output 缺少参数"; output_dir="$1" ;;
    --sdk-root) shift; (($#)) || fail "--sdk-root 缺少参数"; sdk_root="$1" ;;
    --install-rust-std) install_rust_std=1 ;;
    --no-rust-std) install_rust_std=0 ;;
    --rust-std) shift; (($#)) || fail "--rust-std 缺少参数"; rust_std_tarballs+=("$1") ;;
    --tarball) make_tarball=1 ;;
    --docker-image) shift; (($#)) || fail "--docker-image 缺少参数"; docker_image="$1" ;;
    --incremental) incremental=1 ;;
    --keep-work) keep_work=1 ;;
    -h|--help) usage; exit 0 ;;
    *) fail "未知参数: $1" ;;
  esac
  shift
done

[[ -n "$sdk_input" ]] || { usage; exit 2; }

# --- 1. 套件 SDK 根目录与输出位置 -------------------------------------------
if [[ -z "$sdk_root" ]]; then
  if [[ -n "${WUNDER_OFFLINE_ROOT:-}" ]]; then
    sdk_root="$WUNDER_OFFLINE_ROOT"
  else
    for candidate in "$repo_root"/../Rust-builder/*/offline; do
      if [[ -d "$candidate/rust" ]]; then sdk_root="$(cd "$candidate" && pwd -P)"; break; fi
    done
  fi
fi
if [[ -n "$sdk_root" ]]; then
  [[ -d "$sdk_root" ]] || fail "套件 SDK 根目录不存在: $sdk_root"
fi
output_dir="${output_dir:-${sdk_root:+$sdk_root/macos-cross}}"
[[ -n "$output_dir" ]] || fail "未指定 --output，也找不到套件 SDK 根目录"
mkdir -p "$output_dir"

work="$(mktemp -d "${TMPDIR:-/tmp}/wunder-macos-cross.XXXXXXXX")"
cleanup() {
  local status=$?
  if ((keep_work)); then
    log "保留临时目录: $work"
  else
    rm -rf -- "$work"
  fi
  exit "$status"
}
trap cleanup EXIT

# --- 2. 解出 macOS SDK -------------------------------------------------------
sdk_dir=""
case "$sdk_input" in
  *.tar|*.tar.gz|*.tgz|*.tar.xz|*.txz)
    log "解包 macOS SDK: $sdk_input"
    tar -xf "$sdk_input" -C "$work"
    sdk_dir="$(find "$work" -maxdepth 3 -type d -name 'MacOSX*.sdk' -print | sort | tail -n 1)"
    ;;
  *)
    [[ -d "$sdk_input" ]] || fail "--sdk 需要是 MacOSX*.sdk 目录或 tar 包: $sdk_input"
    sdk_dir="$(cd "$sdk_input" && pwd -P)"
    ;;
esac
[[ -n "$sdk_dir" ]] || fail "压缩包里没有 MacOSX*.sdk"
sdk_name="$(basename "$sdk_dir")"
[[ "$sdk_name" == MacOSX*.sdk ]] || fail "SDK 目录名需要是 MacOSX*.sdk: $sdk_name"
log "SDK: $sdk_name"

# --- 3. 准备 osxcross -------------------------------------------------------
osxcross_src=""
if [[ -n "$osxcross_dir" ]]; then
  osxcross_src="$(cd "$osxcross_dir" && pwd -P)"
elif [[ "$osxcross_source" == "download" ]]; then
  command -v git >/dev/null 2>&1 || fail "--download 需要 git：GitHub 的源码归档不含 cctools 子模块"
  osxcross_ref="${OSXCROSS_REF:-master}"
  log "拉取 osxcross 源码 $osxcross_ref（含 cctools 子模块）"
  # GitHub 的 archive/refs/tags 包不含子模块，cctools-port 只随 git clone 下来。
  git clone --depth 1 --branch "$osxcross_ref" --recurse-submodules --shallow-submodules \
    https://github.com/tpoechtrager/osxcross "$work/osxcross" \
    || fail "osxcross 源码下载失败；可改用 --osxcross-tar 提供本地包"
  osxcross_src="$work/osxcross"
elif [[ -n "$osxcross_source" ]]; then
  log "解包 osxcross 源码: $osxcross_source"
  case "$osxcross_source" in
    *.tar|*.tar.gz|*.tgz|*.tar.xz|*.txz) tar -xf "$osxcross_source" -C "$work" ;;
    *) fail "--osxcross-tar 需要是 tar 包: $osxcross_source" ;;
  esac
  osxcross_src="$(find "$work" -maxdepth 1 -type d \( -name 'osxcross-*' -o -name 'osxcross' \) -print | head -n 1)"
else
  fail "需要 --osxcross-tar、--osxcross-dir 或 --download 之一"
fi
[[ -n "$osxcross_src" && -d "$osxcross_src" ]] || fail "osxcross 源码目录缺失"

if [[ -z "$osxcross_dir" ]]; then
  # osxcross 的 build.sh 只认 tarballs/ 下的 SDK 包，这里先按它的约定投放。
  [[ -x "$osxcross_src/build.sh" ]] || fail "osxcross 源码里没有可执行的 build.sh: $osxcross_src"
  mkdir -p "$osxcross_src/tarballs"
  if ! find "$osxcross_src/tarballs" -maxdepth 1 -name "$sdk_name.tar.*" -print | grep -q .; then
    log "打包 SDK 供 osxcross 使用（$sdk_name.tar.gz）"
    tar -czf "$osxcross_src/tarballs/$sdk_name.tar.gz" -C "$(dirname "$sdk_dir")" "$sdk_name"
  fi
  if [[ ! -d "$osxcross_src/target/bin" || "$incremental" == 0 ]]; then
    if [[ -n "$docker_image" ]]; then
      command -v docker >/dev/null 2>&1 || fail "--docker-image 需要 docker"
      log "在容器 $docker_image 里编译 osxcross（glibc 基线与 CI worker 对齐）"
      docker run --rm \
        -v "$osxcross_src:/work/osxcross" \
        -e "MACOSX_DEPLOYMENT_TARGET=${WUNDER_MACOSX_DEPLOYMENT_TARGET:-11.0}" \
        -e "JOBS=$jobs" \
        -w /work/osxcross \
        "$docker_image" \
        bash -euc '
          apt-get update
          apt-get install -y --no-install-recommends \
            build-essential clang cmake libssl-dev libxml2-dev zlib1g-dev \
            libbz2-dev libzstd-dev liblzma-dev xz-utils patch python3 git ca-certificates curl
          UNATTENDED=1 ./build.sh -j"$JOBS"
        ' || fail "容器内编译 osxcross 失败"
      if [[ ! -w "$osxcross_src/target" ]]; then
        log "把容器产出的文件交还给当前用户"
        docker run --rm -v "$osxcross_src:/work" "$docker_image" \
          chown -R "$(id -u):$(id -g)" /work >/dev/null 2>&1 || warn "chown 失败，请手工修正 $osxcross_src 的属主"
      fi
    else
      log "在宿主编译 osxcross（需 clang/cmake/libssl-dev 等，glibc 不得新于 CI worker）"
      ( cd "$osxcross_src" && MACOSX_DEPLOYMENT_TARGET="${WUNDER_MACOSX_DEPLOYMENT_TARGET:-11.0}" \
          UNATTENDED=1 ./build.sh -j"$jobs" )
    fi
  fi
fi

[[ -x "$osxcross_src/target/bin/oa64-clang" ]] || fail "osxcross 缺少 oa64-clang: $osxcross_src/target/bin"
[[ -x "$osxcross_src/target/bin/o64-clang" ]] || fail "osxcross 缺少 o64-clang: $osxcross_src/target/bin"
[[ -n "$(find "$osxcross_src/target/SDK" -maxdepth 1 -name 'MacOSX*.sdk' -print 2>/dev/null)" ]] \
  || fail "osxcross 的 target/SDK 下没有 MacOSX*.sdk"

# --- 4. 安装到输出目录 -------------------------------------------------------
if [[ ! -d "$output_dir/osxcross/target" ]]; then
  mkdir -p "$output_dir/osxcross"
  cp -a "$osxcross_src/target" "$output_dir/osxcross/"
  for extra in README.md LICENSE build.sh tools; do
    if [[ -e "$osxcross_src/$extra" ]]; then cp -a "$osxcross_src/$extra" "$output_dir/osxcross/"; fi
  done
else
  log "复用已有的交叉工具链: $output_dir/osxcross"
fi
mac_sdk_in_output="$(find "$output_dir/osxcross/target/SDK" -maxdepth 1 -name 'MacOSX*.sdk' -print | sort | tail -n 1)"
[[ -n "$mac_sdk_in_output" ]] || fail "输出目录里没有 MacOSX*.sdk，交叉工具链不完整"

# --- 5. 把 darwin std 装进套件 Rust 工具链 -----------------------------------
host_triple="$(uname -m)"
case "$host_triple" in
  x86_64) host_triple=x86_64-unknown-linux-gnu ;;
  aarch64|arm64) host_triple=aarch64-unknown-linux-gnu ;;
  *) fail "准备机需要 x86_64 或 aarch64 Linux（当前 $host_triple）" ;;
esac
mac_targets="x86_64-apple-darwin aarch64-apple-darwin"

if [[ "${#rust_std_tarballs[@]}" -gt 0 ]]; then
  for tarball in "${rust_std_tarballs[@]}"; do
    [[ -f "$tarball" ]] || fail "rust-std 包不存在: $tarball"
    log "解包 rust-std: $(basename "$tarball")"
    mkdir -p "$work/rust-std"
    tar -xf "$tarball" -C "$work/rust-std"
    unpacked="$(find "$work/rust-std" -maxdepth 1 -type d -name 'rust-std-*' -print | head -n 1)"
    [[ -n "$unpacked" ]] || fail "rust-std 包结构不对: $tarball"
    for toolchain in "${sdk_root:-/nonexistent}"/rust/toolchains/*; do
      [[ -d "$toolchain/lib/rustlib" ]] || continue
      for target in $mac_targets; do
        [[ -d "$unpacked/rustlib/$target" ]] || continue
        if [[ -d "$toolchain/lib/rustlib/$target/lib" ]]; then continue; fi
        cp -a "$unpacked/rustlib/$target" "$toolchain/lib/rustlib/"
        log "写入 $(basename "$toolchain")/$target"
      done
    done
  done
elif ((install_rust_std)) && [[ -n "$sdk_root" ]]; then
  if ! command -v rustup >/dev/null 2>&1; then
    warn "没有 rustup，跳过 darwin std 安装；可改用 --rust-std 提供离线包"
  else
    for toolchain in "$sdk_root"/rust/toolchains/*; do
      name="$(basename "$toolchain")"
      rustup_root="${RUSTUP_HOME:-$HOME/.rustup}"
      for target in $mac_targets; do
        if [[ -d "$toolchain/lib/rustlib/$target/lib" ]]; then continue; fi
        rustup target add --toolchain "$name" "$target" >/dev/null 2>&1 \
          || warn "无法为 $name 安装 $target（可稍后用 --rust-std 补齐）"
        if [[ -d "$rustup_root/toolchains/$name/lib/rustlib/$target/lib" ]]; then
          mkdir -p "$toolchain/lib/rustlib"
          cp -a "$rustup_root/toolchains/$name/lib/rustlib/$target" "$toolchain/lib/rustlib/"
          log "写入 $name/$target"
        fi
      done
    done
  fi
fi

# --- 6. 清单与自检 -----------------------------------------------------------
missing_std=""
if [[ -n "$sdk_root" ]]; then
  for toolchain in "$sdk_root"/rust/toolchains/*; do
    for target in $mac_targets; do
      if [[ ! -d "$toolchain/lib/rustlib/$target/lib" ]]; then
        missing_std="$missing_std $(basename "$toolchain")/$target"
      fi
    done
  done
fi

cat > "$output_dir/manifest.json" <<EOF
{
  "prepared_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "host": "$host_triple",
  "sdk": "$sdk_name",
  "deployment_target": "${WUNDER_MACOSX_DEPLOYMENT_TARGET:-11.0}",
  "targets": ["x86_64-apple-darwin", "aarch64-apple-darwin"],
  "rust_std_missing": "$(echo "$missing_std" | sed 's/^ *//')"
}
EOF

log "交叉工具链就绪: $output_dir/osxcross"
if [[ -n "$missing_std" ]]; then
  warn "这些套件工具链仍缺 darwin std:$missing_std"
  warn "用 --rust-std 补 rust-std-<version>-<target>.tar.xz 后重跑。"
else
  log "套件 Rust 工具链均带 darwin std"
fi

if ((make_tarball)); then
  archive="$(cd "$output_dir/.." && pwd -P)/macos-cross-$(uname -m).tar.gz"
  tar --sort=name --numeric-owner -czf "$archive" -C "$output_dir/.." macos-cross
  log "已打包: $archive"
fi

log "完成。把 macos-cross/ 放进套件 SDK 根目录，CI 的 macos 任务即可离线构建。"
