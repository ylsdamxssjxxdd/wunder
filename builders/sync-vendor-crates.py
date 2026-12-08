#!/usr/bin/env python3
"""把离线 SDK 的 Cargo vendor 树与仓库锁文件对齐。

离线构建用目录源（`directory = "<sdk>/cargo-vendor-slint"`）顶替 crates.io，而 Cargo
解析的是**完整锁文件闭包**，不是当前目标的编译闭包：只要锁文件里有任意一个 crate 不在
vendor 树里，不管构建哪个架构都会在解析阶段以
`no matching package named ... (location searched: directory source ...)` 失败。
锁文件更新后漏同步 vendor 树，desktop / cli / android 会一起红。

用法（在仓库根）：

    # 先修复，再按三份锁文件离线复验
    python3 builders/sync-vendor-crates.py --vendor /opt/offline-sdk/cargo-vendor-slint

    # 只验不改：CI 前置检查、发版前自检
    python3 builders/sync-vendor-crates.py --vendor /opt/offline-sdk/cargo-vendor-slint --verify-only

缺口优先从 `--source` 指定的现有 vendor 快照复制；快照也没有时，脚本按 --fetch 调用
`cargo vendor --locked --versioned-dirs` 生成临时快照，只把缺的那几个 `名字-版本`
目录复制过去（联网机上执行）。复制后逐个核对 `.cargo-checksum.json` 的文件哈希，
避免半份拷贝静默通过。vendor 树允许是锁文件并集的超集，多余目录不影响解析。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_WORKSPACES = (".", "crates/wunder-desktop/frontend", "crates/wunder-android")
REGISTRY_SOURCE = "registry+https://github.com/rust-lang/crates.io-index"
VENDORED_CONFIG = (
    'source.crates-io.replace-with="vendored-sources"',
)


def fail(message: str) -> None:
    print("错误: " + message, file=sys.stderr)
    raise SystemExit(2)


def parse_lock(lock: Path) -> set[tuple[str, str]]:
    """返回锁文件里所有来自 crates.io 的 (名字, 版本)。"""
    packages: set[tuple[str, str]] = set()
    for block in lock.read_text(encoding="utf-8").split("[[package]]")[1:]:
        name = re.search(r'^name = "(.*)"', block, re.M)
        version = re.search(r'^version = "(.*)"', block, re.M)
        source = re.search(r'^source = "(.*)"', block, re.M)
        if name and version and source and source.group(1).startswith(REGISTRY_SOURCE):
            packages.add((name.group(1), version.group(1)))
    return packages


def index_vendor(root: Path) -> dict[tuple[str, str], Path]:
    """把 vendor 目录映射成 (名字, 版本) -> 目录；同名不同版本的目录必须读 Cargo.toml。"""
    index: dict[tuple[str, str], Path] = {}
    for entry in root.iterdir():
        manifest = entry / "Cargo.toml"
        if not manifest.is_file():
            continue
        text = manifest.read_text(encoding="utf-8", errors="replace")
        section = re.search(r"^\[package\]\s*$(.*?)(?=^\[)", text, re.M | re.S)
        block = section.group(1) if section else text
        name = re.search(r'^name = "(.*)"', block, re.M)
        version = re.search(r'^version = "(.*)"', block, re.M)
        if name and version:
            index[(name.group(1), version.group(1))] = entry
    return index


def checksum_problems(crate_dir: Path) -> list[str]:
    """核对 .cargo-checksum.json 记录的文件哈希，返回前几条不一致。"""
    record = crate_dir / ".cargo-checksum.json"
    if not record.is_file():
        return [f"{crate_dir.name}: 缺少 .cargo-checksum.json"]
    try:
        files = json.loads(record.read_text(encoding="utf-8")).get("files", {})
    except ValueError as error:
        return [f"{crate_dir.name}: .cargo-checksum.json 无法解析 ({error})"]
    problems: list[str] = []
    for relative, expected in files.items():
        target = crate_dir / relative
        if not target.is_file():
            problems.append(f"{crate_dir.name}/{relative}: 文件缺失")
        else:
            digest = hashlib.sha256(target.read_bytes()).hexdigest()
            if digest != expected:
                problems.append(f"{crate_dir.name}/{relative}: 哈希不一致")
        if len(problems) >= 3:
            break
    return problems


def copy_crate(source: Path, destination: Path, name: str, version: str) -> None:
    target = destination / source.name
    if target.exists():
        shutil.rmtree(target)
    shutil.copytree(source, target, symlinks=True)
    problems = checksum_problems(target)
    if problems:
        fail(f"{name} {version} 复制后校验失败：" + "；".join(problems))
    print(f"  补入 {name} {version} -> {target.name}")


def vendor_snapshot(workspace: Path, destination: Path) -> dict[tuple[str, str], Path]:
    """联网生成一份临时快照；只在现有快照缺少所需 crate 时调用。"""
    destination.mkdir(parents=True, exist_ok=True)
    print(f"  生成临时 vendor 快照: {workspace} -> {destination}", flush=True)
    result = subprocess.run(
        ["cargo", "vendor", "--locked", "--versioned-dirs", str(destination)],
        cwd=str(workspace), capture_output=True, text=True,
        env={**os.environ, "CARGO_NET_OFFLINE": "false"},
    )
    if result.returncode != 0:
        tail = (result.stderr or result.stdout).strip().splitlines()[-8:]
        fail("cargo vendor 失败（离线机请改用 --source 指定已有快照）:\n  " + "\n  ".join(tail))
    return index_vendor(destination)


def verify_resolution(workspace: Path, vendor: Path) -> str:
    """用目录源离线解析锁文件；返回空串表示通过。"""
    command = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"]
    for config in VENDORED_CONFIG:
        command += ["--config", config]
    command += ["--config", f'source.vendored-sources.directory="{vendor}"']
    try:
        result = subprocess.run(
            command, cwd=str(workspace), capture_output=True, text=True,
            env={**os.environ, "CARGO_NET_OFFLINE": "true"},
        )
    except FileNotFoundError:
        return "找不到 cargo：把 SDK 的 rust/toolchains/<toolchain>/bin 放进 PATH 再复验"
    if result.returncode == 0:
        return ""
    lines = [line for line in (result.stderr or result.stdout).strip().splitlines() if line.strip()]
    return "\n".join(lines[:10])


def main() -> int:
    parser = argparse.ArgumentParser(
        description="按仓库里的 Cargo.lock 补齐离线 Cargo vendor 树并复验离线解析。")
    parser.add_argument("--vendor", type=Path, required=True,
                        help="待修复/复验的 vendor 目录，例如 <SDK>/cargo-vendor-slint")
    parser.add_argument("--workspace", action="append", default=None, metavar="DIR",
                        help=f"含 Cargo.lock 的工作区（相对仓库根），可重复；默认 {', '.join(DEFAULT_WORKSPACES)}")
    parser.add_argument("--source", action="append", default=[], type=Path, metavar="DIR",
                        help="已有的 vendor 快照，缺口先从这里复制；可重复")
    parser.add_argument("--verify-only", action="store_true", help="只按锁文件复验，不修改 vendor 树")
    parser.add_argument("--no-fetch", action="store_true",
                        help="缺口在 --source 里找不到时直接失败，不联网生成快照")
    arguments = parser.parse_args()

    vendor = arguments.vendor.resolve()
    if not vendor.is_dir():
        fail(f"vendor 目录不存在: {vendor}")
    workspaces = [REPO_ROOT / relative for relative in (arguments.workspace or DEFAULT_WORKSPACES)]
    targets = []
    for workspace in workspaces:
        lock = workspace / "Cargo.lock"
        if not lock.is_file():
            print(f"跳过（无锁文件）: {workspace}")
            continue
        targets.append((workspace, parse_lock(lock)))
    if not targets:
        fail("没有找到任何 Cargo.lock")

    if arguments.verify_only:
        return verify_only(vendor, targets)

    index = index_vendor(vendor)
    snapshots: dict[Path, dict[tuple[str, str], Path]] = {}
    for source in arguments.source:
        if not source.is_dir():
            fail(f"--source 目录不存在: {source}")
        snapshots[source.resolve()] = index_vendor(source)

    copied = 0
    with tempfile.TemporaryDirectory(prefix="wunder-vendor-") as temporary:
        for workspace, locked in targets:
            missing = sorted(package for package in locked if package not in index)
            if not missing:
                print(f"已对齐: {workspace}")
                continue
            print(f"{workspace}: 缺 {len(missing)} 个锁定 crate")
            fetched: dict[tuple[str, str], Path] | None = None
            for name, version in missing:
                origin = next((snapshot[(name, version)] for snapshot in snapshots.values()
                               if (name, version) in snapshot), None)
                if origin is None and not arguments.no_fetch:
                    if fetched is None:
                        fetched = vendor_snapshot(workspace, Path(temporary) / workspace.name)
                        snapshots[Path(temporary) / workspace.name] = fetched
                    origin = fetched.get((name, version))
                if origin is None:
                    fail(f"{name} {version} 在 --source 快照与 cargo vendor 结果里都找不到")
                copy_crate(origin, vendor, name, version)
                copied += 1
                index[(name, version)] = vendor / origin.name

    print(f"vendor 补齐完成: {copied} 个 crate -> {vendor}")
    return verify_only(vendor, targets)


def verify_only(vendor: Path, targets: list[tuple[Path, set[tuple[str, str]]]]) -> int:
    index = index_vendor(vendor)
    failed = False
    for workspace, locked in targets:
        missing = sorted(package for package in locked if package not in index)
        if missing:
            failed = True
            print(f"FAIL {workspace}: vendor 缺 {len(missing)} 个锁定 crate: "
                  + ", ".join(f"{name} {version}" for name, version in missing[:10]))
            continue
        problem = verify_resolution(workspace, vendor)
        if problem:
            failed = True
            print(f"FAIL {workspace}: 离线解析失败\n{problem}")
        else:
            print(f"OK   {workspace}: 锁文件离线解析通过")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
