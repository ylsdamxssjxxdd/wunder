"""Synthetic regression for the Gitea/Rust-builder Linux supplement handoff."""

import contextlib
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "packaging" / "gitea" / "sync-linux-supplements.py"
MANIFEST = ROOT / "packaging" / "linux" / "scripts" / "linux-supplement-manifest.json"
TEMP_ROOT = ROOT / "temp" / "linux-ci-fix"
PACK_NAMES = {
    "amd64": "wunder-supplement-linux-amd64.tar.gz",
    "arm64": "wunder-supplement-linux-arm64.tar.gz",
}
ELF_MACHINES = {"amd64": 62, "arm64": 183}


def load_script():
    spec = importlib.util.spec_from_file_location("sync_linux_supplements", str(SCRIPT))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def manifest_payload():
    return json.loads(MANIFEST.read_text(encoding="utf-8-sig"))


def requirement_lines():
    payload = manifest_payload()
    path = ROOT / payload["python"]["requirementsPath"]
    lines = []
    for raw in path.read_text(encoding="utf-8-sig").splitlines():
        line = raw.split("#", 1)[0].strip()
        if line and not line.startswith("-"):
            lines.append(line)
    return lines


def package_name_of(pin):
    return re.sub(r"[-_.]+", "-", re.split(r"[=<>!~\s\[]", pin, 1)[0]).lower()


def elf_header(machine):
    header = bytearray(20)
    header[0:4] = b"\x7fELF"
    header[4] = 2
    header[5] = 1
    header[6] = 1
    struct.pack_into("<H", header, 18, machine)
    return bytes(header)


def add_bytes(archive, name, data, mode=0o644):
    info = tarfile.TarInfo(name)
    info.size = len(data)
    info.mode = mode
    info.uid = 0
    info.gid = 0
    archive.addfile(info, io.BytesIO(data))


def add_symlink(archive, name, target):
    info = tarfile.TarInfo(name)
    info.type = tarfile.SYMTYPE
    info.linkname = target
    info.mode = 0o777
    info.uid = 0
    info.gid = 0
    archive.addfile(info)


def make_pack(directory, arch, version=None, metadata_arch=None, package_name=None,
              omit_dependency=None, sidecar=True, sidecar_digest=None):
    manifest = manifest_payload()
    layout = manifest["layout"]
    expected_version = version or manifest["python"]["version"]
    packages = requirement_lines()
    if omit_dependency is not None:
        packages = [pin for pin in packages if package_name_of(pin) != omit_dependency]
    major_minor = ".".join(expected_version.split(".")[:2])
    python_file = layout.get("pythonRoot", "opt/python") + "/bin/python" + major_minor
    browser_root = layout.get("browserRoot", "opt/browser")
    browser_executable = browser_root + "/chromium-1140/chrome-linux/chrome"
    browser_install = bool(manifest.get("browser", {}).get("install", False))
    metadata = {
        "generatedAt": "2026-12-15T00:00:00+00:00",
        "arch": metadata_arch or arch,
        "packageName": package_name or manifest.get("packageName", "wunder-supplement"),
        "python": {
            "version": expected_version,
            "flavor": "python-build-standalone install_only",
            "source": "astral-sh/python-build-standalone",
            "releaseTag": "synthetic",
            "packages": packages,
            "installBrowser": browser_install,
        },
        "browser": {
            "name": "Chromium-family offline browser",
            "version": "130.0.0.0",
            "bundled": browser_install,
            "root": browser_root,
            "executable": browser_executable if browser_install else None,
        },
        "install": manifest.get("install", {}),
    }
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    archive_path = directory / PACK_NAMES[arch]
    machine = ELF_MACHINES[arch]
    with tarfile.open(str(archive_path), "w:gz") as archive:
        add_bytes(archive, python_file, elf_header(machine), 0o755)
        if python_file != "opt/python/bin/python3":
            add_symlink(archive, "opt/python/bin/python3", "python" + major_minor)
        add_bytes(archive, layout.get("gitRoot", "opt/git") + "/bin/git", elf_header(machine), 0o755)
        add_bytes(archive, layout.get("rgRoot", "opt/rg") + "/bin/rg", elf_header(machine), 0o755)
        add_bytes(archive, layout.get("ffmpegRoot", "opt/ffmpeg") + "/bin/ffmpeg", elf_header(machine), 0o755)
        add_bytes(archive, layout.get("sevenZipRoot", "opt/7zip") + "/bin/7zz", elf_header(machine), 0o755)
        if browser_install:
            add_bytes(archive, browser_executable, elf_header(machine), 0o755)
        add_bytes(archive, "README-linux-supplement.txt", b"synthetic supplement\n")
        add_bytes(archive, "wunder-linux-supplement.json",
                  (json.dumps(metadata, indent=2) + "\n").encode("utf-8"))
    digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
    if sidecar:
        written = sidecar_digest or digest
        (Path(str(archive_path) + ".sha256")).write_text(
            "%s  %s\n" % (written, archive_path.name), encoding="utf-8")
    return archive_path, digest


def seed_target(path, content=b"old archive payload\n", sidecar_content=None):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    sidecar = Path(str(path) + ".sha256")
    if sidecar_content is None:
        sidecar_content = "%s  %s\n" % (hashlib.sha256(content).hexdigest(), path.name)
    sidecar.write_text(sidecar_content, encoding="utf-8")
    return sidecar


def run_cli(*arguments):
    command = [sys.executable, str(SCRIPT)] + [str(item) for item in arguments]
    return subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          universal_newlines=True)


class GiteaSyncLinuxSupplementsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        TEMP_ROOT.mkdir(parents=True, exist_ok=True)

    def test_dry_run_validates_without_touching_sdk_or_gitea_paths(self):
        with tempfile.TemporaryDirectory(prefix="dry-run-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64")
            make_pack(source, "arm64")

            sdk_root = base / "Rust-builder"
            targets = []
            for profile in ("kylin-arm", "kylin-x86"):
                for arch in ("amd64", "arm64"):
                    path = sdk_root / profile / "offline" / "supplement-prebuilt" / arch / PACK_NAMES[arch]
                    seed_target(path)
                    targets.append(path)
            gitea_bundle = base / "gitea-suite"
            for arch in ("amd64", "arm64"):
                path = gitea_bundle / "rust-builder" / "offline" / "supplement-prebuilt" / arch / PACK_NAMES[arch]
                seed_target(path)
                targets.append(path)
            flat = base / "gitea-prebuilt"
            for arch in ("amd64", "arm64"):
                path = flat / PACK_NAMES[arch]
                seed_target(path)
                targets.append(path)

            before = {path: path.read_bytes() for path in targets}
            result = run_cli("--source-dir", source, "--sdk-root", sdk_root,
                             "--gitea-offline", gitea_bundle, "--gitea-offline", flat)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("PASS source amd64", result.stdout)
            self.assertIn("PASS source arm64", result.stdout)
            self.assertIn("DRY-RUN: would update", result.stdout)
            self.assertIn("no files changed", result.stdout)
            before_sidecars = {Path(str(path) + ".sha256"): Path(str(path) + ".sha256").read_bytes()
                               for path in targets}
            for path, content in before.items():
                self.assertEqual(path.read_bytes(), content)
            for sidecar, content in before_sidecars.items():
                self.assertEqual(sidecar.read_bytes(), content)
            leftovers = [path for path in base.rglob(".sync-*")]
            self.assertEqual(leftovers, [])

    def test_apply_updates_all_explicit_targets_and_sidecars(self):
        with tempfile.TemporaryDirectory(prefix="apply-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            amd64, amd64_digest = make_pack(base / "out", "amd64", sidecar=False)
            arm64, arm64_digest = make_pack(base / "out", "arm64", sidecar=False)
            sdk_root = base / "sdk-root"
            for arch in ("amd64", "arm64"):
                seed_target(sdk_root / "offline" / "supplement-prebuilt" / arch / PACK_NAMES[arch])
            flat = base / "flat-prebuilt"
            for arch in ("amd64", "arm64"):
                seed_target(flat / PACK_NAMES[arch])
            result = run_cli("--amd64", amd64, "--arm64", arm64, "--sdk-root", sdk_root,
                             "--gitea-offline", flat, "--apply")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("APPLIED", result.stdout)
            for arch, source, digest in (("amd64", amd64, amd64_digest),
                                         ("arm64", arm64, arm64_digest)):
                destinations = [
                    sdk_root / "offline" / "supplement-prebuilt" / arch / PACK_NAMES[arch],
                    flat / PACK_NAMES[arch],
                ]
                for destination in destinations:
                    self.assertEqual(destination.read_bytes(), source.read_bytes())
                    sidecar = Path(str(destination) + ".sha256")
                    self.assertEqual(sidecar.read_text(encoding="utf-8"),
                                     "%s  %s\n" % (digest, PACK_NAMES[arch]))
            self.assertEqual([path for path in base.rglob(".sync-*")], [])

    def test_rejects_old_python_metadata_and_other_metadata_errors(self):
        current = manifest_payload()["python"]["version"]
        old = "3.8.18" if current != "3.8.18" else "3.8.17"
        with tempfile.TemporaryDirectory(prefix="reject-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64", version=old)
            make_pack(source, "arm64")
            target = base / "sdk" / "offline" / "supplement-prebuilt" / "amd64" / PACK_NAMES["amd64"]
            seed_target(target)
            result = run_cli("--source-dir", source, "--sdk-root", base / "sdk")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("python version mismatch", result.stderr)
            self.assertIn(old, result.stderr)
            self.assertEqual(target.read_bytes(), b"old archive payload\n")

        with tempfile.TemporaryDirectory(prefix="arch-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64", metadata_arch="arm64")
            make_pack(source, "arm64")
            result = run_cli("--source-dir", source, "--sdk-root", base / "missing-sdk")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("platform/arch mismatch", result.stderr)

        requirements = requirement_lines()
        self.assertTrue(requirements)
        omitted = package_name_of(requirements[0])
        with tempfile.TemporaryDirectory(prefix="dep-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64", omit_dependency=omitted)
            make_pack(source, "arm64")
            sdk = base / "sdk"
            (sdk / "offline").mkdir(parents=True)
            result = run_cli("--source-dir", source, "--sdk-root", sdk)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing required python dependencies", result.stderr)
            self.assertIn(omitted, result.stderr)

        with tempfile.TemporaryDirectory(prefix="sum-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64", sidecar_digest="0" * 64)
            make_pack(source, "arm64")
            sdk = base / "sdk"
            (sdk / "offline").mkdir(parents=True)
            result = run_cli("--source-dir", source, "--sdk-root", sdk)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("checksum mismatch", result.stderr)

    def test_verify_pack_rejects_old_python_and_requires_sidecar(self):
        current = manifest_payload()["python"]["version"]
        old = "3.8.18" if current != "3.8.18" else "3.8.17"
        with tempfile.TemporaryDirectory(prefix="verify-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            good, _ = make_pack(base, "amd64")
            result = run_cli("--verify-pack", good, "--arch", "amd64")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("PASS", result.stdout)

            stale, _ = make_pack(base / "stale", "amd64", version=old)
            result = run_cli("--verify-pack", stale, "--arch", "amd64")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("python version mismatch", result.stderr)

            no_sidecar, _ = make_pack(base / "nosum", "amd64", sidecar=False)
            result = run_cli("--verify-pack", no_sidecar, "--arch", "amd64")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("checksum sidecar is missing", result.stderr)

    def test_apply_rolls_back_all_files_on_commit_failure(self):
        module = load_script()
        with tempfile.TemporaryDirectory(prefix="rollback-", dir=str(TEMP_ROOT)) as folder:
            base = Path(folder)
            source = base / "dist"
            make_pack(source, "amd64")
            make_pack(source, "arm64")
            sdk_root = base / "sdk-root"
            targets = []
            for arch in ("amd64", "arm64"):
                path = sdk_root / "offline" / "supplement-prebuilt" / arch / PACK_NAMES[arch]
                seed_target(path)
                targets.append(path)
            originals = {path: path.read_bytes() for path in targets}
            sidecars = {path: Path(str(path) + ".sha256") for path in targets}
            original_sidecars = {path: sidecar.read_text(encoding="utf-8")
                                 for path, sidecar in sidecars.items()}

            real_replace = module.os.replace
            state = {"calls": 0}

            def flaky_replace(source_path, destination_path):
                state["calls"] += 1
                if state["calls"] == 3:
                    raise OSError("injected commit failure")
                return real_replace(source_path, destination_path)

            stderr = io.StringIO()
            with mock.patch.object(module.os, "replace", side_effect=flaky_replace):
                with contextlib.redirect_stderr(stderr):
                    code = module.main(["--source-dir", str(source), "--sdk-root", str(sdk_root),
                                        "--apply"])
            self.assertEqual(code, 2)
            self.assertIn("rolled back", stderr.getvalue())
            for path in targets:
                self.assertEqual(path.read_bytes(), originals[path])
                self.assertEqual(sidecars[path].read_text(encoding="utf-8"),
                                 original_sidecars[path])
            self.assertEqual([path for path in base.rglob(".sync-*")], [])

    def test_build_sh_checks_consumed_pack_before_packaging(self):
        build = (ROOT / "packaging" / "gitea" / "ci" / "build.sh").read_text(encoding="utf-8")
        verify_at = build.index("sync-linux-supplements.py")
        pack_at = build.index("builders/pack-portable.sh")
        self.assertIn("--verify-pack", build)
        self.assertLess(verify_at, pack_at)


if __name__ == "__main__":
    unittest.main()
