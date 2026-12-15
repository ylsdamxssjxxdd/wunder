"""Regression tests for the Linux installer's supplement normalization."""

import contextlib
import importlib.util
import io
from pathlib import Path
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


if __name__ == "__main__":
    unittest.main()
