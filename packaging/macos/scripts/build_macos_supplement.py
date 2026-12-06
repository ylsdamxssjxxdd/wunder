#!/usr/bin/env python3
"""Assemble the macOS arm64 supplement archive.

The desktop bundle ships no browser or ripgrep of its own: the supplement
carries them under `opt/`, the layout `wunder-core` already probes. This script
runs on macOS runners and on Linux workers alike (it only downloads, unpacks
and inspects Mach-O headers), so CI can build the pack without an Apple host.

Output: wunder-supplement-macos-arm64.tar.gz, extracted by `build.sh pack-macos
--supplement` into wunder-desktop.app/Contents/Resources.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import shutil
import stat
import struct
import sys
import tarfile
import urllib.request
import zipfile

MANIFEST = pathlib.Path(__file__).with_name("macos-supplement-manifest.json")
CPU_TYPE_ARM64 = 0x0100000C
MACHO_MAGICS_64 = {b"\xcf\xfa\xed\xfe", b"\xfe\xed\xfa\xcf"}


def log(message: str) -> None:
    print(f"[wunder-macos-supplement] {message}", flush=True)


def fail(message: str) -> "NoReturn":
    raise SystemExit(f"[wunder-macos-supplement] {message}")


def sha256_of(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def download(url: str, target: pathlib.Path, expected: str) -> pathlib.Path:
    """Reuse a verified cache entry; only fetch when the digest does not match."""
    if target.is_file() and sha256_of(target) == expected:
        log(f"cache hit: {target.name}")
        return target
    target.parent.mkdir(parents=True, exist_ok=True)
    log(f"download: {url}")
    partial = target.with_suffix(target.suffix + ".part")
    with urllib.request.urlopen(url, timeout=120) as response, partial.open("wb") as handle:
        shutil.copyfileobj(response, handle, 1 << 20)
    actual = sha256_of(partial)
    if actual != expected:
        partial.unlink(missing_ok=True)
        fail(f"sha256 mismatch for {target.name}: {actual} != {expected}")
    partial.replace(target)
    return target


def check_macho(path: pathlib.Path, label: str) -> None:
    with path.open("rb") as handle:
        header = handle.read(8)
    if len(header) < 8 or header[:4] not in MACHO_MAGICS_64:
        fail(f"{label} is not a 64-bit Mach-O file: {path}")
    # 小端 64 位 Mach-O：magic 之后紧跟 cputype。
    cputype = struct.unpack("<I", header[4:8])[0]
    if cputype != CPU_TYPE_ARM64:
        fail(f"{label} is not arm64 (cputype=0x{cputype:08x}): {path}")


def extract_rg(manifest: dict, downloads: pathlib.Path, stage: pathlib.Path) -> pathlib.Path:
    entry = manifest["rg"]["archive"]
    archive = download(entry["url"], downloads / entry["fileName"], entry["sha256"])
    staged = stage / entry["stagePath"]
    staged.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "r:gz") as tar:
        member_name = entry["memberPrefix"] + entry["member"]
        member = tar.getmember(member_name)
        source = tar.extractfile(member)
        if source is None:
            fail(f"ripgrep archive member is not a file: {member_name}")
        with staged.open("wb") as handle:
            shutil.copyfileobj(source, handle)
    staged.chmod(0o755)
    return staged


def extract_browser(manifest: dict, downloads: pathlib.Path, stage: pathlib.Path) -> pathlib.Path:
    entry = manifest["browser"]["archive"]
    archive = download(entry["url"], downloads / entry["fileName"], entry["sha256"])
    staged = stage / entry["stageDir"]
    if staged.exists():
        shutil.rmtree(staged)
    staged.mkdir(parents=True)
    with zipfile.ZipFile(archive) as bundle:
        for info in bundle.infolist():
            # Playwright 的 zip 里带符号链接与可执行位；extractall 会丢掉权限，
            # 这里手动还原，否则 .app 一启动就被系统拒绝。
            target = staged / info.filename
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            mode = info.external_attr >> 16
            if stat.S_ISLNK(mode):
                target.symlink_to(bundle.read(info).decode())
                continue
            with bundle.open(info) as source, target.open("wb") as handle:
                shutil.copyfileobj(source, handle)
            target.chmod(0o755 if mode & 0o111 else 0o644)
    return stage / entry["stageDir"] / manifest["browser"]["executable"]


def write_manifest(manifest: dict, stage: pathlib.Path) -> pathlib.Path:
    payload = {
        "package": manifest["packageName"],
        "platform": manifest["platform"],
        "rg": {"version": manifest["rg"]["version"], "path": manifest["rg"]["archive"]["stagePath"]},
        "browser": {
            "name": manifest["browser"]["name"],
            "revision": manifest["browser"]["revision"],
            "version": manifest["browser"]["version"],
            "path": f'{manifest["browser"]["archive"]["stageDir"]}/{manifest["browser"]["executable"]}',
        },
    }
    target = stage / manifest["install"]["manifestName"]
    target.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    return target


def build_archive(stage: pathlib.Path, output: pathlib.Path) -> None:
    # 归档成员顺序与时间戳固定，同一输入在 Linux 与 macOS 上产出同样的字节。
    members: list[pathlib.Path] = sorted(path for path in stage.rglob("*"))
    output.parent.mkdir(parents=True, exist_ok=True)

    def normalize(info: tarfile.TarInfo) -> tarfile.TarInfo:
        info.uid = info.gid = 0
        info.uname = info.gname = "root"
        info.mtime = 1_700_000_000
        # 符号链接由 tarfile 自己写入, 这里只收紧普通文件的权限位。
        if info.isreg():
            info.mode = 0o755 if info.mode & 0o111 else 0o644
        return info

    with tarfile.open(output, "w:gz") as tar:
        for path in members:
            arcname = path.relative_to(stage).as_posix()
            tar.add(path, arcname=arcname, recursive=False, filter=normalize)


def main() -> int:
    parser = argparse.ArgumentParser(description="Build the macOS arm64 supplement archive")
    parser.add_argument("--output-dir", default="target/supplement/dist")
    parser.add_argument("--downloads-dir", default="target/supplement/downloads")
    parser.add_argument("--arch", default="arm64", choices=["arm64"], help="macOS supplement is arm64 only")
    args = parser.parse_args()

    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    output_dir = pathlib.Path(args.output_dir).resolve()
    downloads = pathlib.Path(args.downloads_dir).resolve()
    stage = output_dir.parent / "stage"
    if stage.exists():
        shutil.rmtree(stage)
    stage.mkdir(parents=True)

    rg = extract_rg(manifest, downloads, stage)
    check_macho(rg, "ripgrep")
    browser = extract_browser(manifest, downloads, stage)
    check_macho(browser, "Chromium")
    write_manifest(manifest, stage)

    archive = output_dir / f'wunder-supplement-{manifest["platform"]}.tar.gz'
    build_archive(stage, archive)
    size_mb = archive.stat().st_size / (1 << 20)
    log(f"produced: {archive} ({size_mb:.1f} MiB)")
    log(f"sha256: {sha256_of(archive)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
