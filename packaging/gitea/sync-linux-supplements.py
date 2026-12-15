#!/usr/bin/env python3
"""Validate and synchronize the prebuilt Linux supplement packs.

Inputs are the two published-name archives
(wunder-supplement-linux-{amd64,arm64}.tar.gz).  Before anything is touched,
each archive is checked for metadata/architecture/python version, required
runtime components and dependency pins, and checksum consistency.  The default
mode is a read-only dry run; --apply updates the target offline cache with a
staged transaction that rolls back all files on failure.

This script also provides --verify-pack, used by ci/build.sh at the real
consumption point so an offline suite with an old Python supplement is rejected
before it is packaged into the .run installer.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import posixpath
import re
import shutil
import struct
import sys
import tarfile
import tempfile

ARCHES = ("amd64", "arm64")
ELF_MACHINES = {"amd64": 62, "arm64": 183}
PACK_NAMES = {
    "amd64": "wunder-supplement-linux-amd64.tar.gz",
    "arm64": "wunder-supplement-linux-arm64.tar.gz",
}
METADATA_NAME = "wunder-linux-supplement.json"
SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
DEFAULT_MANIFEST = REPO_ROOT / "packaging/linux/scripts/linux-supplement-manifest.json"
CHUNK = 4 * 1024 * 1024


class SyncError(Exception):
    pass


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        while True:
            chunk = stream.read(CHUNK)
            if not chunk:
                break
            digest.update(chunk)
    return digest.hexdigest()


def normalize_package_name(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def parse_pin(text):
    match = re.match(r"^([A-Za-z0-9][A-Za-z0-9._-]*)(?:\[[^\]]*\])?\s*==\s*([^\s;]+)", text)
    if match:
        return normalize_package_name(match.group(1)), match.group(2)
    match = re.match(r"^([A-Za-z0-9][A-Za-z0-9._-]*)", text)
    if match:
        return normalize_package_name(match.group(1)), None
    return None


def read_requirements(path):
    pins = []
    for raw in Path(path).read_text(encoding="utf-8-sig").splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line or line.startswith("-"):
            continue
        parsed = parse_pin(line)
        if parsed:
            pins.append(parsed)
    if not pins:
        raise SyncError("requirements file has no pinned packages: " + str(path))
    return pins


def read_manifest(path, repo_root):
    manifest_path = Path(path).resolve()
    try:
        payload = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as error:
        raise SyncError("cannot read supplement manifest %s: %s" % (manifest_path, error))
    try:
        version = str(payload["python"]["version"]).strip()
        requirements_rel = str(payload["python"]["requirementsPath"]).strip()
    except (KeyError, TypeError):
        raise SyncError("supplement manifest is missing python.version/requirementsPath")
    if not version:
        raise SyncError("supplement manifest has an empty python.version")
    requirements = Path(requirements_rel)
    if not requirements.is_absolute():
        roots = [Path(repo_root).resolve(), manifest_path.parents[3]]
        requirements = next((root / requirements_rel for root in roots
                             if (root / requirements_rel).is_file()),
                            roots[0] / requirements_rel)
    package_name = str(payload.get("packageName", "wunder-supplement"))
    browser_install = bool(payload.get("browser", {}).get("install", False))
    layout = payload.get("layout", {})
    if not isinstance(layout, dict):
        layout = {}
    return {
        "path": manifest_path,
        "packageName": package_name,
        "pythonVersion": version,
        "requirementsPath": requirements,
        "requirements": read_requirements(requirements),
        "browserInstall": browser_install,
        "layout": layout,
    }


def parse_checksum_sidecar(sidecar, archive):
    try:
        tokens = Path(sidecar).read_text(encoding="utf-8-sig").split()
    except OSError as error:
        raise SyncError("cannot read checksum sidecar %s: %s" % (sidecar, error))
    if not tokens or not re.fullmatch(r"[0-9a-fA-F]{64}", tokens[0]):
        raise SyncError("invalid checksum sidecar: " + str(sidecar))
    if len(tokens) > 1:
        listed = tokens[1].lstrip("*")
        if Path(listed).name != Path(archive).name:
            raise SyncError("checksum sidecar names %s, expected %s" %
                            (Path(listed).name, Path(archive).name))
    return tokens[0].lower()


def normalize_member(name):
    value = name.replace("\\", "/")
    while value.startswith("./"):
        value = value[2:]
    value = value.lstrip("/")
    if value in ("", ".", "/"):
        return ""
    parts = [part for part in value.split("/") if part not in ("", ".")]
    if not parts or ".." in parts:
        raise SyncError("supplement archive contains an unsafe path: " + name)
    return "/".join(parts)


def resolve_member(name, members, links):
    current = normalize_member(name)
    seen = set()
    while current in links:
        if current in seen:
            return None
        seen.add(current)
        kind, target = links[current]
        if kind == "sym":
            if target.startswith("/"):
                return None
            current = normalize_member(posixpath.normpath(
                posixpath.join(posixpath.dirname(current), target)))
        else:
            current = normalize_member(target)
    if members.get(current) != "file":
        return None
    return current


def check_elf_header(header, expected_machine, label):
    if len(header) < 20 or header[:4] != b"\x7fELF":
        return "not an ELF payload: " + label
    if header[5] != 1:
        return "ELF payload is not little-endian: " + label
    machine = struct.unpack("<H", header[18:20])[0]
    if machine != expected_machine:
        return "ELF architecture mismatch for %s (machine %d, expected %d)" % (
            label, machine, expected_machine)
    return None


def inspect_archive(path, arch, manifest):
    expected_version = manifest["pythonVersion"]
    expected_machine = ELF_MACHINES[arch]
    layout = manifest["layout"]
    python_root = layout.get("pythonRoot", "opt/python").strip("/")
    git_root = layout.get("gitRoot", "opt/git").strip("/")
    rg_root = layout.get("rgRoot", "opt/rg").strip("/")
    ffmpeg_root = layout.get("ffmpegRoot", "opt/ffmpeg").strip("/")
    sevenzip_root = layout.get("sevenZipRoot", "opt/7zip").strip("/")
    browser_root = layout.get("browserRoot", "opt/browser").strip("/")

    members = {}
    links = {}
    elf_headers = {}
    metadata = None
    metadata_error = None
    try:
        with tarfile.open(str(path), "r|gz") as archive:
            for member in archive:
                name = normalize_member(member.name)
                if not name:
                    continue
                if member.isdir():
                    members[name] = "dir"
                elif member.issym():
                    members[name] = "sym"
                    links[name] = ("sym", member.linkname)
                elif member.islnk():
                    members[name] = "lnk"
                    links[name] = ("lnk", normalize_member(member.linkname))
                elif member.isfile():
                    members[name] = "file"
                    need_header = (
                        name == METADATA_NAME or
                        (name.startswith(python_root + "/bin/python3")) or
                        name in (git_root + "/bin/git", rg_root + "/bin/rg",
                                 ffmpeg_root + "/bin/ffmpeg",
                                 sevenzip_root + "/bin/7zz") or
                        (name.startswith(browser_root + "/") and
                         posixpath.basename(name) in ("chrome", "chromium"))
                    )
                    if need_header:
                        extracted = archive.extractfile(member)
                        data = extracted.read() if extracted is not None else b""
                        if name == METADATA_NAME:
                            try:
                                metadata = json.loads(data.decode("utf-8-sig"))
                            except (UnicodeDecodeError, ValueError) as error:
                                metadata_error = "invalid %s: %s" % (METADATA_NAME, error)
                        else:
                            elf_headers[name] = data[:20]
    except (tarfile.TarError, OSError) as error:
        raise SyncError("cannot read supplement archive %s: %s" % (path, error))

    if metadata_error:
        raise SyncError(metadata_error)
    if not isinstance(metadata, dict):
        raise SyncError("supplement archive has no valid %s: %s" % (METADATA_NAME, path))

    if metadata.get("packageName") != manifest["packageName"]:
        raise SyncError("supplement packageName mismatch: metadata %r, manifest %r" %
                        (metadata.get("packageName"), manifest["packageName"]))
    if metadata.get("arch") != arch:
        raise SyncError("supplement platform/arch mismatch: metadata %r, expected %r" %
                        (metadata.get("arch"), arch))
    python = metadata.get("python")
    if not isinstance(python, dict):
        raise SyncError("supplement metadata is missing python section")
    actual_version = str(python.get("version", "")).strip()
    if actual_version != expected_version:
        raise SyncError(
            "python version mismatch in supplement pack: metadata has %s, manifest expects %s "
            "(old or stale offline pack)" % (actual_version or "<empty>", expected_version))

    packages_meta = python.get("packages")
    if not isinstance(packages_meta, list):
        raise SyncError("supplement metadata is missing python.packages")
    packages = {}
    for entry in packages_meta:
        if not isinstance(entry, str):
            raise SyncError("supplement metadata has a non-string python package entry")
        parsed = parse_pin(entry.strip())
        if not parsed or parsed[1] is None:
            raise SyncError("supplement metadata has an unpinned python package: " + entry)
        packages[parsed[0]] = parsed[1]
    missing = []
    mismatched = []
    for name, expected in manifest["requirements"]:
        if name not in packages:
            missing.append(name)
        elif expected is not None and packages[name] != expected:
            mismatched.append("%s (metadata %s, manifest %s)" % (name, packages[name], expected))
    if missing:
        raise SyncError("supplement is missing required python dependencies: " + ", ".join(missing))
    if mismatched:
        raise SyncError("supplement python dependency versions differ from requirements: " +
                        ", ".join(mismatched))

    required = [
        (python_root + "/bin/python3", "Python runtime"),
        (git_root + "/bin/git", "git"),
        (rg_root + "/bin/rg", "ripgrep"),
        (ffmpeg_root + "/bin/ffmpeg", "ffmpeg"),
        (sevenzip_root + "/bin/7zz", "7-Zip"),
    ]
    browser = metadata.get("browser") if isinstance(metadata.get("browser"), dict) else {}
    browser_executable = browser.get("executable")
    if manifest["browserInstall"]:
        if not browser.get("bundled") or not isinstance(browser_executable, str) or not browser_executable:
            raise SyncError("supplement metadata says the offline browser is missing")
        browser_executable = normalize_member(browser_executable)
        if not browser_executable.startswith(browser_root + "/"):
            raise SyncError("supplement browser executable is outside %s/: %s" %
                            (browser_root, browser_executable))
        required.append((browser_executable, "offline browser"))

    errors = []
    for name, label in required:
        resolved = resolve_member(name, members, links)
        if resolved is None:
            errors.append("missing required component %s (%s)" % (name, label))
            continue
        header = elf_headers.get(resolved)
        if header is not None:
            problem = check_elf_header(header, expected_machine, resolved)
            if problem:
                errors.append(problem)
    if errors:
        raise SyncError("supplement archive structure check failed: " + "; ".join(errors))

    return {
        "metadata": metadata,
        "pythonVersion": actual_version,
        "packageCount": len(packages),
    }


def validate_pack(path, arch, manifest, require_sidecar=False):
    archive = Path(path).expanduser().resolve()
    if not archive.is_file():
        raise SyncError("supplement archive is missing: " + str(archive))
    if archive.name != PACK_NAMES[arch]:
        raise SyncError("supplement archive must keep its published name %s, got %s" %
                        (PACK_NAMES[arch], archive.name))
    digest = sha256_file(archive)
    sidecar = Path(str(archive) + ".sha256")
    if sidecar.is_file():
        expected = parse_checksum_sidecar(sidecar, archive)
        if expected != digest:
            raise SyncError("checksum mismatch for %s: sidecar %s, actual %s" %
                            (archive.name, expected, digest))
    elif require_sidecar:
        raise SyncError("checksum sidecar is missing beside %s: %s" % (archive.name, sidecar))
    info = inspect_archive(archive, arch, manifest)
    info.update({
        "path": archive,
        "arch": arch,
        "sha256": digest,
        "size": archive.stat().st_size,
        "sidecar": sidecar,
        "sidecarPresent": sidecar.is_file(),
    })
    return info


def resolve_sdk_bases(raw_path):
    root = Path(raw_path).expanduser().resolve()
    if not root.is_dir():
        raise SyncError("SDK root does not exist: " + str(root))
    if root.name == "supplement-prebuilt":
        return [root]
    if (root / "supplement-prebuilt").is_dir() or root.name == "offline":
        return [root / "supplement-prebuilt"]
    if (root / "offline").is_dir():
        return [root / "offline" / "supplement-prebuilt"]
    bases = []
    for profile in ("kylin-arm", "kylin-x86"):
        offline = root / profile / "offline"
        if offline.is_dir():
            bases.append(offline / "supplement-prebuilt")
    if not bases:
        raise SyncError("cannot find supplement-prebuilt under SDK root: " + str(root))
    return bases


def resolve_gitea_targets(raw_path):
    root = Path(raw_path).expanduser().resolve()
    if not root.is_dir():
        raise SyncError("Gitea offline path does not exist: " + str(root))
    nested_bases = []
    if (root / "rust-builder" / "offline").is_dir():
        nested_bases.append(root / "rust-builder" / "offline" / "supplement-prebuilt")
    elif (root / "offline").is_dir():
        nested_bases.append(root / "offline" / "supplement-prebuilt")
    elif root.name == "offline":
        nested_bases.append(root / "supplement-prebuilt")
    elif (root / "supplement-prebuilt").is_dir():
        nested_bases.append(root / "supplement-prebuilt")
    elif root.name == "supplement-prebuilt":
        nested_bases.append(root)
    elif (root / "amd64").is_dir() and (root / "arm64").is_dir():
        nested_bases.append(root)
    if nested_bases:
        return [("nested", base) for base in nested_bases]
    if any((root / PACK_NAMES[arch]).is_file() for arch in ARCHES):
        return [("flat", root)]
    if (root / "rust-builder" / "supplement-prebuilt.tar.gz").is_file():
        raise SyncError("Gitea path contains only supplement-prebuilt.tar.gz; pass the extracted "
                        "rust-builder/offline directory or re-export the suite: " + str(root))
    raise SyncError("cannot recognize the Gitea offline supplement layout: " + str(root))


def collect_targets(sdk_roots, gitea_paths):
    targets = []
    seen = set()

    def add(arch, destination, label):
        key = str(destination)
        if key in seen:
            return
        seen.add(key)
        targets.append({
            "arch": arch,
            "path": destination,
            "sidecar": Path(str(destination) + ".sha256"),
            "label": label,
        })

    for raw in sdk_roots:
        for base in resolve_sdk_bases(raw):
            for arch in ARCHES:
                add(arch, base / arch / PACK_NAMES[arch], str(base / arch))
    for raw in gitea_paths:
        for kind, base in resolve_gitea_targets(raw):
            for arch in ARCHES:
                destination = (base / arch / PACK_NAMES[arch]) if kind == "nested" else (base / PACK_NAMES[arch])
                add(arch, destination, str(destination.parent))
    return targets


def plan_targets(sources, targets):
    plan = []
    for target in targets:
        archive = target["path"]
        sidecar = target["sidecar"]
        source = sources[target["arch"]]
        for path in (archive, sidecar):
            if path.exists() and path.is_dir():
                raise SyncError("target path is a directory: " + str(path))
        desired_sidecar = "%s  %s\n" % (source["sha256"], PACK_NAMES[target["arch"]])
        existing_sha = None
        if archive.is_file():
            existing_sha = sha256_file(archive)
        need_archive = existing_sha != source["sha256"]
        existing_sidecar = None
        if sidecar.is_file():
            try:
                existing_sidecar = sidecar.read_text(encoding="utf-8")
            except OSError as error:
                raise SyncError("cannot read target checksum %s: %s" % (sidecar, error))
        need_sidecar = existing_sidecar != desired_sidecar
        if existing_sidecar is not None and existing_sidecar != desired_sidecar:
            # A mismatched sidecar is exactly what CI rejects; it is replaced with the archive.
            pass
        plan.append({
            "arch": target["arch"],
            "target": target,
            "source": source,
            "needArchive": need_archive,
            "needSidecar": need_sidecar,
            "desiredSidecar": desired_sidecar,
        })
    return plan


def _make_stage_path(parent, name, index):
    return parent / (".sync-%s-%d-%d.tmp" % (name, os.getpid(), index))


def _make_backup_path(parent, name, index):
    candidate = parent / (".sync-%s-%d-%d.bak" % (name, os.getpid(), index))
    suffix = 0
    while candidate.exists():
        suffix += 1
        candidate = parent / (".sync-%s-%d-%d-%d.bak" % (name, os.getpid(), index, suffix))
    return candidate


def apply_plan(plan):
    records = []
    index = 0
    try:
        # Stage every changed file first; no destination is touched until all
        # copies have been verified.
        for item in plan:
            source = item["source"]
            target = item["target"]
            if item["needArchive"]:
                destination = target["path"]
                destination.parent.mkdir(parents=True, exist_ok=True)
                stage = _make_stage_path(destination.parent, destination.name, index)
                index += 1
                record = {
                    "destination": destination,
                    "stage": stage,
                    "backup": None,
                    "movedOld": False,
                    "installed": False,
                }
                records.append(record)
                shutil.copyfile(str(source["path"]), str(stage))
                staged_digest = sha256_file(stage)
                if staged_digest != source["sha256"]:
                    raise SyncError("staged copy checksum mismatch for " + str(destination))
            if item["needSidecar"]:
                destination = target["sidecar"]
                destination.parent.mkdir(parents=True, exist_ok=True)
                stage = _make_stage_path(destination.parent, destination.name, index)
                index += 1
                record = {
                    "destination": destination,
                    "stage": stage,
                    "backup": None,
                    "movedOld": False,
                    "installed": False,
                }
                records.append(record)
                with stage.open("wb") as stream:
                    stream.write(item["desiredSidecar"].encode("utf-8"))
                    stream.flush()
                    os.fsync(stream.fileno())
    except Exception:
        for record in records:
            try:
                if record["stage"] is not None and record["stage"].exists():
                    record["stage"].unlink()
            except OSError:
                pass
        raise

    try:
        for record in records:
            destination = record["destination"]
            if destination.exists() or destination.is_symlink():
                backup = _make_backup_path(destination.parent, destination.name, index)
                index += 1
                os.replace(str(destination), str(backup))
                record["backup"] = backup
                record["movedOld"] = True
            os.replace(str(record["stage"]), str(destination))
            record["stage"] = None
            record["installed"] = True
    except Exception as error:
        rollback_errors = []
        for record in reversed(records):
            try:
                destination = record["destination"]
                if record["installed"] and destination.exists():
                    destination.unlink()
                if record["movedOld"] and record["backup"] is not None and record["backup"].exists():
                    os.replace(str(record["backup"]), str(destination))
                if record["stage"] is not None and record["stage"].exists():
                    record["stage"].unlink()
            except OSError as rollback_error:
                rollback_errors.append("%s: %s" % (record["destination"], rollback_error))
        detail = "apply failed (%s); rolled back previous files" % error
        if rollback_errors:
            detail += "; rollback errors: " + "; ".join(rollback_errors)
        raise SyncError(detail)
    else:
        for record in records:
            backup = record["backup"]
            if backup is not None and backup.exists():
                try:
                    backup.unlink()
                except OSError:
                    pass


def run_sync(args, manifest):
    if args.source_dir is not None:
        if args.amd64 is not None or args.arm64 is not None:
            raise SyncError("use either --source-dir or --amd64/--arm64, not both")
        source_dir = Path(args.source_dir).expanduser().resolve()
        if not source_dir.is_dir():
            raise SyncError("source directory does not exist: " + str(source_dir))
        inputs = {arch: source_dir / PACK_NAMES[arch] for arch in ARCHES}
    else:
        if args.amd64 is None or args.arm64 is None:
            raise SyncError("provide --source-dir DIR or both --amd64 and --arm64 archives")
        inputs = {"amd64": Path(args.amd64), "arm64": Path(args.arm64)}
    if not args.sdk_root and not args.gitea_offline:
        raise SyncError("at least one --sdk-root or --gitea-offline target is required")

    sources = {}
    for arch in ARCHES:
        info = validate_pack(inputs[arch], arch, manifest, require_sidecar=False)
        sources[arch] = info
        print("PASS source %s: %s (python %s, %d packages, sha256 %s%s)" % (
            arch, info["path"].name, info["pythonVersion"], info["packageCount"],
            info["sha256"], "" if info["sidecarPresent"] else ", no source .sha256 sidecar"))

    targets = collect_targets(args.sdk_root, args.gitea_offline)
    plan = plan_targets(sources, targets)
    changed = False
    for item in plan:
        target = item["target"]
        if item["needArchive"] or item["needSidecar"]:
            changed = True
            parts = []
            if item["needArchive"]:
                parts.append("archive")
            if item["needSidecar"]:
                parts.append(".sha256")
            prefix = "APPLY" if args.apply else "DRY-RUN: would update"
            print("%s %s (%s)" % (prefix, target["path"], ", ".join(parts)))
        else:
            print("UP-TO-DATE %s" % target["path"])
    if args.apply:
        if changed:
            apply_plan(plan)
            print("APPLIED: synchronized %s target(s)" % len(plan))
        else:
            print("APPLIED: all targets already up to date")
    else:
        print("DRY-RUN: no files changed; pass --apply to update targets")
    return 0


def run_verify_pack(args, manifest):
    if args.source_dir is not None or args.amd64 is not None or args.arm64 is not None \
            or args.sdk_root or args.gitea_offline or args.apply:
        raise SyncError("--verify-pack cannot be combined with sync options")
    archive = Path(args.verify_pack).expanduser().resolve()
    arch = args.arch
    if arch is None:
        for candidate in ARCHES:
            if archive.name == PACK_NAMES[candidate]:
                arch = candidate
                break
    if arch not in ARCHES:
        raise SyncError("cannot infer architecture from pack name; pass --arch amd64|arm64")
    info = validate_pack(archive, arch, manifest, require_sidecar=True)
    print("PASS: %s supplement pack %s uses Python %s and matches manifest requirements" % (
        arch, archive.name, info["pythonVersion"]))
    return 0


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-dir", type=Path,
                        help="directory containing both published-name Linux supplement archives")
    parser.add_argument("--amd64", type=Path, help="explicit amd64 supplement archive path")
    parser.add_argument("--arm64", type=Path, help="explicit arm64 supplement archive path")
    parser.add_argument("--sdk-root", action="append", type=Path, default=[],
                        help="Rust-builder SDK root (offline/, profile root, or Rust-builder root)")
    parser.add_argument("--gitea-offline", action="append", type=Path, default=[],
                        help="additional Gitea offline path (bundle root, offline SDK, or prebuilt dir)")
    parser.add_argument("--apply", action="store_true",
                        help="write validated archives into target offline paths (default: dry-run)")
    parser.add_argument("--verify-pack", type=Path,
                        help="verify one pack for CI consumption (requires .sha256 sidecar)")
    parser.add_argument("--arch", choices=ARCHES, help="architecture for --verify-pack")
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST,
                        help="supplement manifest (default: project packaging/linux manifest)")
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        manifest = read_manifest(args.manifest, REPO_ROOT)
        if args.verify_pack is not None:
            return run_verify_pack(args, manifest)
        return run_sync(args, manifest)
    except SyncError as error:
        print("ERROR: " + str(error), file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
