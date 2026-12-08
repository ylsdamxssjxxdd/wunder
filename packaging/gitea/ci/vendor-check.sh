#!/usr/bin/env bash
set -euo pipefail

# 按仓库里的三份 Cargo.lock 复验离线 Cargo vendor 树，缺 crate 时点名并退出 2。
# Cargo 解析的是完整锁文件闭包：只要锁文件里有一个 crate 不在 vendor 树里，
# 不管构建哪个架构，desktop / cli / android / macOS 都会在解析阶段以
# `no matching package named ... (location searched: directory source ...)` 失败。
# 放在构建之前跑，把「SDK 快照落后于 Cargo.lock」变成一句有名字的诊断。
ci_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
repo_root="$(cd -- "$ci_dir/../../.." && pwd -P)"
offline_root="${WUNDER_OFFLINE_ROOT:-/opt/offline-sdk}"
vendor="${WUNDER_CARGO_VENDOR:-$offline_root/cargo-vendor-slint}"

[[ -d "$vendor" ]] || { echo "离线 Cargo vendor 树缺失: $vendor" >&2; exit 2; }

# 容器里的 cargo 来自 SDK 工具链，不依赖宿主 PATH；复验用的 CARGO_HOME 单独给一个
# 可写目录，避免污染任务里真正的 cargo home。
cargo_bin=""
for candidate in "$offline_root"/rust/toolchains/*/bin/cargo; do
    if [[ -x "$candidate" ]]; then
        cargo_bin="$candidate"
        break
    fi
done
[[ -n "$cargo_bin" ]] || { echo "SDK 里找不到 cargo，无法复验 vendor 树: $offline_root/rust/toolchains" >&2; exit 2; }
check_home="${WUNDER_VENDOR_CHECK_HOME:-${TMPDIR:-/tmp}/wunder-vendor-check}"
mkdir -p "$check_home"

status=0
# 容器默认是 C locale：让脚本输出保持 UTF-8，日志里的中文诊断才不会乱码或被 ascii 编码打断。
PYTHONIOENCODING=utf-8 PATH="$(dirname -- "$cargo_bin"):$PATH" CARGO_HOME="$check_home" \
    python3 "$repo_root/builders/sync-vendor-crates.py" --vendor "$vendor" --verify-only || status=$?
if [[ "$status" -eq 0 ]]; then
    exit 0
fi
if [[ "$status" -eq 1 ]]; then
    echo '离线 SDK 的 cargo-vendor-slint 与仓库 Cargo.lock 不一致：' >&2
    echo '  在联网机执行 builders/sync-vendor-crates.py 补齐 vendor 树，重打 offline-sdk.tar.gz，再重新部署套件。' >&2
else
    echo "vendor 校验脚本自身以退出码 $status 结束（1 才表示缺 crate），先修脚本/环境再看 vendor。" >&2
fi
exit 2
