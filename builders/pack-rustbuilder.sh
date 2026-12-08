#!/usr/bin/env bash
# 从离线构建 SDK 打成 wunder 运行时包：rustbuilder。
#
# 产物落到 wunder 的运行时目录，容器启动时解包给智能体离线构建 Rust 程序：
#   config/runtime/linux-arm64/rustbuilder-<版本>-linux-arm64.tar.gz
#
# 用法：
#   bash builders/pack-rustbuilder.sh --profile kylin-arm --install
#   bash builders/pack-rustbuilder.sh --sdk /opt/Rust-builder/kylin-arm --output target/rustbuilder
#
# 参数：
#   --profile auto|kylin-arm|kylin-x86  默认按本机架构（aarch64→kylin-arm，x86_64→kylin-x86）
#   --sdk PATH                          Rust-builder/<profile> 或其中的 offline 目录
#   --output DIR                        产物目录，默认 target/rustbuilder
#   --install                           直接写到 config/runtime/linux-<arch>
#   --version V                         覆盖版本号（默认取 config/app_version.json）
#   --zig auto|none|TARBALL|DIR         交叉链接器来源；auto=按需下载固定版本
#   --keep-stage                        保留暂存目录便于排查
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
profile="auto"
sdk_arg=""
output=""
install=0
version=""
zig_spec="auto"
keep_stage=0

ZIG_VERSION="0.13.0"
zig_sha_x86_64="d45312e61ebcc48032b77bc4cf7fd6915c11fa16e4aad116b66c9468211230ea"
zig_sha_aarch64="041ac42323837eb5624068acd8b00cd5777dac4cf91179e8dad7a7e90dd0c556"

log() { printf '[rustbuilder] %s\n' "$*"; }
die() { printf '[rustbuilder] 错误：%s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --profile) profile="${2:?}"; shift 2 ;;
    --sdk) sdk_arg="${2:?}"; shift 2 ;;
    --output) output="${2:?}"; shift 2 ;;
    --install) install=1; shift ;;
    --version) version="${2:?}"; shift 2 ;;
    --zig) zig_spec="${2:?}"; shift 2 ;;
    --keep-stage) keep_stage=1; shift ;;
    -h|--help) sed -n '2,20p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) die "未知参数 $1" ;;
  esac
done

host_arch="$(uname -m)"
case "$host_arch" in
  aarch64|arm64) host_arch=arm64 ;;
  x86_64|amd64) host_arch=x64 ;;
  *) die "不支持的宿主架构 $host_arch" ;;
esac

if [ "$profile" = auto ]; then
  if [ "$host_arch" = arm64 ]; then profile=kylin-arm; else profile=kylin-x86; fi
fi
case "$profile" in
  kylin-arm|kylin-x86) ;;
  *) die "未知 SDK profile：$profile" ;;
esac

sdk_root="${sdk_arg:-$repo_root/../Rust-builder/$profile}"
[ -d "$sdk_root" ] || die "找不到 SDK：$sdk_root（用 --sdk 指定 Rust-builder/$profile）"
if [ -d "$sdk_root/offline/rust/toolchains" ]; then
  sdk="$sdk_root/offline"
elif [ -d "$sdk_root/rust/toolchains" ]; then
  sdk="$sdk_root"
else
  die "$sdk_root 不是离线 SDK：缺少 rust/toolchains"
fi

[ -d "$sdk/cargo-vendor-slint" ] || die "$sdk 缺少 cargo-vendor-slint"
vendor_count="$(find "$sdk/cargo-vendor-slint" -mindepth 1 -maxdepth 1 -type d | wc -l)"
[ "$vendor_count" -gt 100 ] || die "vendor 快照不完整（只有 $vendor_count 个 crate）"

if [ -z "$version" ]; then
  version="$(sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$repo_root/config/app_version.json" | head -1)"
fi
[ -n "$version" ] || die "无法确定版本号"

if [ -z "$output" ]; then
  if [ "$install" = 1 ]; then
    output="$repo_root/config/runtime/linux-$host_arch"
  else
    output="$repo_root/target/rustbuilder"
  fi
fi

# 稳定版与 nightly：nightly 带 rust-src，win7 目标要用 -Z build-std 重建 std。
stable_src=""
nightly_src=""
while IFS= read -r dir; do
  [ -n "$dir" ] || continue
  name="$(basename "$dir")"
  if [ ! -x "$dir/bin/rustc" ]; then continue; fi
  case "$name" in
    nightly-*) [ -n "$nightly_src" ] || nightly_src="$dir" ;;
    *) stable_src="$dir" ;;
  esac
done < <(find "$sdk/rust/toolchains" -mindepth 1 -maxdepth 1 -type d | sort -V)
[ -n "$stable_src" ] || die "SDK 里没有稳定版工具链：$sdk/rust/toolchains"
[ -n "$nightly_src" ] || log "警告：SDK 里没有 nightly，win7-x86 目标将不可用"

# 工具链版本：优先问 rustc，跨架构时退回目录名。
toolchain_version() {
  local dir="$1" name ver
  name="$(basename "$dir")"
  if "$dir/bin/rustc" --version >/dev/null 2>&1; then
    "$dir/bin/rustc" --version | awk '{print $2}'
    return 0
  fi
  ver="${name%-i686-*}"
  ver="${ver%-x86_64-*}"
  ver="${ver%-aarch64-*}"
  printf '%s' "$ver"
}

stable_ver="$(toolchain_version "$stable_src")"
nightly_ver=""
if [ -n "$nightly_src" ]; then
  # nightly 用日期做标识，比 rustc 的 “1.96.0-nightly” 更稳定。
  nightly_ver="$(basename "$nightly_src" | sed -nE 's/^nightly-([0-9]{4}-[0-9]{2}-[0-9]{2}).*/\1/p')"
  [ -n "$nightly_ver" ] || nightly_ver="$(toolchain_version "$nightly_src")"
fi

mingw_src="$sdk/mingw-i686-windows-gnu"
have_mingw=0
[ -x "$mingw_src/portable-bin/i686-w64-mingw32-rust-gcc" ] && have_mingw=1

# wunder 的 Slint 补丁：桌面版 vendor 目录 + win7 剪贴板补丁。
slint_patch_dirs=(
  i-slint-compiler-1.19
  i-slint-backend-winit-1.19
  i-slint-common-1.19
  i-slint-core-1.19
  i-slint-renderer-software-1.19
  softbuffer-0.4.8
  fontique-0.12
  parley-0.12
  winit-0.30.2
)
slint_vendor="$repo_root/crates/wunder-desktop/frontend/vendor"
for dir in "${slint_patch_dirs[@]}"; do
  [ -d "$slint_vendor/$dir" ] || die "缺少 Slint 补丁目录：$slint_vendor/$dir"
done
arboard_patch="$repo_root/patches/win7/arboard-3.7.0-win7"
[ -d "$arboard_patch" ] || die "缺少 win7 剪贴板补丁：$arboard_patch"

stage_parent="${TMPDIR:-/tmp}"
stage="$(mktemp -d "$stage_parent/wunder-rustbuilder.XXXXXX")"
stage_root="$stage/rustbuilder"
mkdir -p "$stage_root"
cleanup() {
  if [ "$keep_stage" = 1 ]; then log "暂存目录保留在 $stage"; else rm -rf "$stage"; fi
}
trap cleanup EXIT

log "SDK：$sdk（$profile，宿主 $host_arch）"
log "版本：$version；stable=$stable_ver nightly=${nightly_ver:-无}"

# 1) 工具链
copy_toolchain() {
  local src="$1" dest="$2" keep_rust_src="$3"
  mkdir -p "$stage_root/toolchains/$dest"
  tar -C "$src" \
    --exclude='./share/doc' --exclude='./share/man' \
    -cf - . | tar -C "$stage_root/toolchains/$dest" -xf -
  if [ "$keep_rust_src" != 1 ]; then
    rm -rf "$stage_root/toolchains/$dest/lib/rustlib/src"
  fi
}
copy_toolchain "$stable_src" "stable-$stable_ver" 0
if [ -n "$nightly_src" ]; then
  copy_toolchain "$nightly_src" "nightly-$nightly_ver" 1
fi

# 2) win7 x86 交叉工具
if [ "$have_mingw" = 1 ]; then
  mkdir -p "$stage_root/mingw-i686-windows-gnu"
  tar -C "$mingw_src" -cf - . | tar -C "$stage_root/mingw-i686-windows-gnu" -xf -
else
  log "警告：SDK 未提供 aarch64 可执行的 MinGW，win7-x86 目标将不可用"
fi

# 3) 依赖快照
log "复制 vendor 快照（$vendor_count 个 crate）"
mkdir -p "$stage_root/vendor"
tar -C "$sdk/cargo-vendor-slint" -cf - . | tar -C "$stage_root/vendor" -xf -

# 4) Slint 补丁与模板
for dir in "${slint_patch_dirs[@]}"; do
  mkdir -p "$stage_root/slint/vendor/$dir"
  tar -C "$slint_vendor/$dir" -cf - . | tar -C "$stage_root/slint/vendor/$dir" -xf -
done
mkdir -p "$stage_root/slint/vendor/arboard-3.7.0-win7"
tar -C "$arboard_patch" -cf - . | tar -C "$stage_root/slint/vendor/arboard-3.7.0-win7" -xf -

cp -a "$repo_root/builders/rustbuilder/templates" "$stage_root/templates"
cp -a "$repo_root/builders/rustbuilder/env.sh" "$stage_root/env.sh"
cp -a "$repo_root/builders/rustbuilder/targets.json" "$stage_root/targets.json"
cp -a "$repo_root/builders/rustbuilder/README.md" "$stage_root/README.md"

# 5) zig：Linux 交叉链接器，产出 glibc 2.17 起的可执行文件
zig_installed=0
install_zig_archive() {
  local archive="$1"
  mkdir -p "$stage_root/tools/zig"
  tar -C "$stage_root/tools/zig" --strip-components=1 -xf "$archive"
  printf '%s\n' "$ZIG_VERSION" > "$stage_root/tools/zig/VERSION"
}
case "$zig_spec" in
  none)
    log "警告：跳过 zig，linux 交叉目标将不可用"
    ;;
  auto|"")
    # 服务器通常不联网：先找 SDK 里现成且版本一致的 zig，找不到才下载固定版本。
    # 版本不一致的 zig 会改变 glibc 基线，宁可不用。
    zig_found=""
    system_zig="$(command -v zig 2>/dev/null || true)"
    for candidate in "${WUNDER_ZIG:-}" "$sdk_root/tools/zig/zig" "$sdk_root"/zig*/zig \
      "$sdk/tools/zig/zig" "$system_zig"; do
      [ -n "$candidate" ] && [ -x "$candidate" ] || continue
      cand_ver="$("$candidate" version 2>/dev/null || true)"
      if [ "$cand_ver" = "$ZIG_VERSION" ] || { [ -n "${WUNDER_ZIG:-}" ] && [ "$candidate" = "$WUNDER_ZIG" ]; }; then
        zig_found="$candidate"
        break
      fi
      log "忽略 $candidate：版本 ${cand_ver:-未知}，需要 $ZIG_VERSION"
    done
    if [ -n "$zig_found" ]; then
      log "使用已有 zig：$zig_found（$("$zig_found" version 2>/dev/null || echo '版本未知')）"
      mkdir -p "$stage_root/tools/zig"
      tar -C "$(dirname "$zig_found")" -cf - . | tar -C "$stage_root/tools/zig" -xf -
      "$zig_found" version > "$stage_root/tools/zig/VERSION" 2>/dev/null ||
        printf '%s\n' custom > "$stage_root/tools/zig/VERSION"
      zig_installed=1
    else
      zig_arch=""
      case "$host_arch" in
        arm64) zig_arch=aarch64 ;;
        x64) zig_arch=x86_64 ;;
      esac
      if [ -n "$zig_arch" ]; then
        tmp_zig="$stage/zig-$zig_arch.tar.xz"
        url="https://ziglang.org/download/$ZIG_VERSION/zig-linux-$zig_arch-$ZIG_VERSION.tar.xz"
        log "下载 zig $ZIG_VERSION（$zig_arch）"
        curl -fsSL --retry 3 -o "$tmp_zig" "$url" ||
          die "下载 zig 失败；离线环境请把 zig $ZIG_VERSION 放到 $sdk_root/tools/zig/zig，或用 --zig DIR 指定"
        expect_sha="zig_sha_$zig_arch"
        actual_sha="$(sha256sum "$tmp_zig" | awk '{print $1}')"
        [ "$actual_sha" = "${!expect_sha}" ] || die "zig 校验和不匹配：$actual_sha"
        install_zig_archive "$tmp_zig"
        zig_installed=1
      else
        log "警告：未知宿主架构，跳过 zig"
      fi
    fi
    ;;
  *)
    [ -e "$zig_spec" ] || die "--zig 指定的路径不存在：$zig_spec"
    if [ -d "$zig_spec" ]; then
      mkdir -p "$stage_root/tools/zig"
      tar -C "$zig_spec" -cf - . | tar -C "$stage_root/tools/zig" -xf -
      printf '%s\n' "custom" > "$stage_root/tools/zig/VERSION"
    else
      install_zig_archive "$zig_spec"
    fi
    zig_installed=1
    ;;
esac

# 6) crates 目录：智能体只能从这里挑库
log "生成 crates 目录"
catalog_tmp="$stage/catalog.jsonl"
find "$stage_root/vendor" -mindepth 2 -maxdepth 2 -name Cargo.toml | sort | while IFS= read -r manifest; do
  awk '
    /^\[package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^name = / { gsub(/^name = "|"[[:space:]]*$/, ""); name = $0 }
    in_pkg && /^version = / { gsub(/^version = "|"[[:space:]]*$/, ""); version = $0 }
    END { if (name != "" && version != "") printf "%s\t%s\n", name, version }
  ' "$manifest"
done | sort -u > "$catalog_tmp"
crate_total="$(wc -l < "$catalog_tmp")"
{
  printf '{\n  "schema": 1,\n  "source": "rustbuilder vendor snapshot",\n  "crates": [\n'
  awk -F '\t' 'NR > 1 { printf ",\n" } { printf "    {\"name\": \"%s\", \"version\": \"%s\"}", $1, $2 }' "$catalog_tmp"
  printf '\n  ]\n}\n'
} > "$stage_root/catalog.json"
awk -F '\t' '{ printf "%-40s %s\n", $1, $2 }' "$catalog_tmp" > "$stage_root/catalog.txt"

# 7) 清单
targets_available=""
if [ "$zig_installed" = 1 ]; then
  targets_available='"linux-arm64", "linux-x64"'
else
  targets_available="\"linux-$host_arch\""
fi
[ "$have_mingw" = 1 ] && targets_available="$targets_available, \"win7-x86\""
cat > "$stage_root/manifest.json" <<EOF
{
  "schema": 1,
  "name": "rustbuilder",
  "version": "$version",
  "arch": "$host_arch",
  "profile": "$profile",
  "built_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "rust": { "stable": "$stable_ver", "nightly": "${nightly_ver:-}" },
  "crates": $crate_total,
  "zig": "$( [ "$zig_installed" = 1 ] && printf '%s' "$ZIG_VERSION" || printf '' )",
  "targets": [$targets_available]
}
EOF

# 8) 打包
if ! mkdir -p "$output" 2>/dev/null; then
  die "无法写入 $output；运行时目录常由容器创建为 root 所有，用 sudo 或改用 --output"
fi
tarball="$output/rustbuilder-$version-linux-$host_arch.tar.gz"
log "打包 $tarball"
if command -v pigz >/dev/null 2>&1; then
  tar -C "$stage" --sort=name --owner=0 --group=0 --numeric-owner -cf - rustbuilder | pigz -p "$(nproc)" > "$tarball"
else
  tar -C "$stage" --sort=name --owner=0 --group=0 --numeric-owner -czf "$tarball" rustbuilder
fi
( cd "$output" && sha256sum "$(basename "$tarball")" > "$(basename "$tarball").sha256" )

tar -tzf "$tarball" rustbuilder/env.sh >/dev/null || die "产物校验失败：缺少 env.sh"

size="$(du -h "$tarball" | awk '{print $1}')"
if [ "$install" = 1 ]; then
  log "已写入运行时目录：$tarball（$size）"
  log "同步到服务器后重启服务端即可；沙箱启动时会解包并导出 WUNDER_RUSTBUILDER_ROOT"
else
  log "产物：$tarball（$size）"
  log "用 --install 直接写入 config/runtime/linux-$host_arch"
fi
log "可用目标：$targets_available"
