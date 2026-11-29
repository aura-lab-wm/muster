"""Tests for scripts/package-cli.py. Run: python3 -m unittest scripts/test_package_cli.py

They pack stand-in binaries (shell scripts) with --no-build, so they run on macOS and Linux.
The Windows (.zip) path is checked for naming and contents only; running its binaries is not tested.
"""
import importlib.util
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "package-cli.py"
spec = importlib.util.spec_from_file_location("package_cli", SCRIPT)
pc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pc)

TARGET = "aarch64-apple-darwin"


def fake_bins(folder: Path, target: str, version: str = "1.0.0", body: str | None = None) -> None:
    body = body or f'echo "muster {version}"'
    for name in pc.BINARIES:
        p = folder / pc.exe(name, target)
        p.write_text(f"#!/bin/sh\n{body}\n")
        p.chmod(0o755)


class PackageCliTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)
        self.bins = self.tmp / "bins"
        self.out = self.tmp / "out"
        self.bins.mkdir()

    def tearDown(self):
        self._tmp.cleanup()

    def run_cli(self, *extra):
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--no-build", "--bin-dir", str(self.bins),
             "--out-dir", str(self.out), *extra],
            capture_output=True, text=True,
        )

    @unittest.skipIf(os.name == "nt", "stand-in binaries are shell scripts")
    def test_tar_gz_contents_checksum_and_smoke(self):
        fake_bins(self.bins, TARGET, "1.2.3")
        r = self.run_cli("--target", TARGET, "--version", "v1.2.3")
        self.assertEqual(r.returncode, 0, r.stderr)
        archive = self.out / f"muster-1.2.3-{TARGET}.tar.gz"
        with tarfile.open(archive) as tar:
            names = sorted(tar.getnames())
            modes = {m.name: m.mode for m in tar.getmembers()}
        folder = f"muster-1.2.3-{TARGET}"
        self.assertEqual(
            names, sorted(f"{folder}/{n}" for n in ("muster", "partita", "aura", "LICENSE", "README.txt"))
        )
        self.assertEqual(modes[f"{folder}/muster"], 0o755)
        sums = (self.out / f"SHA256SUMS-cli-{TARGET}.txt").read_text()
        self.assertEqual(sums, f"{pc.sha256_file(archive)}  {archive.name}\n")
        self.assertIn("muster: muster 1.2.3", r.stdout)

    @unittest.skipIf(os.name == "nt", "stand-in binaries are shell scripts")
    def test_archive_is_reproducible(self):
        fake_bins(self.bins, TARGET)
        self.assertEqual(self.run_cli("--target", TARGET, "--version", "1.0.0").returncode, 0)
        first = pc.sha256_file(self.out / f"muster-1.0.0-{TARGET}.tar.gz")
        self.assertEqual(self.run_cli("--target", TARGET, "--version", "1.0.0").returncode, 0)
        self.assertEqual(first, pc.sha256_file(self.out / f"muster-1.0.0-{TARGET}.tar.gz"))

    @unittest.skipIf(os.name == "nt", "stand-in binaries are shell scripts")
    def test_smoke_test_rejects_a_broken_binary(self):
        fake_bins(self.bins, TARGET, body="exit 3")
        r = self.run_cli("--target", TARGET, "--version", "1.0.0")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("smoke test", r.stderr)

    @unittest.skipIf(os.name == "nt", "stand-in binaries are shell scripts")
    def test_smoke_test_rejects_another_version(self):
        fake_bins(self.bins, TARGET, "0.1.0")
        r = self.run_cli("--target", TARGET, "--version", "1.0.0")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("muster 0.1.0", r.stderr)

    @unittest.skipIf(os.name == "nt", "stand-in binaries are shell scripts")
    def test_smoke_test_rejects_wrong_program_name(self):
        fake_bins(self.bins, TARGET, body='echo "other 1.0"')
        r = self.run_cli("--target", TARGET, "--version", "1.0.0")
        self.assertNotEqual(r.returncode, 0)

    def test_missing_binary_fails(self):
        r = self.run_cli("--target", TARGET, "--version", "1.0.0")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("binary not found", r.stderr)

    def test_bad_version_fails(self):
        fake_bins(self.bins, TARGET)
        r = self.run_cli("--target", TARGET, "--version", "1.2")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("Invalid release version", r.stderr)

    def test_windows_target_makes_a_zip_of_exe_files(self):
        target = "x86_64-pc-windows-msvc"
        for name in pc.BINARIES:
            (self.bins / f"{name}.exe").write_bytes(b"MZ")
        members = [(f"{n}.exe", b"MZ", 0o755) for n in pc.BINARIES]
        self.out.mkdir()
        archive = self.out / "x.zip"
        pc.pack_zip(archive, "f", members)
        with zipfile.ZipFile(archive) as z:
            self.assertEqual(sorted(z.namelist()), ["f/aura.exe", "f/muster.exe", "f/partita.exe"])
        self.assertEqual(pc.exe("muster", target), "muster.exe")
        self.assertTrue(pc.is_windows(target))

    def test_default_version_is_the_desktop_config_version(self):
        conf = pc.ROOT / "apps/desktop/tauri.conf.json"
        self.assertEqual(pc.read_version(conf), json.loads(conf.read_text())["version"].strip())
        pc.clean_version(pc.read_version(conf))


if __name__ == "__main__":
    unittest.main()
