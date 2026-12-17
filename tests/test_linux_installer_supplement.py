"""Regression tests for the Linux installer's supplement normalization."""

import contextlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "packaging/linux/scripts/build_linux_installer.py"
SPEC = importlib.util.spec_from_file_location("build_linux_installer", str(SCRIPT))
INSTALLER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALLER)


class SupplementLinksTest(unittest.TestCase):
    def setUp(self):
        temp_root = ROOT / "temp"
        temp_root.mkdir(exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=str(temp_root))
        self.addCleanup(directory.cleanup)
        self.source = Path(directory.name) / "supplement.tar.gz"
        self.output = Path(directory.name) / "supplement.tar.xz"

    def make_archive(self, entries):
        with tarfile.open(str(self.source), "w:gz") as archive:
            for name, kind, body in entries:
                member = tarfile.TarInfo(name)
                member.type = kind
                if member.isfile():
                    member.size = len(body)
                    archive.addfile(member, io.BytesIO(body))
                else:
                    member.linkname = body
                    archive.addfile(member)

    def test_keeps_terminfo_sibling_alias(self):
        alias = "opt/python/share/terminfo/1/1178"
        target = "opt/python/share/terminfo/a/adm1178"
        self.make_archive([
            (alias, tarfile.SYMTYPE, "../a/adm1178"),
            (target, tarfile.REGTYPE, b"terminfo data"),
        ])
        result = INSTALLER.normalize_supplement(self.source, self.output)
        self.assertEqual(result["python"]["files"], 2)
        with tarfile.open(str(self.output), "r:xz") as archive:
            self.assertEqual(archive.getmember(alias).linkname, "../a/adm1178")
            with archive.extractfile(alias) as stream:
                self.assertEqual(stream.read(), b"terminfo data")

    def test_rejects_absolute_and_out_of_component_targets(self):
        name = "opt/python/lib/alias"
        for link in ("/lib/target", "../../git/bin/git", "dir/../target"):
            with self.subTest(link=link):
                self.assertIsNone(INSTALLER.safe_symlink_name(name, link))

    def test_rejects_member_below_non_directory_regardless_of_order(self):
        directory = "opt/python/lib"
        self.make_archive([
            (directory + "/alias", tarfile.SYMTYPE, "../target"),
            (directory, tarfile.SYMTYPE, "other"),
        ])
        error = io.StringIO()
        with contextlib.redirect_stderr(error), self.assertRaises(SystemExit):
            INSTALLER.normalize_supplement(self.source, self.output)
        self.assertIn("non-directory parent", error.getvalue())
        self.assertFalse(self.output.exists())
        self.assertFalse(self.output.with_suffix(".xz.tmp").exists())

    def test_identity_hashes_content_and_resolves_symlink_entry(self):
        entries = [
            ("opt/python/bin/python3", tarfile.SYMTYPE, "python3.13"),
            ("opt/python/bin/python3.13", tarfile.REGTYPE, b"python-binary"),
            ("opt/python/lib/data", tarfile.REGTYPE, b"data"),
        ]
        self.make_archive(entries)
        first = INSTALLER.normalize_supplement(self.source, self.output)["python"]
        self.assertEqual(first["entry"], "bin/python3")
        self.assertEqual(first["entryBytes"], len(b"python-binary"))
        self.assertEqual(len(first["sha256"]), 64)

        second_output = self.output.with_name("reordered.tar.xz")
        self.source = self.source.with_name("reordered.tar.gz")
        self.make_archive(list(reversed(entries)))
        second = INSTALLER.normalize_supplement(self.source, second_output)["python"]
        self.assertEqual(second["sha256"], first["sha256"])

    def test_rejects_reserved_install_marker(self):
        self.make_archive([
            ("opt/python/.wunder-install.sha256", tarfile.REGTYPE, b"spoofed"),
        ])
        error = io.StringIO()
        with contextlib.redirect_stderr(error), self.assertRaises(SystemExit):
            INSTALLER.normalize_supplement(self.source, self.output)
        self.assertIn("reserved installer marker", error.getvalue())


class InstallerSkipTest(unittest.TestCase):
    def setUp(self):
        temp_root = ROOT / "temp"
        temp_root.mkdir(exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=str(temp_root))
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.payload = self.root / "payload"
        self.payload.mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.install_dir = self.root / "install"
        self.desktop_archive = self.root / "desktop.tar.gz"
        with tarfile.open(str(self.desktop_archive), "w:gz") as archive:
            apprun = tarfile.TarInfo("AppRun")
            apprun.mode = 0o755
            apprun.size = len(b"#!/bin/sh\n")
            archive.addfile(apprun, io.BytesIO(b"#!/bin/sh\n"))
        (self.payload / "version").write_text("1.0.0\n", encoding="utf-8")
        (self.payload / "arch").write_text("x64\n", encoding="utf-8")
        (self.payload / "wunder-cli").write_text("cli\n", encoding="utf-8")
        shutil.copy2(str(self.desktop_archive), str(self.payload / "wunder-desktop.tar.gz"))
        shutil.copy2(
            str(ROOT / "packaging/linux/installer/install.sh"),
            str(self.payload / "install.sh"),
        )
        shutil.copy2(
            str(ROOT / "packaging/linux/installer/uninstall.sh"),
            str(self.payload / "uninstall.sh"),
        )
        self.publish_rg(b"rg-v1")

    def publish_rg(self, body):
        source = self.root / "supplement.tar.gz"
        normalized = self.root / "supplement.tar.xz"
        with tarfile.open(str(source), "w:gz") as archive:
            member = tarfile.TarInfo("opt/rg/bin/rg")
            member.mode = 0o755
            member.mtime = 1700000000
            member.size = len(body)
            archive.addfile(member, io.BytesIO(body))
        components = INSTALLER.normalize_supplement(source, normalized)
        shutil.copy2(str(normalized), str(self.payload / "supplement.tar.xz"))
        info = components["rg"]
        line = "rg|ripgrep|opt/rg|14|%s|%s|%s|%s|%s\n" % (
            info["bytes"],
            info["files"],
            info["sha256"],
            info["entry"],
            info["entryBytes"],
        )
        (self.payload / "components.txt").write_text(line, encoding="utf-8")

    def run_install(self, *extra):
        env = dict(os.environ)
        env["HOME"] = str(self.home)
        env["WUNDER_PAYLOAD_DIR"] = str(self.payload)
        result = subprocess.run(
            [
                "sh",
                str(self.payload / "install.sh"),
                "--home=" + str(self.install_dir),
                "--components=rg",
                "--no-desktop-entry",
                "--no-desktop-icon",
                "--no-progress",
            ]
            + list(extra),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if result.returncode != 0:
            self.fail("installer failed: %s\n%s" % (result.stdout, result.stderr))
        return result

    def test_skips_unchanged_component_and_reinstalls_after_change_or_repair(self):
        self.run_install()
        marker = self.install_dir / "opt/rg/.wunder-install.sha256"
        self.assertTrue(marker.is_file())
        sentinel = self.install_dir / "opt/rg/user-sentinel"
        sentinel.write_text("keep", encoding="utf-8")

        second = self.run_install()
        self.assertTrue(sentinel.exists(), "unchanged component should be skipped")
        self.assertIn("未变化已跳过", second.stdout)

        self.run_install("--repair")
        self.assertFalse(sentinel.exists(), "--repair must reinstall components")
        self.assertTrue(marker.is_file())

        sentinel.write_text("keep", encoding="utf-8")
        self.publish_rg(b"rg-v2")
        self.run_install()
        self.assertFalse(sentinel.exists(), "changed component identity must reinstall")
        self.assertEqual(
            (self.install_dir / "opt/rg/bin/rg").read_bytes(),
            b"rg-v2",
        )

    def test_reinstalls_when_entry_size_changes(self):
        self.run_install()
        sentinel = self.install_dir / "opt/rg/user-sentinel"
        sentinel.write_text("keep", encoding="utf-8")
        with (self.install_dir / "opt/rg/bin/rg").open("ab") as handle:
            handle.write(b"tampered")
        self.run_install()
        self.assertFalse(sentinel.exists())
        self.assertEqual(
            (self.install_dir / "opt/rg/bin/rg").read_bytes(),
            b"rg-v1",
        )


if __name__ == "__main__":
    unittest.main()
