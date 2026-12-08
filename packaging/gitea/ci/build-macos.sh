#!/usr/bin/env bash
set -euo pipefail

# 在套件的任务容器里离线构建桌面版（wunder）的 macOS 产物：桌面 .app 归档与 CLI 归档。
# 宿主仍是 Linux（x86_64 或 aarch64），Mach-O 由套件预制的 osxcross 树交叉产出，
# 不需要 Mac 在环。预制方法见 packaging/gitea/prepare-macos-cross.sh。
ci_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$ci_dir/../../.." && pwd)"

case "${ARCH:?ARCH is required}" in
    macos-x64) mac_arch=x64 ;;
    macos-arm64) mac_arch=arm64 ;;
    *) echo 'Only macos-x64 and macos-arm64 are supported by this script.' >&2; exit 2 ;;
esac
host_arch="$(uname -m)"
case "$host_arch" in
    aarch64|arm64|x86_64) ;;
    *) echo 'A x86_64 or ARM64 Linux build worker is required.' >&2; exit 2 ;;
esac

export WUNDER_OFFLINE_ROOT="${WUNDER_OFFLINE_ROOT:-/opt/offline-sdk}"
cross_root="${WUNDER_MACOS_CROSS_ROOT:-$WUNDER_OFFLINE_ROOT/macos-cross}"
mkdir -p release-assets
find release-assets -maxdepth 1 -type f -delete

# 工作流要服务多种 worker 和多种套件：没预制 macOS 交叉环境时任务明确跳过，
# 让 Release 里缺 macOS 附件这件事在日志里有据可查，而不是构建到一半才报错。
if [[ ! -x "$cross_root/osxcross/target/bin/o64-clang" \
    || ! -x "$cross_root/osxcross/target/bin/oa64-clang" ]]; then
    echo "SKIP: 套件没有预制的 macOS 交叉环境（$cross_root）。"
    echo '      在准备机运行 packaging/gitea/prepare-macos-cross.sh 生成后重导套件。'
    exit 0
fi

# 只有工具链带 std 才算真的可用；否则让任务明确 SKIP，而不是构建到一半才报错。
case "$mac_arch" in
    x64) mac_triple=x86_64-apple-darwin ;;
    arm64) mac_triple=aarch64-apple-darwin ;;
esac
triple_ready=0
for toolchain in "$WUNDER_OFFLINE_ROOT"/rust/toolchains/*; do
    if [[ -d "$toolchain/lib/rustlib/$mac_triple/lib" ]]; then triple_ready=1; break; fi
done
if [[ "$triple_ready" == 0 ]]; then
    echo "SKIP: 套件 Rust 工具链都没有 $mac_triple 的 std，macOS 交叉构建不可用。"
    echo '      在准备机用 packaging/gitea/prepare-macos-cross.sh --install-rust-std 补齐后重导套件。'
    exit 0
fi

cache_key="$(printf '%s' "${CI_REPOSITORY:?CI_REPOSITORY is required}" | sha256sum | cut -c 1-32)"
cache="/ci-cache/$cache_key/$ARCH"
mkdir -p "$cache/desktop" "$cache/cli" "$cache/desktop-home" "$cache/cli-home" \
    "$cache/desktop-dist" "$cache/cli-dist"

# 只有分支头已经推进到别的提交（退出码 10）才让路；判据脚本自身出错照常构建。
supersede=0
python3 "$ci_dir/is-latest.py" || supersede=$?
if [[ "$supersede" -eq 10 ]]; then
    echo "SKIP: 本次运行已被更新的提交取代，不再构建产物。"
    exit 0
elif [[ "$supersede" -ne 0 ]]; then
    echo "WARN: is-latest.py 以退出码 $supersede 结束，判不出新旧，照常构建。"
fi

export WUNDER_MACOS_CROSS_ROOT="$cross_root"
export WUNDER_OFFLINE_ROOT
export WUNDER_BUILD_JOBS="${WUNDER_BUILD_JOBS:-4}"

# vendor 树落后于 Cargo.lock 时 cargo 会在解析阶段报 no matching package named ...；
# 先用同一棵树按三份锁文件点名缺口，避免编译到一半才失败。
bash "$ci_dir/vendor-check.sh"

# 裸二进制先落在缓存卷；Release 只要 pack-macos.sh 组好的两个归档。
export WUNDER_OUTPUT_DIR="$cache/desktop-dist"
export WUNDER_CLI_OUTPUT_DIR="$cache/cli-dist"
find "$WUNDER_OUTPUT_DIR" "$WUNDER_CLI_OUTPUT_DIR" -maxdepth 1 -type f -delete

CARGO_HOME="$cache/desktop-home" CARGO_TARGET_DIR="$cache/desktop" \
    bash "$repo_root/builders/build-macos-desktop.sh" -a "$mac_arch"
CARGO_HOME="$cache/cli-home" CARGO_TARGET_DIR="$cache/cli" \
    bash "$repo_root/builders/build-macos-cli.sh" -a "$mac_arch"

desktop="$(find "$WUNDER_OUTPUT_DIR" -maxdepth 1 -name "wunder-desktop-*-macos-$mac_arch" -print -quit)"
cli="$(find "$WUNDER_CLI_OUTPUT_DIR" -maxdepth 1 -name "wunder-cli-*-macos-$mac_arch" -print -quit)"
[[ -n "$desktop" && -n "$cli" ]] || {
    echo "桌面或 CLI 二进制缺失: desktop=$desktop cli=$cli" >&2
    exit 2
}

# 套件里预置了 macOS 补充包就一起塞进 .app；没有也能出包（.app 回落到系统 Chrome）。
supplement="${WUNDER_MACOS_SUPPLEMENT:-${WUNDER_OFFLINE_ROOT:-}/supplements/wunder-supplement-macos-arm64.tar.gz}"
[[ -f "$supplement" ]] || supplement=""
supplement_arg=""
[[ -n "$supplement" ]] && supplement_arg="--supplement $supplement"

# shellcheck disable=SC2086 # 空串必须消失，不能变成空参数
bash "$repo_root/builders/pack-macos.sh" -a "macos-$mac_arch" \
    --desktop "$desktop" --cli "$cli" $supplement_arg --output-dir release-assets

python3 "$ci_dir/verify.py" release-assets "$ARCH"
(cd release-assets; find . -maxdepth 1 -type f ! -name 'SHA256SUMS-*' -print0 | sort -z | xargs -0 sha256sum > "SHA256SUMS-$ARCH.txt")
printf '\nArtifacts ready for %s (host %s)\n' "$ARCH" "$host_arch"
