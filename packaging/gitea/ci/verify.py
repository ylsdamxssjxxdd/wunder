"""Validate the release asset set against the GitHub release shape.

每个架构交付三件：桌面 AppDir 归档、`.portable`、`.run`；Win7 交桌面 exe。裸 CLI 与补充包
不进 Release（GitHub 的产物通配也收不到它们），但 CLI 仍作为架构与 glibc 门禁的样本，
所以由 build.sh 转存到缓存卷后按第三个参数传进来。
"""

from pathlib import Path
import fnmatch
import re
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile


LINUX_MACHINES = {"x64": 62, "arm64": 183}
# Mach-O cputype for 64-bit little-endian images (MH_MAGIC_64).
MACHO_CPU_TYPES = {"x64": 0x01000007, "arm64": 0x0100000C}
RUN_MARKER = b"__WUNDER_PAYLOAD_BELOW__\n"
PORTABLE_MARKER = b"__WUNDER_PORTABLE_PAYLOAD__\n"
GZIP_MAGIC = b"\x1f\x8b\x08"


def find_single(directory, pattern, description):
    matches = sorted(path for path in directory.glob(pattern) if path.is_file())
    if len(matches) != 1:
        raise RuntimeError("expected exactly one %s (%s), found %d" % (description, pattern, len(matches)))
    return matches[0]


def check_elf(path, machine):
    with path.open("rb") as stream:
        header = stream.read(20)
    if header[:4] != b"\x7fELF" or struct.unpack("<H", header[18:20])[0] != machine:
        raise RuntimeError("ELF architecture mismatch: " + path.name)


def check_macho(path, architecture, label=None):
    label = label or path.name
    with path.open("rb") as stream:
        header = stream.read(8)
    if len(header) < 8 or header[:4] != b"\xcf\xfa\xed\xfe":
        raise RuntimeError("not a 64-bit little-endian Mach-O image: " + label)
    if struct.unpack("<I", header[4:8])[0] != MACHO_CPU_TYPES[architecture]:
        raise RuntimeError("Mach-O architecture mismatch: " + label)


def check_pe_machine(path, expected, label):
    with path.open("rb") as stream:
        image = stream.read(4096)
    if image[:2] != b"MZ":
        raise RuntimeError("not a PE image: " + path.name)
    header_offset = struct.unpack("<I", image[60:64])[0]
    if image[header_offset:header_offset + 4] != b"PE\x00\x00":
        raise RuntimeError("missing PE signature: " + path.name)
    machine = struct.unpack("<H", image[header_offset + 4:header_offset + 6])[0]
    if machine != expected:
        raise RuntimeError("PE architecture is not %s: %s" % (label, path.name))


def check_pe_i386(path):
    check_pe_machine(path, 0x14C, "i386")


def check_pe_x64(path):
    check_pe_machine(path, 0x8664, "x86-64")


def check_glibc(executable):
    versions = subprocess.check_output(["readelf", "--version-info", str(executable)]).decode()
    required = [tuple(int(part) for part in version.split("."))
                for version in re.findall(r"GLIBC_([0-9.]+)", versions)]
    if not required or max(required) > (2, 27):
        raise RuntimeError("executable requires a newer glibc than Ubuntu 18.04")


def desktop_member(archive, name):
    """Stream one member out of the AppDir tar.gz so the shipped ELF gets gated."""
    with tarfile.open(str(archive), "r:gz") as stream:
        for member in stream:
            if member.name in ("./" + name, name) and member.isfile():
                temporary = tempfile.NamedTemporaryFile(prefix="wunder-ci-", suffix=".elf", delete=False)
                with temporary:
                    with stream.extractfile(member) as source:
                        temporary.write(source.read())
                return Path(temporary.name)
    raise RuntimeError("desktop archive is missing " + name + ": " + archive.name)


def check_desktop_archive(archive, architecture):
    with tarfile.open(str(archive), "r:gz") as stream:
        names = set(stream.getnames())
    if "./AppRun" not in names or "./usr/bin/wunder-desktop" not in names:
        raise RuntimeError("desktop archive is not an AppDir layout: " + archive.name)
    executable = desktop_member(archive, "usr/bin/wunder-desktop")
    try:
        check_elf(executable, LINUX_MACHINES[architecture])
        check_glibc(executable)
    finally:
        executable.unlink()


def archive_member(archive, suffix):
    """Stream one member out of a tar.gz by path suffix (the .app prefix varies)."""
    normalized = suffix.lstrip("./")
    with tarfile.open(str(archive), "r:gz") as stream:
        for member in stream:
            name = member.name.lstrip("./")
            if member.isfile() and name.endswith(normalized):
                temporary = tempfile.NamedTemporaryFile(prefix="wunder-ci-", suffix=".bin", delete=False)
                with temporary:
                    with stream.extractfile(member) as source:
                        temporary.write(source.read())
                return Path(temporary.name)
    raise RuntimeError("%s is missing %s" % (archive.name, suffix))


def check_macos_archive(archive, architecture):
    with tarfile.open(str(archive), "r:gz") as stream:
        names = {member.name.lstrip("./") for member in stream.getmembers()}
    required = {
        "wunder-desktop.app/Contents/MacOS/wunder-desktop",
        "wunder-desktop.app/Contents/Info.plist",
        "wunder-desktop.app/Contents/Resources/wunder.icns",
        "wunder-desktop.app/Contents/Resources/config/wunder.yaml",
    }
    missing = sorted(required - names)
    if missing:
        raise RuntimeError("desktop bundle is not a .app layout: " + ", ".join(missing))
    executable = archive_member(archive, "wunder-desktop.app/Contents/MacOS/wunder-desktop")
    try:
        check_macho(executable, architecture, "Contents/MacOS/wunder-desktop")
    finally:
        executable.unlink()
    if "wunder-desktop.app/Contents/Resources/wunder-macos-supplement.json" in names:
        check_macos_supplement(archive, names, architecture)


def check_macos_supplement(archive, names, architecture):
    """A bundled supplement must carry the complete opt/ layout, not just a manifest."""
    required = {
        "wunder-desktop.app/Contents/Resources/opt/rg/bin/rg",
    }
    browser = None
    for name in names:
        if name.endswith("/Chromium.app/Contents/MacOS/Chromium") and "/opt/browser/chromium-" in name:
            browser = name
            break
    if browser is None:
        raise RuntimeError("macOS supplement has no bundled Chromium")
    missing = sorted(required - names)
    if missing:
        raise RuntimeError("macOS supplement is incomplete: " + ", ".join(missing))
    for suffix in sorted(required) + [browser]:
        binary = archive_member(archive, suffix)
        try:
            check_macho(binary, architecture, suffix.rsplit("/", 1)[-1])
        finally:
            binary.unlink()


def check_macos_cli_archive(archive, architecture):
    executable = archive_member(archive, "/wunder-cli")
    try:
        check_macho(executable, architecture, "wunder-cli")
    finally:
        executable.unlink()


def check_self_extractor(path, architecture):
    """Both Linux delivery forms are a shell header plus an appended payload.

    The .run carries an uncompressed tar (its supplement is already xz);
    the .portable still carries a gzip stream.
    """
    marker = RUN_MARKER if path.name.endswith(".run") else PORTABLE_MARKER
    with path.open("rb") as stream:
        head = stream.read(65536)
    if not head.startswith(b"#!"):
        raise RuntimeError("self-extracting header is missing: " + path.name)
    boundary = head.find(marker)
    if boundary < 0:
        raise RuntimeError("payload boundary " + marker.decode().strip() + " not found in " + path.name)
    offset = boundary + len(marker)
    with path.open("rb") as stream:
        stream.seek(offset)
        if path.name.endswith(".run"):
            header = stream.read(512)
            if len(header) < 512 or header[257:262] != b"ustar":
                raise RuntimeError("payload of " + path.name + " is not an uncompressed tar")
        elif stream.read(3) != GZIP_MAGIC:
            raise RuntimeError("payload of " + path.name + " is not a gzip member")
    if ("-" + architecture) not in path.name:
        raise RuntimeError("artifact name does not carry the " + architecture + " label: " + path.name)


def reject_unexpected(directory, patterns):
    """Release 附件必须是确定的那几件，多出来的文件（裸二进制、组包中间件）一律判失败。"""
    allowed = list(patterns) + ["SHA256SUMS-*.txt"]
    unexpected = sorted(path.name for path in directory.iterdir()
                        if path.is_file() and not any(fnmatch.fnmatch(path.name, rule) for rule in allowed))
    if unexpected:
        raise RuntimeError("unexpected files in the release asset set: " + ", ".join(unexpected))


def check_inno_payload(path):
    """ISCC appends its setup-data block near the end of the stub."""
    size = path.stat().st_size
    with path.open("rb") as stream:
        stream.seek(max(0, size - 8 * 1024 * 1024))
        tail = stream.read()
    if b"Inno Setup Setup Data" not in tail:
        raise RuntimeError("not an Inno Setup installer (setup-data block missing): " + path.name)


def main():
    directory = Path(sys.argv[1])
    architecture = sys.argv[2]
    extra = Path(sys.argv[3]) if len(sys.argv) > 3 else None
    if architecture in ("win7-installer", "win10-installer"):
        target = "win7-x86" if architecture == "win7-installer" else "win10-x64"
        # Inno Setup 6.7 only emits a 32-bit setup loader (the 64-bit loader is
        # an Inno Setup 7 feature), even when the payload and MinVersion target
        # x64. Gate the stub as i386; the desktop/CLI inputs were already
        # checked as x86-64 by the compile job.
        installer = find_single(directory, "wunder-desktop-*-%s-setup.exe" % target, "Windows installer")
        check_pe_i386(installer)
        check_inno_payload(installer)
        reject_unexpected(directory, ["wunder-desktop-*-%s-setup.exe" % target])
        print("PASS: %s setup installer is an i386 PE with an Inno Setup payload" % target)
        return
    if architecture in ("win7-x86", "win10-x64"):
        check = check_pe_i386 if architecture == "win7-x86" else check_pe_x64
        label = "i386" if architecture == "win7-x86" else "x86-64"
        desktop = find_single(directory, "wunder-desktop-*-%s.exe" % architecture, "Windows desktop executable")
        check(desktop)
        if extra is not None and extra.is_file():
            check(extra)
        reject_unexpected(directory, ["wunder-desktop-*-%s.exe" % architecture])
        print("PASS: %s PE headers (%s)" % (architecture, label))
        return
    if architecture.startswith("macos-"):
        mac_arch = architecture.split("-", 1)[1]
        desktop = find_single(directory, "wunder-desktop-*-macos-" + mac_arch + ".tar.gz", "macOS desktop bundle")
        cli = find_single(directory, "wunder-cli-*-macos-" + mac_arch + ".tar.gz", "macOS CLI archive")
        check_macos_archive(desktop, mac_arch)
        check_macos_cli_archive(cli, mac_arch)
        reject_unexpected(directory, ["wunder-desktop-*-macos-" + mac_arch + ".tar.gz",
                                      "wunder-cli-*-macos-" + mac_arch + ".tar.gz"])
        print("PASS: " + mac_arch + " macOS .app bundle and CLI archive, Mach-O gates")
        return
    if architecture == "android-arm64":
        apk = find_single(directory, "wunder-android-*-arm64.apk", "Android APK")
        with zipfile.ZipFile(str(apk)) as archive:
            names = set(archive.namelist())
            required = {
                "lib/arm64-v8a/libwunder_android.so",
                "lib/arm64-v8a/liboperit_proot.so",
                "assets/ubuntu/rootfs.tar.xz",
                "assets/ubuntu/packs/common.tar.xz",
                "assets/ubuntu/packs/browser.tar.xz",
            }
            missing = sorted(required - names)
            if missing:
                raise RuntimeError("APK is missing required entries: " + ", ".join(missing))
            header = archive.open("lib/arm64-v8a/libwunder_android.so").read(20)
        if header[:4] != b"\x7fELF" or struct.unpack("<H", header[18:20])[0] != 183:
            raise RuntimeError("libwunder_android.so is not an AArch64 ELF")
        reject_unexpected(directory, ["wunder-android-*-arm64.apk"])
        print("PASS: android-arm64 APK (runtime assets + AArch64 ELF)")
        return
    desktop = find_single(directory, "wunder-desktop-*-linux-" + architecture + ".tar.gz", "desktop archive")
    portable = find_single(directory, "wunder-desktop-*-linux-*.portable", "portable package")
    run = find_single(directory, "wunder-desktop-*-linux-*.run", "run installer")
    check_desktop_archive(desktop, architecture)
    check_self_extractor(portable, architecture)
    check_self_extractor(run, architecture)
    if extra is not None and extra.is_file():
        check_elf(extra, LINUX_MACHINES[architecture])
        check_glibc(extra)
    reject_unexpected(directory, ["wunder-desktop-*-linux-" + architecture + ".tar.gz",
                                  "wunder-desktop-*-linux-*.portable", "wunder-desktop-*-linux-*.run"])
    print("PASS: " + architecture + " desktop archive, portable and installer payloads, ELF and glibc gates")


if __name__ == "__main__":
    main()
