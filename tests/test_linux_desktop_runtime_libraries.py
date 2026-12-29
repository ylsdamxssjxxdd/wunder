import subprocess
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
HELPER = ROOT / "builders/linux-desktop-runtime-libs.sh"
BUILDERS = (
    ROOT / "builders/build-linux-arm64-desktop.sh",
    ROOT / "builders/build-linux-desktop-native.sh",
)


class LinuxDesktopRuntimeLibrariesTest(unittest.TestCase):
    def is_glibc(self, path):
        return subprocess.run(
            ["bash", "-c", 'source "$1" && wunder_linux_is_glibc_runtime_library "$2"', "_", str(HELPER), path],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        ).returncode == 0

    def test_filters_glibc_by_file_name_across_library_roots(self):
        names = (
            "libc.so.6",
            "libm.so.6",
            "libmvec.so.1",
            "libpthread.so.0",
            "libdl.so.2",
            "librt.so.1",
            "libanl.so.1",
            "libresolv.so.2",
            "libnsl.so.1",
            "libnss_files.so.2",
            "libutil.so.1",
            "libBrokenLocale.so.1",
            "libthread_db.so.1",
            "libc_malloc_debug.so.0",
            "ld-linux-aarch64.so.1",
            "ld-2.28.so",
        )
        roots = ("/lib64", "/usr/lib64", "/lib/aarch64-linux-gnu", "/usr/lib/aarch64-linux-gnu")
        for root in roots:
            for name in names:
                with self.subTest(path=f"{root}/{name}"):
                    self.assertTrue(self.is_glibc(f"{root}/{name}"))

    def test_keeps_non_glibc_runtime_libraries(self):
        for path in (
            "/usr/lib64/libgcc_s.so.1",
            "/usr/lib64/libstdc++.so.6",
            "/usr/lib/aarch64-linux-gnu/libasound.so.2",
            "/usr/lib/aarch64-linux-gnu/libbz2.so.1.0",
            "/usr/lib/aarch64-linux-gnu/libX11.so.6",
            "/usr/lib/aarch64-linux-gnu/libcrypt.so.1",
        ):
            with self.subTest(path=path):
                self.assertFalse(self.is_glibc(path))

    def test_offline_builders_source_filter_and_enforce_archive_gate(self):
        for builder in BUILDERS:
            with self.subTest(builder=builder.name):
                text = builder.read_text(encoding="utf-8")
                self.assertIn('source "$repo_root/builders/linux-desktop-runtime-libs.sh"', text)
                self.assertIn("wunder_linux_is_glibc_runtime_library", text)
                self.assertIn("glibc runtime library must not be bundled", text)


if __name__ == "__main__":
    unittest.main()
