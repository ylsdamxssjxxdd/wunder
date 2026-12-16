"""Windows component fingerprints and opt-in isolated NSIS installation tests.

WUNDER_TEST_NSIS_WINE=1 xvfb-run -a python3 -B tests/test_windows_installer.py
"""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "packaging/windows/scripts/build_windows_installer.py"
SPEC = importlib.util.spec_from_file_location("build_windows_installer", str(SCRIPT))
INSTALLER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALLER)


class WindowsInstallerTest(unittest.TestCase):
    def setUp(self):
        (ROOT / "temp").mkdir(exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=str(ROOT / "temp"))
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.source = self.work / "supplement"
        self.component = self.source / "opt/rg"
        self.component.mkdir(parents=True)
        (self.component / "rg.exe").write_bytes(b"entry")
        self.extra = self.component / "extra.txt"
        self.extra.write_bytes(b"abc")

    def test_identity_tracks_paths_and_bytes_not_mtime_or_creation_order(self):
        original = INSTALLER.component_identity(self.component, "rg")
        self.assertEqual(original[1:], ("rg.exe", 5, 8))
        other = self.work / "other"
        other.mkdir()
        (other / "extra.txt").write_bytes(b"abc")
        (other / "rg.exe").write_bytes(b"entry")
        os.utime(other / "rg.exe", (1000000000, 1000000000))
        self.assertEqual(INSTALLER.component_identity(other, "rg"), original)
        self.extra.write_bytes(b"abd")
        self.assertNotEqual(INSTALLER.component_identity(self.component, "rg")[0], original[0])
        self.extra.write_bytes(b"abc")
        self.extra.rename(self.component / ".extra")
        self.assertNotEqual(INSTALLER.component_identity(self.component, "rg")[0], original[0])

    def test_rejects_packaged_install_stamp(self):
        (self.component / ".Wunder-Install.sha256").touch()
        with self.assertRaisesRegex(RuntimeError, "reserved installer marker"):
            INSTALLER.component_identity(self.component, "rg")

    @unittest.skipUnless(sys.platform == "linux" and os.getenv("WUNDER_TEST_NSIS_WINE") == "1",
                         "requires NSIS and Wine in an isolated display")
    def test_install_upgrade_and_scoped_repair(self):
        compiler = INSTALLER.find_makensis("", ROOT)
        # Use a tiny, valid x86 executable for both core inputs. Never launch it.
        stub = self.work / "stub.exe"
        subprocess.run([compiler, "-V1", "-"], cwd=self.work, check=True,
                       input=b'Name "stub"\nOutFile "stub.exe"\nSection\nSectionEnd\n')
        archive = self.source / "opt/7zip"
        archive.mkdir()
        (archive / "7z.exe").write_bytes(b"archive")
        prefix = self.work / "wine"
        # Initialize the disposable prefix separately. No Mono/Gecko downloads
        # or host desktop integration are needed for the native NSIS fixture.
        env = dict(os.environ, WINEPREFIX=str(prefix), HOME=str(self.work), WINEDEBUG="-all",
                   WINEDLLOVERRIDES="mscoree,mshtml,winemenubuilder.exe=")
        self.addCleanup(subprocess.run, ["wineserver", "-k", "-w"], env=env, timeout=15)
        subprocess.run(["wineboot", "-i"], env=env, check=True, timeout=60)
        home = prefix / "drive_c/fixture"
        output = self.work / "out"

        def build():
            subprocess.run([sys.executable, "-B", str(SCRIPT), "--desktop", str(stub),
                            "--cli", str(stub), "--supplement", str(self.source),
                            "--stage-dir", str(self.work / "stage"), "--output-dir", str(output)],
                           check=True, stdout=subprocess.DEVNULL)
            manifest = json.loads(next(output.glob("*.manifest.json")).read_text(encoding="utf-8"))
            hashes = {item["name"]: item["sha256"] for item in manifest["components"]}
            self.assertEqual(hashes["rg"], INSTALLER.component_identity(self.component, "rg")[0])
            return output / manifest["installer"]["file"]

        def install(*options):
            timing = home / "logs/installer-timing.log"
            timing.unlink(missing_ok=True)
            try:
                subprocess.run(["wine", str(exe), "/S", r"/DIR=C:\fixture", *options],
                               env=env, check=True, timeout=30)
            except subprocess.SubprocessError as error:
                detail = timing.read_text(encoding="ascii") if timing.exists() else "no timing log"
                self.fail(f"{error}: {detail}")
            log = timing.read_text(encoding="ascii")
            self.assertRegex(log, r"uninstaller done \d+ ms\n")
            self.assertRegex(log, r"total done \d+ ms\n$")
            return log

        exe = build()
        self.assertIn("rg installed ", install())
        rg = home / "opt/rg"
        sentinel = rg / "local.txt"
        sentinel.touch()
        log = install()
        for name in ("desktop", "cli", "rg", "7zip"):
            self.assertIn(name + " skipped ", log)
        self.assertTrue(sentinel.exists())

        self.extra.write_bytes(b"abd")
        exe = build()
        log = install()
        self.assertIn("rg installed ", log)
        self.assertIn("7zip skipped ", log)
        self.assertFalse(sentinel.exists())
        self.assertEqual((rg / "extra.txt").read_bytes(), b"abd")

        (rg / "rg.exe").unlink()
        self.assertIn("rg installed ", install("/TASKS=rg"))
        (rg / ".wunder-install.sha256").unlink()
        self.assertIn("rg installed ", install("/TASKS=rg"))
        (rg / "extra.txt").unlink()
        keep = home / "opt/7zip/local.txt"
        keep.touch()
        log = install("/REPAIR", "/TASKS=rg")
        self.assertIn("rg repaired ", log)
        self.assertNotIn("begin 7zip", log)
        self.assertEqual((rg / "extra.txt").read_bytes(), b"abd")
        self.assertTrue(keep.exists())
        inventory = (home / "bin/wunder-install-components.txt").read_text(encoding="ascii")
        self.assertCountEqual(inventory.split(","), ["rg", "7zip"])


if __name__ == "__main__":
    unittest.main()
