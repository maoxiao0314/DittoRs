"""Exercise the release contract without using a working profile or shipping real binaries."""

import hashlib
import json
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
    def test_scoop_uses_the_portable_profile(self):
        manifest = json.loads((ROOT / "bucket/dittors.json").read_text())
        self.assertEqual(manifest["homepage"], "https://github.com/maoxiao0314/DittoRs")
        self.assertEqual(manifest["checkver"], "github")
        self.assertEqual(manifest["persist"], "data")
        self.assertEqual(manifest["extract_dir"], "DittoRs")
        self.assertEqual(manifest["bin"], ["dittors.exe", "dittors-cli.exe"])
        self.assertEqual(manifest["shortcuts"], [["dittors.exe", "DittoRs"]])
        update = manifest["autoupdate"]
        self.assertEqual(update["hash"]["url"], "$url.sha256")
        template = update["architecture"]["64bit"]["url"]
        url = template.replace("$version", manifest["version"])
        package = manifest["architecture"]["64bit"]
        self.assertEqual(package["url"], url)
        self.assertRegex(package["hash"], r"^[0-9a-f]{64}$")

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

    def test_scoop_update_verifies_zip_and_checksums_before_writing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/update_scoop.py"
            bucket = root / "bucket/dittors.json"
            script.parent.mkdir()
            bucket.parent.mkdir()
            shutil.copyfile(ROOT / "scripts/update_scoop.py", script)
            shutil.copyfile(ROOT / "bucket/dittors.json", bucket)
            before = bucket.read_bytes()
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
            package = root / "dittors-v1.2.3-x86_64-pc-windows-msvc.zip"
            sums = root / "SHA256SUMS.txt"
            sidecar = root / f"{package.name}.sha256"
            verify = [sys.executable, str(script), "--dist", str(root)]

            def build(*extra):
                with ZipFile(package, "w") as archive:
                    for name in ["dittors.exe", "dittors-cli.exe", *extra]:
                        archive.writestr(f"DittoRs/{name}", b"")
                digest = hashlib.sha256(package.read_bytes()).hexdigest()
                line = f"{digest}  {package.name}\n"
                sums.write_text(line)
                sidecar.write_text(line)
                return digest

            def rejected():
                result = subprocess.run([*verify, "--write"], capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(bucket.read_bytes(), before)

            build()
            rejected()
            for extra in (
                "data/history.db", "Data/history.db", "data", "docs/../data/config.toml",
                "data\\history.db", "DITTORS.EXE", "data./other", "docs/file:ads",
            ):
                with self.subTest(extra=extra):
                    build("portable.flag", extra)
                    rejected()
            build("portable.flag")
            package.write_bytes(b"damaged")
            rejected()
            build("portable.flag")
            sums.write_text(sums.read_text() * 2)
            rejected()
            build("portable.flag")
            sidecar.write_text("0" * 64 + f"  {package.name}\n")
            rejected()

            digest = build("portable.flag")
            verified = subprocess.run(verify, check=True, capture_output=True, text=True)
            self.assertEqual(verified.stdout.strip(), f"Scoop 1.2.3  {digest}  {package.name}")
            self.assertEqual(bucket.read_bytes(), before)
            subprocess.run([*verify, "--write"], check=True, capture_output=True)
            updated = json.loads(bucket.read_text())
            self.assertEqual(updated["version"], "1.2.3")
            actual = updated["architecture"]["64bit"]
            self.assertEqual(actual["hash"], digest)
            self.assertEqual(actual["url"], f"{updated['homepage']}/releases/download/v1.2.3/{package.name}")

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
                "assets/screenshots/demo.gif",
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
                self.assertEqual(archive.read("DittoRs/portable.flag"), b"")
            digest = hashlib.sha256(package.read_bytes()).hexdigest()
            self.assertEqual(
                (dist / "SHA256SUMS.txt").read_bytes(),
                f"{digest}  {package.name}\n".encode(),
            )
            sidecar = dist / f"{package.name}.sha256"
            self.assertEqual(sidecar.read_bytes(), (dist / "SHA256SUMS.txt").read_bytes())

            alternate = root / "custom output"
            alternate.mkdir()
            for exe in ("dittors.exe", "dittors-cli.exe"):
                (alternate / exe).write_bytes(b"custom")
            other = root / "other dist"
            subprocess.run(
                [*command, tag, "--bin-dir", alternate, "--dist", other],
                stdout=subprocess.PIPE,
                check=True,
            )
            self.assertEqual(hashlib.sha256(package.read_bytes()).hexdigest(), digest)
            with ZipFile(other / package.name) as archive:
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
                if shutil.which("pwsh"):
                    subprocess.run(
                        [
                            "pwsh", "-NoProfile", "-File", str(ROOT / "scripts/New-WinGetManifest.ps1"),
                            "-Version", version, "-ReleaseDir", str(dist), "-OutputRoot", str(root / "winget"),
                        ],
                        check=True,
                    )
                    folder = root / "winget/manifests/m/maoxiao0314/DittoRs" / version
                    installer = (folder / "maoxiao0314.DittoRs.installer.yaml").read_text()
                    self.assertIn(f"InstallerSha256: {digest.upper()}", installer)


if __name__ == "__main__":
    unittest.main()
