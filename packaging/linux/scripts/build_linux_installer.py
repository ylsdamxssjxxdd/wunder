#!/usr/bin/env python3
"""Assemble the Wunder Linux self-extracting installer.

Inputs are the release desktop AppDir archive, the CLI ELF, and the Linux
supplement tar.gz. The desktop archive is a plain tar.gz of the AppDir, so the
installer expands it at install time: no FUSE, no libfuse2 and no AppImage
runtime are needed on the target machine.
The supplement is normalized to opt/<component>/... while preserving modes and
relative symlinks; its original ./opt/... layout is accepted too. It is stored
as supplement.tar.xz inside the payload. The result is one executable .run
file: a POSIX shell header followed by an uncompressed payload tar.

This script stays compatible with Python 3.6 (Ubuntu 18.04 build hosts).
"""

import argparse
import hashlib
import io
import json
import lzma
import os
import posixpath
import re
import shutil
import subprocess
import sys
import tarfile
import time
from pathlib import Path

KNOWN_COMPONENTS = ("python", "git", "rg", "ffmpeg", "7zip", "browser")
# Preferred entry point (relative to opt/<component>) used by the installer's
# unchanged-component probe. Missing paths fall back to the first file.
COMPONENT_ENTRIES = {
    "python": "bin/python3",
    "git": "bin/git",
    "rg": "bin/rg",
    "ffmpeg": "bin/ffmpeg",
    "7zip": "bin/7zz",
}
# Stored inside each installed component; never part of the packed identity.
INSTALL_MARKER = ".wunder-install.sha256"
SUPPLEMENT_NORMALIZATION_VERSION = 3
ELF_MACHINES = {"x64": 0x3E, "arm64": 0xB7}
# The supplement keeps its published amd64/arm64 file names.
SUPPLEMENT_ARCH = {"x64": "amd64", "arm64": "arm64"}
# Path of the desktop binary inside the AppDir, used both for validation and by
# the installer's launcher.
DESKTOP_BINARY_MEMBER = "usr/bin/wunder-desktop"
LABELS = {
    "python": "Python {version} + 常用库",
    "git": "Git {version}",
    "rg": "ripgrep {version}",
    "ffmpeg": "FFmpeg {version}",
    "7zip": "7-Zip {version}",
    "browser": "内置浏览器 Chrome {version}",
}
CHUNK = 4 * 1024 * 1024


def open_plain_tar(path):
    raw = path.open("wb")
    try:
        tar = tarfile.open(fileobj=raw, mode="w|", format=tarfile.GNU_FORMAT)
    except Exception:
        raw.close()
        raise
    return tar, raw


def close_plain_tar(tar, raw):
    try:
        tar.close()
    finally:
        raw.close()


def open_xz_tar(path):
    # Prefer the system xz so the large supplement compresses on all cores.
    # Windows pack hosts may not ship xz, so fall back to Python's lzma.
    raw = path.open("wb")
    try:
        if shutil.which("xz"):
            process = subprocess.Popen(
                ["xz", "-6", "-T0", "-c"],
                stdin=subprocess.PIPE,
                stdout=raw,
            )
            try:
                tar = tarfile.open(fileobj=process.stdin, mode="w|", format=tarfile.GNU_FORMAT)
            except Exception:
                process.stdin.close()
                process.wait()
                raise
            return tar, process, raw, None
        compressor = lzma.LZMAFile(raw, "wb", preset=6)
        try:
            tar = tarfile.open(fileobj=compressor, mode="w|", format=tarfile.GNU_FORMAT)
        except Exception:
            compressor.close()
            raise
        return tar, None, raw, compressor
    except Exception:
        raw.close()
        raise


def close_xz_tar(tar, process, raw, compressor):
    status = 0
    try:
        tar.close()
    finally:
        try:
            if compressor is not None:
                compressor.close()
            elif process is not None:
                process.stdin.close()
        finally:
            try:
                if process is not None:
                    status = process.wait()
            finally:
                raw.close()
    if status != 0:
        fail("xz compression failed with exit code %d" % status)


def fail(message):
    print("[wunder-pack] " + message, file=sys.stderr)
    raise SystemExit(2)


def repo_root():
    return Path(__file__).resolve().parents[3]


def sha256_file(path):
    digest = hashlib.sha256()
    handle = path.open("rb")
    try:
        while True:
            block = handle.read(CHUNK)
            if not block:
                break
            digest.update(block)
    finally:
        handle.close()
    return digest.hexdigest()


class HashingStream(object):
    """Pass file bytes through to tarfile while hashing what was copied."""

    def __init__(self, stream, digest):
        self._stream = stream
        self._digest = digest

    def read(self, size=-1):
        block = self._stream.read(size)
        if block:
            self._digest.update(block)
        return block


def component_identity(key, records, sizes):
    """Hash installed names, kinds and bytes, not archive order or timestamps."""
    digest = hashlib.sha256()
    for relative, kind, value in sorted(records):
        digest.update(relative.encode("utf-8") + b"\0")
        if kind == "f":
            digest.update(b"f\0")
            digest.update(bytes.fromhex(value))
        else:
            digest.update(kind.encode("ascii") + b"\0")
            digest.update(value.encode("utf-8"))

    by_name = dict((relative, (kind, value)) for relative, kind, value in records)

    def resolve(relative, depth=0):
        if depth > 16:
            return None
        item = by_name.get(relative)
        if item is None:
            return None
        kind, value = item
        if kind == "f":
            return sizes.get(relative)
        if kind == "h":
            prefix = "opt/" + key + "/"
            if not value.startswith(prefix):
                return None
            return resolve(value[len(prefix):], depth + 1)
        target = posixpath.normpath(posixpath.join(posixpath.dirname(relative), value))
        if target == ".." or target.startswith("../"):
            return None
        return resolve(target, depth + 1)

    preferred = [COMPONENT_ENTRIES.get(key, "")]
    if key == "browser":
        preferred.extend(
            sorted(relative for relative, kind, _ in records if kind == "f" and relative.endswith("/chrome"))
        )
    regular = sorted(relative for relative, kind, _ in records if kind == "f")
    preferred.extend(regular)
    preferred.extend(sorted(relative for relative, _, _ in records))
    for candidate in preferred:
        if not candidate:
            continue
        entry_bytes = resolve(candidate)
        if entry_bytes is not None:
            return digest.hexdigest(), candidate, entry_bytes
    fail("component has no readable entry file: " + key)


def read_version(root):
    path = root / "config" / "app_version.json"
    try:
        payload = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        fail("could not read the app version from %s: %s" % (path, error))
    version = str(payload.get("version", "")).strip()
    if not version:
        fail("missing version in " + str(path))
    return version


def read_frontend_version(root):
    text = (root / "crates/wunder-desktop/frontend" / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    if not match:
        fail("could not read the crates/wunder-desktop/frontend version")
    return match.group(1)


def resolve_path(root, value):
    if not value:
        return None
    candidate = Path(value)
    if not candidate.is_absolute():
        candidate = root / candidate
    return candidate.resolve()


def find_supplement(root, arch):
    supplement_arch = SUPPLEMENT_ARCH[arch]
    name = "wunder-supplement-linux-" + supplement_arch + ".tar.gz"
    patterns = (
        root / "dist" / ("linux-" + arch) / name,
        root / "target" / "installer" / "payload" / ("linux-" + arch) / name,
        root / "temp_dir" / "linux-supplement" / "dist" / name,
    )
    found = [path for path in patterns if path.is_file()]
    if not found:
        offline_root = os.environ.get("WUNDER_OFFLINE_ROOT", "")
        if not offline_root and os.environ.get("WUNDER_BUILDER_ROOT"):
            offline_root = os.path.join(os.environ["WUNDER_BUILDER_ROOT"], "offline")
        if not offline_root:
            profile = "kylin-arm" if os.uname().machine in ("aarch64", "arm64") else "kylin-x86"
            offline_root = str(root.parent / "Rust-builder" / profile / "offline")
        if offline_root:
            cached = (Path(offline_root) / "supplement-prebuilt" / supplement_arch / name)
            if cached.is_file():
                print("[wunder-pack] cached supplement: %s" % cached)
                found.append(cached)
    if not found:
        return None
    if len(found) > 1:
        listing = "\n".join(str(path) for path in found)
        fail("multiple supplement archives found; pass --supplement explicitly:\n" + listing)
    return found[0].resolve()


def check_elf_header(header, arch, source):
    if len(header) < 20 or header[:4] != b"\x7fELF":
        fail("not an ELF file: " + str(source))
    if header[5] != 1:
        fail("ELF file is not little-endian: " + str(source))
    machine = int.from_bytes(header[18:20], "little")
    if machine != ELF_MACHINES[arch]:
        fail(
            "ELF architecture mismatch: expected %s (0x%x), got 0x%x: %s"
            % (arch, ELF_MACHINES[arch], machine, source)
        )


def validate_elf(path, arch):
    if not path.is_file():
        fail("input is missing: " + str(path))
    handle = path.open("rb")
    try:
        header = handle.read(64)
    finally:
        handle.close()
    check_elf_header(header, arch, path)


def validate_desktop_archive(path, arch):
    """Check that the desktop tree archive carries the expected-arch binary."""
    if not path.is_file():
        fail("input is missing: " + str(path))
    if path.stat().st_size <= 0:
        fail("desktop archive is empty: " + str(path))
    try:
        archive = tarfile.open(str(path), "r|gz")
    except (tarfile.TarError, OSError) as error:
        fail("cannot read desktop archive %s: %s" % (path, error))

    header = None
    try:
        for member in archive:
            name = member.name.replace("\\", "/")
            while name.startswith("./"):
                name = name[2:]
            if name != DESKTOP_BINARY_MEMBER:
                continue
            if not member.isfile():
                fail("desktop archive entry is not a regular file: " + DESKTOP_BINARY_MEMBER)
            extracted = archive.extractfile(member)
            if extracted is not None:
                header = extracted.read(64)
            break
    finally:
        archive.close()

    if header is None:
        fail(
            "desktop archive does not contain %s: %s" % (DESKTOP_BINARY_MEMBER, path)
        )
    check_elf_header(header, arch, DESKTOP_BINARY_MEMBER + " in " + str(path))


def safe_member_name(raw):
    name = raw.replace("\\", "/")
    while name.startswith("./"):
        name = name[2:]
    if not name or name.startswith("/"):
        return None
    parts = [part for part in name.split("/") if part not in ("", ".")]
    if not parts or ".." in parts:
        return None
    return "/".join(parts)


def safe_link_name(raw):
    if not raw:
        return None
    name = raw.replace("\\", "/")
    if name.startswith("/"):
        return None
    parts = [part for part in name.split("/") if part not in ("", ".")]
    if not parts or ".." in parts:
        return None
    return "/".join(parts)


def safe_symlink_name(member_name, raw):
    """Allow parent hops only from the link's directory and within its component."""
    name = raw.replace("\\", "/")
    if name.startswith("/"):
        return None
    parts = [part for part in name.split("/") if part not in ("", ".")]
    parent_hops = 0
    for part in parts:
        if part != "..":
            break
        parent_hops += 1
    # The last segment of member_name names the symlink. opt/<component>
    # is the root that gets extracted when this component is selected.
    if parent_hops > member_name.count("/") - 2 or parent_hops == len(parts):
        return None
    # A hop after a directory segment would depend on whether it was a link.
    if ".." in parts[parent_hops:]:
        return None
    return "/".join(parts)


def normalize_supplement(source, destination):
    components = dict((key, {"bytes": 0, "files": 0, "version": ""}) for key in KNOWN_COMPONENTS)
    metadata = {}
    unknown = set()
    entry_dirs = {}
    records = dict((key, []) for key in KNOWN_COMPONENTS)
    sizes = dict((key, {}) for key in KNOWN_COMPONENTS)
    temporary = destination.with_name(destination.name + ".tmp")
    if temporary.exists():
        temporary.unlink()

    try:
        source_tar = tarfile.open(str(source), "r|gz")
    except (tarfile.TarError, OSError) as error:
        fail("cannot read supplement archive %s: %s" % (source, error))

    try:
        target_tar, target_process, target_raw, target_compressor = open_xz_tar(temporary)
        try:
            for member in source_tar:
                raw_name = member.name.replace("\\", "/")
                while raw_name.startswith("./"):
                    raw_name = raw_name[2:]
                if raw_name in ("", ".", "/"):
                    continue
                name = safe_member_name(member.name)
                if name is None:
                    fail("supplement contains an unsafe path: " + member.name)
                if name == "wunder-linux-supplement.json":
                    extracted = source_tar.extractfile(member)
                    if extracted is not None:
                        try:
                            metadata = json.loads(extracted.read().decode("utf-8-sig"))
                        except (UnicodeDecodeError, ValueError):
                            metadata = {}
                    continue
                parts = name.split("/")
                if len(parts) < 2 or parts[0] != "opt":
                    continue
                if parts[1] not in components:
                    unknown.add(parts[1])
                    continue
                component = parts[1]
                relative = ""
                if not member.isdir():
                    relative = name[len("opt/" + component) + 1:] if name != "opt/" + component else ""
                    if relative == INSTALL_MARKER:
                        fail("supplement contains reserved installer marker: " + name)
                if member.isdir():
                    pass
                elif member.isfile():
                    components[component]["bytes"] += member.size
                    components[component]["files"] += 1
                elif member.issym():
                    link = safe_symlink_name(name, member.linkname)
                    if link is None:
                        fail(
                            "supplement contains an unsafe symlink: %s -> %s"
                            % (member.name, member.linkname)
                        )
                    member.linkname = link
                    components[component]["files"] += 1
                    records[component].append((relative, "l", link))
                elif member.islnk():
                    link = safe_link_name(member.linkname)
                    link_parts = link.split("/") if link else []
                    if (
                        len(link_parts) < 2
                        or link_parts[0] != "opt"
                        or link_parts[1] != component
                    ):
                        fail(
                            "supplement contains a hardlink that crosses components: %s -> %s"
                            % (member.name, member.linkname)
                        )
                    member.linkname = link
                    components[component]["files"] += 1
                    records[component].append((relative, "h", link))
                else:
                    continue

                # Check even aliases or children that precede their parent in the archive.
                if name in entry_dirs and not (entry_dirs[name] and member.isdir()):
                    fail("supplement contains a duplicate member: " + name)
                entry_dirs[name] = member.isdir()
                copied = tarfile.TarInfo(name)
                copied.mode = member.mode
                copied.mtime = member.mtime
                copied.uid = 0
                copied.gid = 0
                copied.uname = ""
                copied.gname = ""
                copied.type = member.type
                copied.linkname = member.linkname if (member.issym() or member.islnk()) else ""
                if member.isdir():
                    target_tar.addfile(copied)
                elif member.isfile():
                    extracted = source_tar.extractfile(member)
                    if extracted is None:
                        fail("cannot read supplement member: " + member.name)
                    copied.size = member.size
                    content_digest = hashlib.sha256()
                    target_tar.addfile(copied, HashingStream(extracted, content_digest))
                    records[component].append((relative, "f", content_digest.hexdigest()))
                    sizes[component][relative] = member.size
                elif member.issym() or member.islnk():
                    target_tar.addfile(copied)

            # A link's directory must be an actual directory, so leading '..'
            # in its target cannot resolve differently on extraction.
            for name in entry_dirs:
                parent = name.rpartition("/")[0]
                while parent:
                    if entry_dirs.get(parent) is False:
                        fail("supplement member uses a non-directory parent: " + name)
                    parent = parent.rpartition("/")[0]
        finally:
            close_xz_tar(target_tar, target_process, target_raw, target_compressor)
    except BaseException:
        if temporary.exists():
            temporary.unlink()
        raise
    finally:
        source_tar.close()

    if unknown:
        if temporary.exists():
            temporary.unlink()
        fail("supplement contains components the installer does not declare (they would be skipped silently): "
             + ", ".join(sorted(unknown)))

    present = [key for key in KNOWN_COMPONENTS if components[key]["files"] > 0]
    if not present:
        if temporary.exists():
            temporary.unlink()
        fail("supplement archive has no opt/<component> payload: " + str(source))

    for key in present:
        entry = metadata.get(key) if isinstance(metadata, dict) else None
        if isinstance(entry, dict) and isinstance(entry.get("version"), str):
            components[key]["version"] = entry["version"]
        sha256, entry_path, entry_bytes = component_identity(key, records[key], sizes[key])
        components[key]["sha256"] = sha256
        components[key]["entry"] = entry_path
        components[key]["entryBytes"] = entry_bytes

    os.replace(str(temporary), str(destination))
    return dict((key, components[key]) for key in present)


def component_label(key, info):
    label = LABELS.get(key, key).format(version=info.get("version", ""))
    return " ".join(label.split())


def add_bytes(archive, arcname, data, mode):
    info = tarfile.TarInfo(arcname)
    info.size = len(data)
    info.mode = mode
    info.mtime = int(time.time())
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    archive.addfile(info, io.BytesIO(data))


def add_file(archive, arcname, source, mode):
    stat_result = source.stat()
    info = tarfile.TarInfo(arcname)
    info.size = stat_result.st_size
    info.mode = mode
    info.mtime = int(stat_result.st_mtime)
    info.uid = 0
    info.gid = 0
    info.uname = ""
    info.gname = ""
    handle = source.open("rb")
    try:
        archive.addfile(info, handle)
    finally:
        handle.close()


def build_payload(
    stage,
    version,
    arch,
    desktop_archive,
    cli,
    core_only,
    components,
    supplement,
    installer_dir,
    image,
):
    payload = stage / "payload.tar"
    temporary = stage / "payload.tar.tmp"
    if temporary.exists():
        temporary.unlink()

    manifest = {
        "product": "wunder",
        "version": version,
        "target": "linux-" + arch,
        "coreOnly": core_only,
        "builtAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "components": [
            {
                "name": key,
                "label": component_label(key, info),
                "path": "opt/" + key,
                "version": info.get("version", ""),
                "bytes": info["bytes"],
                "files": info["files"],
                "sha256": info.get("sha256", ""),
                "entry": info.get("entry", ""),
                "entryBytes": info.get("entryBytes", 0),
                "defaultSelected": True,
            }
            for key, info in components.items()
        ],
    }
    components_text = "".join(
        "%s|%s|opt/%s|%s|%s|%s|%s|%s|%s\n"
        % (
            key,
            component_label(key, info),
            key,
            info.get("version", ""),
            info["bytes"],
            info["files"],
            info.get("sha256", ""),
            info.get("entry", ""),
            info.get("entryBytes", 0),
        )
        for key, info in components.items()
    )

    target_tar, target_raw = open_plain_tar(temporary)
    try:
        directory = tarfile.TarInfo("payload")
        directory.type = tarfile.DIRTYPE
        directory.mode = 0o755
        directory.mtime = int(time.time())
        directory.uid = 0
        directory.gid = 0
        directory.uname = ""
        directory.gname = ""
        target_tar.addfile(directory)

        add_bytes(target_tar, "payload/version", (version + "\n").encode("utf-8"), 0o644)
        add_bytes(target_tar, "payload/arch", (arch + "\n").encode("utf-8"), 0o644)
        add_bytes(target_tar, "payload/components.txt", components_text.encode("utf-8"), 0o644)
        add_bytes(
            target_tar,
            "payload/manifest.json",
            (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode("utf-8"),
            0o644,
        )
        add_file(target_tar, "payload/wunder-desktop.tar.gz", desktop_archive, 0o644)
        add_file(target_tar, "payload/wunder-cli", cli, 0o755)
        if image is not None and image.is_file():
            add_file(target_tar, "payload/eva01-head.png", image, 0o644)
        add_file(target_tar, "payload/install.sh", installer_dir / "install.sh", 0o755)
        add_file(target_tar, "payload/uninstall.sh", installer_dir / "uninstall.sh", 0o755)
        if not core_only:
            if supplement is None:
                fail("internal error: supplement path is missing")
            add_file(target_tar, "payload/supplement.tar.xz", supplement, 0o644)
    finally:
        close_plain_tar(target_tar, target_raw)

    os.replace(str(temporary), str(payload))
    return payload


BANNER_MARK = b"# __WUNDER_BANNER__"


def read_logo_art(root):
    """Parse the installer banner's pixel logo.

    The CLI welcome screen is text-only, so the .run banner keeps its own
    generated data under packaging/linux/installer/banner_logo.rs. It is
    produced from images/brand/128.png by scripts/generate_linux_banner_logo.py.
    Rows use one byte per pixel (ff = transparent); colours are neutral greys.
    """
    source_path = root / "packaging" / "linux" / "installer" / "banner_logo.rs"
    if not source_path.is_file():
        fail("Linux installer banner logo art is missing: " + str(source_path))
    text = source_path.read_text(encoding="utf-8").replace("\r\n", "\n")
    rows_match = re.search(r"ROWS:\s*\[&str;\s*(\d+)\]\s*=\s*\[(.*?)\];", text, re.S)
    palette_match = re.search(r"PALETTE:\s*\[\[u8;\s*3\];\s*(\d+)\]\s*=\s*\[(.*?)\];", text, re.S)
    width_match = re.search(r"SOURCE_WIDTH:\s*usize\s*=\s*(\d+)", text)
    if not rows_match or not palette_match or not width_match:
        fail("could not parse Linux installer banner logo art: " + str(source_path))
    rows = re.findall(r'"([0-9a-f]+)"', rows_match.group(2))
    if not rows or len(rows) != int(rows_match.group(1)):
        fail("Linux installer banner logo art rows do not match their declared count")
    width = int(width_match.group(1))
    if any(len(row) != width * 2 for row in rows):
        fail("Linux installer banner logo art row length does not match SOURCE_WIDTH")
    colours = re.findall(r"\[\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\]", palette_match.group(2))
    if len(colours) != int(palette_match.group(1)) or not 1 <= len(colours) <= 255:
        fail("Linux installer banner logo art palette does not match its declared size")
    if any(slot != 255 and slot >= len(colours) for row in rows for slot in bytes.fromhex(row)):
        fail("Linux installer banner logo contains an unknown colour")
    return rows, [";".join(rgb) for rgb in colours], width


def inject_banner(header, installer_dir, version, arch, root):
    """Splice banner.sh and the installer pixel-logo data into the .run header."""
    if BANNER_MARK not in header:
        fail("run-header.sh does not contain the banner marker")
    banner = (installer_dir / "banner.sh").read_text(encoding="utf-8").replace("\r\n", "\n")
    rows, colours, width = read_logo_art(root)
    replacements = (
        ("__WUNDER_LOGO_ROWS__", " ".join(rows)),
        ("__WUNDER_LOGO_PALETTE__", " ".join(colours)),
        ("__WUNDER_LOGO_COLUMNS__", str(width)),
        ("__WUNDER_LOGO_LINES__", str(len(rows))),
        ("__WUNDER_VERSION__", version),
        ("__WUNDER_ARCH__", arch),
    )
    for placeholder, value in replacements:
        if placeholder not in banner:
            fail("banner.sh is missing the placeholder " + placeholder)
        banner = banner.replace(placeholder, value)
    if not banner.endswith("\n"):
        banner += "\n"
    spliced = header.replace(BANNER_MARK + b"\n", banner.encode("utf-8"))
    leftovers = [
        placeholder
        for placeholder in (item[0] for item in replacements)
        if placeholder.encode("utf-8") in spliced
    ]
    if leftovers:
        fail("installer header still carries placeholders: " + ", ".join(leftovers))
    return spliced


def build_run(stage, output, installer_dir, payload, version, arch, root):
    header = (installer_dir / "run-header.sh").read_bytes().replace(b"\r\n", b"\n")
    marker = b"__WUNDER_PAYLOAD_BELOW__"
    if marker not in header:
        fail("run-header.sh does not contain the payload marker")
    if not header.endswith(b"\n"):
        header += b"\n"
    header = inject_banner(header, installer_dir, version, arch, root)

    temporary = output.with_name(output.name + ".tmp")
    if temporary.exists():
        temporary.unlink()
    output_handle = temporary.open("wb")
    try:
        output_handle.write(header)
        source = payload.open("rb")
        try:
            shutil.copyfileobj(source, output_handle, CHUNK)
        finally:
            source.close()
    finally:
        output_handle.close()
    if os.name != "nt":
        temporary.chmod(0o755)
    os.replace(str(temporary), str(output))
    if os.name != "nt":
        output.chmod(0o755)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=sorted(ELF_MACHINES), required=True)
    parser.add_argument("--version", default="")
    parser.add_argument("--desktop-archive", default="")
    parser.add_argument("--cli", default="")
    parser.add_argument("--supplement", default="")
    parser.add_argument("--output-dir", default="")
    parser.add_argument("--core-only", action="store_true")
    args = parser.parse_args()

    root = repo_root()
    version = args.version or read_version(root)
    if not args.version:
        frontend_version = read_frontend_version(root)
        if frontend_version != version:
            fail("version mismatch: workspace=%s crates/wunder-desktop/frontend=%s" % (version, frontend_version))

    desktop_dist = root / "target" / "slint" / "dist" / ("linux-" + args.arch)
    desktop_archive = resolve_path(root, args.desktop_archive) if args.desktop_archive else (
        desktop_dist / ("wunder-desktop-%s-linux-%s.tar.gz" % (version, args.arch))
    )

    cli = resolve_path(root, args.cli) or (
        root
        / "target"
        / "cli"
        / "dist"
        / ("linux-" + args.arch)
        / ("wunder-cli-%s-linux-%s" % (version, args.arch))
    )
    supplement = resolve_path(root, args.supplement) if args.supplement else (
        None if args.core_only else find_supplement(root, args.arch)
    )

    validate_desktop_archive(desktop_archive, args.arch)
    validate_elf(cli, args.arch)
    if not args.core_only:
        if supplement is None:
            fail(
                "Linux supplement archive was not found. Build it or pass --supplement, "
                "or use --core-only for a core-only installer."
            )
        if not supplement.is_file() or not str(supplement).endswith((".tar.gz", ".tgz")):
            fail("supplement must be a .tar.gz archive: " + str(supplement))

    output_dir = resolve_path(root, args.output_dir) or (
        root / "target" / "installer" / "dist" / ("linux-" + args.arch)
    )
    stage = root / "temp_dir" / "installer" / ("linux-" + args.arch)
    output_dir.mkdir(parents=True, exist_ok=True)
    stage.mkdir(parents=True, exist_ok=True)

    installer_dir = root / "packaging" / "linux" / "installer"
    image = root / "images" / "eva01-head.png"
    components = {}
    normalized_supplement = None

    if not args.core_only:
        source_hash = sha256_file(supplement)
        normalized_supplement = stage / "supplement.tar.xz"
        cache_path = stage / "supplement.meta.json"
        cached = None
        if cache_path.is_file() and normalized_supplement.is_file():
            try:
                cached = json.loads(cache_path.read_text(encoding="utf-8"))
            except (UnicodeDecodeError, ValueError):
                cached = None
        if (
            cached
            and cached.get("normalizationVersion") == SUPPLEMENT_NORMALIZATION_VERSION
            and cached.get("sourceSha256") == source_hash
            and cached.get("archiveSha256") == sha256_file(normalized_supplement)
            and cached.get("components")
        ):
            components = cached["components"]
            print("[wunder-pack] reusing normalized supplement stage")
        else:
            print("[wunder-pack] normalizing supplement archive")
            components = normalize_supplement(supplement, normalized_supplement)
            cache = {
                "normalizationVersion": SUPPLEMENT_NORMALIZATION_VERSION,
                "sourceSha256": source_hash,
                "archiveSha256": sha256_file(normalized_supplement),
                "components": components,
            }
            cache_path.write_text(json.dumps(cache, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        if not components:
            fail("supplement archive contains no recognized components")

    print("[wunder-pack] assembling payload")
    payload = build_payload(
        stage,
        version,
        args.arch,
        desktop_archive,
        cli,
        args.core_only,
        components,
        normalized_supplement,
        installer_dir,
        image,
    )

    # User-facing name: wunder-desktop-<version>-linux-<x64|arm64>.run.
    output_name = "wunder-desktop-%s-linux-%s.run" % (version, args.arch)
    output = output_dir / output_name
    build_run(stage, output, installer_dir, payload, version, args.arch, root)
    installer_hash = sha256_file(output)
    installer_size = output.stat().st_size

    manifest = {
        "product": "wunder",
        "version": version,
        "target": "linux-" + args.arch,
        "installer": {
            "file": output.name,
            "bytes": installer_size,
            "sha256": installer_hash,
        },
        "coreOnly": args.core_only,
        "desktopFormat": "dir-tar",
        "builtAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "components": [
            {
                "name": key,
                "label": component_label(key, info),
                "version": info.get("version", ""),
                "bytes": info["bytes"],
                "files": info["files"],
                "sha256": info.get("sha256", ""),
                "entry": info.get("entry", ""),
                "entryBytes": info.get("entryBytes", 0),
                "defaultSelected": True,
            }
            for key, info in components.items()
        ],
        "inputs": [
            {
                "role": "desktop",
                "file": desktop_archive.name,
                "bytes": desktop_archive.stat().st_size,
                "sha256": sha256_file(desktop_archive),
            },
            {
                "role": "cli",
                "file": cli.name,
                "bytes": cli.stat().st_size,
                "sha256": sha256_file(cli),
            },
        ],
    }
    if supplement is not None:
        manifest["inputs"].append(
            {
                "role": "supplement",
                "file": supplement.name,
                "bytes": supplement.stat().st_size,
                "sha256": sha256_file(supplement),
            }
        )

    manifest_path = output_dir / (output_name + ".manifest.json")
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    (output_dir / (output_name + ".sha256")).write_text(
        installer_hash + "  " + output.name + "\n", encoding="utf-8"
    )

    print("[wunder-pack] installer: " + str(output))
    print("[wunder-pack] desktop payload: %s" % desktop_archive.name)
    print("[wunder-pack] size: %.1f MB" % (installer_size / (1024.0 * 1024.0)))
    print("[wunder-pack] sha256: " + installer_hash)
    print("[wunder-pack] manifest: " + str(manifest_path))
    if os.name == "nt":
        print("[wunder-pack] the .run file cannot carry a Unix execute bit on Windows; run chmod +x on Linux")


if __name__ == "__main__":
    main()
