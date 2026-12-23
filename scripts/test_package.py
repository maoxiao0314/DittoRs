"""Exercise the release contract without using a working profile or shipping real binaries."""

import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]


class PackageTest(unittest.TestCase):
    def test_installer_keeps_the_v020_upgrade_identity(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        self.assertEqual(product.get("UpgradeCode"), "8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE")
        self.assertEqual(product.get("Id"), "*")
        self.assertEqual(product.get("Name"), "DittoRs")
        self.assertEqual(product.find("{*}Package").get("InstallScope"), "perUser")
        self.assertIsNotNone(product.find("{*}MajorUpgrade"))
        install = product.find(
            ".//{*}Directory[@Id='LocalAppDataFolder']/{*}Directory[@Name='Programs']"
            "/{*}Directory[@Id='INSTALLDIR']"
        )
        self.assertEqual(install.get("Name"), "DittoRS")
        self.assertEqual(install.find(".//{*}Shortcut").get("Name"), "DittoRs")

    def test_portable_release(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/package.py"
            script.parent.mkdir()
            shutil.copyfile(ROOT / "scripts/package.py", script)
            shutil.copyfile(ROOT / "Cargo.toml", root / "Cargo.toml")
            with (root / "Cargo.toml").open("rb") as manifest:
                version = tomllib.load(manifest)["workspace"]["package"]["version"]
            tag = f"v{version}"
            release = root / "target/release"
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
                "assets/screenshots/quick-paste-en-dark.png",
                "assets/screenshots/quick-paste-en-light.png",
            ]
            for name in files:
                path = (release if name.endswith(".exe") else root) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(name.encode())
            (release / "history.db").touch()
            (root / "assets/screenshots/private.png").touch()

            command = [sys.executable, str(script), "--zip-only", "--tag"]
            mismatch = subprocess.run([*command, f"{tag}-mismatch"], capture_output=True)
            self.assertNotEqual(mismatch.returncode, 0)
            self.assertIn(f"does not match {tag}".encode(), mismatch.stderr)
            dist = root / "target/dist"
            self.assertFalse(dist.exists())

            subprocess.run([*command, tag], stdout=subprocess.PIPE, check=True)
            package = dist / f"dittors-{tag}-x86_64-pc-windows-msvc.zip"
            with ZipFile(package) as archive:
                self.assertCountEqual(
                    archive.namelist(),
                    [f"DittoRs/{name}" for name in [*files, "portable.flag"]],
                )
                for name in files:
                    self.assertEqual(archive.read(f"DittoRs/{name}"), name.encode())
            digest = hashlib.sha256(package.read_bytes()).hexdigest()
            self.assertEqual(
                (dist / "SHA256SUMS.txt").read_bytes(),
                f"{digest}  {package.name}\n".encode(),
            )
            alternate = root / "custom output"
            alternate.mkdir()
            for exe in ("dittors.exe", "dittors-cli.exe"):
                (alternate / exe).write_bytes(b"custom")
            subprocess.run(
                [*command, tag, "--bin-dir", alternate],
                stdout=subprocess.PIPE,
                check=True,
            )
            with ZipFile(package) as archive:
                for exe in ("dittors.exe", "dittors-cli.exe"):
                    self.assertEqual(archive.read(f"DittoRs/{exe}"), b"custom")

            if os.environ.get("WIX") or shutil.which("candle.exe"):
                shutil.copyfile(ROOT / "scripts/dittors.wxs", script.with_name("dittors.wxs"))
                subprocess.run([sys.executable, str(script)], check=True)
                msi = dist / f"DittoRs-{version}-windows-x64.msi"
                with msi.open("rb") as installer:
                    digest = hashlib.file_digest(installer, "sha256").hexdigest()
                sums = (dist / "SHA256SUMS.txt").read_text().splitlines()
                self.assertEqual(len(sums), 2)
                self.assertIn(f"{digest}  {msi.name}", sums)


if __name__ == "__main__":
    unittest.main()
