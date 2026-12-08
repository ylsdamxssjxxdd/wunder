#!/usr/bin/env bash
# rustbuilder 运行时环境。由「Rust 程序构建」技能与构建脚本 source，
# 不直接执行，也不在只读的包目录里写任何构建产物。
#
# 目录布局由 builders/pack-rustbuilder.sh 生成：
#   toolchains/stable-*/     固定 Rust 稳定工具链（宿主架构，含 x86_64-linux std）
#   toolchains/nightly-*/    固定 nightly（含 rust-src，用于 win7 的 -Z build-std）
#   mingw-i686-windows-gnu/  32 位 Windows 交叉链接器与导入库（win7-x86）
#   sysroots/                Ubuntu 18.04 运行库底座（可选 --glibc-floor）
#   tools/                   补充工具（zig 交叉链接器、x86_64 交叉 gcc）
#   vendor/                  cargo vendor 快照，唯一的依赖来源（禁网）
#   slint/                   wunder 的 Slint 补丁源码与模板副本
#   templates/               新建项目的模板

: "${WUNDER_RUSTBUILDER_ROOT:=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)}"

RB_ROOT="$WUNDER_RUSTBUILDER_ROOT"
RB_STABLE=""
RB_NIGHTLY=""
_rb_dir=""
for _rb_dir in "$RB_ROOT"/toolchains/stable-*/; do
  if [ -x "$_rb_dir/bin/rustc" ]; then RB_STABLE="${_rb_dir%/}"; break; fi
done
for _rb_dir in "$RB_ROOT"/toolchains/nightly-*/; do
  if [ -x "$_rb_dir/bin/rustc" ]; then RB_NIGHTLY="${_rb_dir%/}"; break; fi
done
unset _rb_dir

RB_MINGW="$RB_ROOT/mingw-i686-windows-gnu"
RB_VENDOR="$RB_ROOT/vendor"
RB_SYSROOT_LINUX_X64="$RB_ROOT/sysroots/linux-amd64-ubuntu18/root"
RB_SYSROOT_LINUX_ARM64="$RB_ROOT/sysroots/linux-arm64-ubuntu18/root"
RB_TOOLS="$RB_ROOT/tools"
RB_ZIG="$RB_TOOLS/zig/zig"
RB_X64_CROSS="$RB_TOOLS/x86_64-linux-gnu"
RB_SLINT="$RB_ROOT/slint"
RB_TEMPLATES="$RB_ROOT/templates"

# 禁网是硬性约束：依赖只能来自 vendor 快照。
export CARGO_NET_OFFLINE=true
# Slint 的 systemfonts 走 fontique -> yeslogic-fontconfig-sys。dlopen 模式让
# 编译期不需要 libfontconfig1-dev，运行期仍会加载容器的 libfontconfig.so.1。
export RUST_FONTCONFIG_DLOPEN=1

# cargo 缓存目录必须在可写位置：包本身可能只读挂载（CI 里就是这样）。
# 缓存与包目录分开，避免写进补充包；包被替换时缓存丢了也没关系。
rb_cargo_home() {
  if [ -n "${WUNDER_RUST_CARGO_HOME:-}" ]; then
    printf '%s' "$WUNDER_RUST_CARGO_HOME"
    return 0
  fi
  local base="${WUNDER_RUST_CACHE:-}"
  if [ -z "$base" ]; then
    if [ -n "${WUNDER_WORKSPACE_ROOT:-}" ] && [ -w "$WUNDER_WORKSPACE_ROOT" ]; then
      base="$WUNDER_WORKSPACE_ROOT/.cache/wunder-rust"
    elif [ -n "${HOME:-}" ] && [ -w "$HOME" ]; then
      base="$HOME/.cache/wunder-rust"
    else
      base="${TMPDIR:-/tmp}/wunder-rust"
    fi
  fi
  printf '%s' "$base/cargo-home"
}

# 每个构建都在 carg-home 写 vendor 配置；--config 同时显式传入，因为
# cargo >= 1.96 的配置主目录按 passwd 解析，可能忽略 CARGO_HOME。
rb_prepare_cargo_home() {
  local home
  home="$(rb_cargo_home)"
  mkdir -p "$home"
  cat > "$home/config.toml" <<EOF
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "$RB_VENDOR"
[net]
offline = true
EOF
  printf '%s' "$home"
}

# 传入 cargo 的显式源覆盖参数，调用方以 "${RB_CARGO_CONFIG[@]}" 展开。
rb_cargo_config_args() {
  printf '%s\n' \
    'source.crates-io.replace-with="vendored-sources"' \
    "source.vendored-sources.directory=\"$RB_VENDOR\""
}
