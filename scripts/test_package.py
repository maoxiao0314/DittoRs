"""Exercise the release contract without using a working profile or shipping real binaries."""

import hashlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile


class PackageTest(unittest.TestCase):
    def test_portable_release(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/package.py"
            script.parent.mkdir()
            shutil.copyfile(Path(__file__).with_name("package.py"), script)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.1.0"\n')
            release = root / "target/x86_64-pc-windows-msvc/release"
            release.mkdir(parents=True)
            files = [
                "dittors.exe",
                "dittors-cli.exe",
                "LICENSE",
                "README.md",
                "README_zh.md",
                "CHANGELOG.md",
                "docs/windows-config.example.toml",
                "assets/screenshots/quick-paste-dark.png",
                "assets/screenshots/quick-paste-light.png",
            ]
            for name in files:
                path = (release if name.endswith(".exe") else root) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(name.encode())
            (release / "history.db").touch()
            (root / "assets/screenshots/private.png").touch()

            command = [sys.executable, str(script), "--zip-only", "--tag"]
            mismatch = subprocess.run([*command, "v0.1.1"], capture_output=True)
            self.assertNotEqual(mismatch.returncode, 0)
            self.assertIn(b"does not match v0.1.0", mismatch.stderr)
            dist = root / "target/dist"
            self.assertFalse(dist.exists())

            subprocess.run([*command, "v0.1.0"], stdout=subprocess.PIPE, check=True)
            package = dist / "dittors-v0.1.0-x86_64-pc-windows-msvc.zip"
            with ZipFile(package) as archive:
                self.assertCountEqual(
                    archive.namelist(),
                    [f"DittoRS/{name}" for name in [*files, "portable.flag"]],
                )
                for name in files:
                    self.assertEqual(archive.read(f"DittoRS/{name}"), name.encode())
            digest = hashlib.sha256(package.read_bytes()).hexdigest()
            self.assertEqual(
                (dist / "SHA256SUMS.txt").read_bytes(),
                f"{digest}  {package.name}\n".encode(),
            )


if __name__ == "__main__":
    unittest.main()
