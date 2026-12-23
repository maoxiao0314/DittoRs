"""Exercise the release contract without using a working profile or shipping real binaries."""

import hashlib
import json
import os
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import urlsplit
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]


def pe(machine):
    return b"MZ".ljust(60, b"\0") + (64).to_bytes(4, "little") + b"PE\0\0" + machine.to_bytes(2, "little")


def links(markdown):
    yield from re.findall(r"\]\(\s*([^\s)]+)", markdown)
    yield from re.findall(r"""(?:src|srcset|href)=["']([^"']+)""", markdown)
    yield from re.findall(r"(?m)^\[.+?\]:\s+(\S+)", markdown)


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
        self.assertEqual(product.find("{*}MajorUpgrade").get("AllowSameVersionUpgrades"), "yes")
        install = product.find(
            ".//{*}Directory[@Id='LocalAppDataFolder']/{*}Directory[@Name='Programs']"
            "/{*}Directory[@Id='INSTALLDIR']"
        )
        self.assertEqual(install.get("Name"), "DittoRS")
        self.assertEqual(install.find(".//{*}Shortcut").get("Name"), "DittoRs")

    def test_installer_uses_the_application_icon(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        prop = product.find("{*}Property[@Id='ARPPRODUCTICON']")
        self.assertIsNotNone(prop)
        icon = product.find(f"{{*}}Icon[@Id='{prop.get('Value')}']")
        self.assertIsNotNone(icon)
        self.assertEqual(icon.get("SourceFile"), "assets/dittors.ico")
        self.assertEqual((ROOT / icon.get("SourceFile")).read_bytes()[:4], b"\0\0\1\0")

    def test_release_document_links_in_zip_and_installer(self):
        with (ROOT / "Cargo.toml").open("rb") as manifest:
            package = tomllib.load(manifest)["workspace"]["package"]
        tag = "v" + package["version"]
        prefix = f"{package['repository']}/blob/{tag}/"
        installer = ET.parse(ROOT / "scripts/dittors.wxs")
        installed = {node.get("Source") for node in installer.findall(".//{*}File")}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for exe in ("dittors.exe", "dittors-cli.exe"):
                (root / exe).write_bytes(pe(0x8664))
            subprocess.run(
                [sys.executable, str(ROOT / "scripts/package.py"), "--zip-only",
                 "--bin-dir", directory, "--dist", directory, "--tag", tag],
                check=True, capture_output=True,
            )
            with ZipFile(next(root.glob("*.zip"))) as archive:
                shipped = {path.removeprefix("DittoRs/") for path in archive.namelist()}
                self.assertEqual(installed, shipped - {"portable.flag"})
                self.assertFalse(any(name.startswith("assets/") for name in shipped))
                for path in sorted(shipped):
                    if not path.endswith(".md"):
                        continue
                    source = (ROOT / path).read_text(encoding="utf-8")
                    result = archive.read("DittoRs/" + path).decode("utf-8")
                    for before, after in zip(links(source), links(result), strict=True):
                        with self.subTest(document=path, target=before):
                            url = urlsplit(before)
                            if url.scheme or url.netloc or not url.path:
                                self.assertEqual(after, before)
                                continue
                            target = posixpath.normpath(
                                posixpath.join(posixpath.dirname(path), url.path)
                            )
                            if target in installed:
                                self.assertEqual(after, before)
                                self.assertIn("DittoRs/" + target, archive.namelist())
                            else:
                                self.assertTrue((ROOT / target).is_file())
                                base = prefix
                                if target.startswith("assets/screenshots/"):
                                    base = f"https://raw.githubusercontent.com/maoxiao0314/DittoRs/{tag}/"
                                self.assertEqual(after, base + target + before[len(url.path):])

    def test_scoop_update_verifies_zip_and_checksums_before_writing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts/update_scoop.py"
            bucket = root / "bucket/dittors.json"
            script.parent.mkdir()
            bucket.parent.mkdir()
            shutil.copyfile(ROOT / "scripts/update_scoop.py", script)
            shutil.copyfile(ROOT / "scripts/package.py", root / "scripts/package.py")
            old = json.loads((ROOT / "bucket/dittors.json").read_text())
            for part in (old, old["autoupdate"]):
                part["architecture"].pop("arm64", None)
            bucket.write_text(json.dumps(old))
            before = bucket.read_bytes()
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
            package = root / "dittors-v1.2.3-x86_64-pc-windows-msvc.zip"
            sums = root / "SHA256SUMS.txt"
            sidecar = root / f"{package.name}.sha256"
            verify = [sys.executable, str(script), "--dist", str(root)]

            def build(*extra):
                with ZipFile(package, "w") as archive:
                    for name in ["dittors.exe", "dittors-cli.exe", *extra]:
                        archive.writestr(f"DittoRs/{name}", pe(0x8664) if name.endswith(".exe") else b"")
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

            before = bucket.read_bytes()
            arm = root / package.name.replace("x86_64", "aarch64")
            arm_sidecar = root / f"{arm.name}.sha256"

            def add_arm(machine):
                with ZipFile(arm, "w") as archive:
                    archive.writestr("DittoRs/dittors.exe", pe(machine))
                    archive.writestr("DittoRs/dittors-cli.exe", pe(0xAA64))
                    archive.writestr("DittoRs/portable.flag", b"")
                arm_hash = hashlib.sha256(arm.read_bytes()).hexdigest()
                arm_sidecar.write_text(f"{arm_hash}  {arm.name}\n")
                sums.write_text(sidecar.read_text() + arm_sidecar.read_text())
                return arm_hash

            add_arm(0x8664)
            rejected()
            add_arm(0xAA64)
            arm_sidecar.write_text("")
            rejected()
            add_arm(0xAA64)
            sums.write_text(sidecar.read_text())
            rejected()
            arm_hash = add_arm(0xAA64)
            subprocess.run([*verify, "--write"], check=True, capture_output=True)
            dual = json.loads(bucket.read_text())
            self.assertEqual(dual["architecture"]["64bit"], actual)
            self.assertEqual(dual["architecture"]["arm64"]["hash"], arm_hash)
            template = dual["autoupdate"]["architecture"]["arm64"]["url"]
            self.assertEqual(template.replace("$version", "1.2.3"), dual["architecture"]["arm64"]["url"])
            before = bucket.read_bytes()
            arm.unlink()
            arm_sidecar.unlink()
            sums.write_text(sidecar.read_text())
            rejected()

    def test_multi_arch_release_checks_each_exe_and_hashes_both_packages(self):
        with (ROOT / "Cargo.toml").open("rb") as manifest:
            version = tomllib.load(manifest)["workspace"]["package"]["version"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dist = root / "dist"
            command = [sys.executable, str(ROOT / "scripts/package.py"), "--dist", str(dist),
                       "--bin-dir", str(root / "x64"), "--arm64-bin-dir", str(root / "arm64")]
            for arch in ("x64", "arm64"):
                (root / arch).mkdir()
                for exe in ("dittors.exe", "dittors-cli.exe"):
                    (root / arch / exe).write_bytes(pe(0x8664))
            (root / "arm64/dittors.exe").write_bytes(pe(0xAA64))
            result = subprocess.run([*command, "--zip-only"], capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"dittors-cli.exe", result.stderr)
            self.assertFalse(list(dist.glob("*")))
            (root / "arm64/dittors-cli.exe").write_bytes(pe(0xAA64))
            msi = os.environ.get("WIX") or shutil.which("candle.exe")
            if not msi:
                command.append("--zip-only")
            subprocess.run(command, check=True, capture_output=True)
            lines = (dist / "SHA256SUMS.txt").read_text().splitlines()
            self.assertEqual(len(lines), 4 if msi else 2)
            for cpu, arch in [("x86_64", "x64"), ("aarch64", "arm64")]:
                package = dist / f"dittors-v{version}-{cpu}-pc-windows-msvc.zip"
                with ZipFile(package) as archive:
                    self.assertIn("DittoRs/portable.flag", archive.namelist())
                    for exe in ("dittors.exe", "dittors-cli.exe"):
                        self.assertEqual(archive.read(f"DittoRs/{exe}"), (root / arch / exe).read_bytes())
                artifacts = [package]
                if msi:
                    artifacts.append(dist / f"DittoRs-{version}-windows-{arch}.msi")
                for item in artifacts:
                    line = f"{hashlib.sha256(item.read_bytes()).hexdigest()}  {item.name}"
                    self.assertIn(line, lines)
                    self.assertEqual((dist / f"{item.name}.sha256").read_text(), line + "\n")

            if msi and shutil.which("pwsh"):
                generate = [
                    "pwsh", "-NoProfile", "-File", str(ROOT / "scripts/New-WinGetManifest.ps1"),
                    "-Version", version, "-ReleaseDir", str(dist), "-OutputRoot", str(root / "winget"),
                ]
                subprocess.run(generate, check=True, capture_output=True)
                folder = root / "winget/manifests/m/maoxiao0314/DittoRs" / version
                manifest = (folder / "maoxiao0314.DittoRs.installer.yaml").read_text()
                for arch in ("x64", "arm64"):
                    self.assertIn(f"- Architecture: {arch}", manifest)
                    self.assertIn(f"DittoRs-{version}-windows-{arch}.msi", manifest)
                self.assertEqual(len(set(re.findall("ProductCode: (.+)", manifest))), 2)
                arm = dist / f"DittoRs-{version}-windows-arm64.msi"
                other = dist / f"DittoRs-{version}-windows-x64.msi"
                shutil.copyfile(other, arm)
                digest = hashlib.sha256(arm.read_bytes()).hexdigest()
                lines = [line for line in lines if not line.endswith(arm.name)]
                sums = dist / "SHA256SUMS.txt"
                sums.write_text("\n".join(lines + [f"{digest}  {arm.name}"]) + "\n")
                result = subprocess.run(generate, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"platform", result.stderr)
                sums.write_text("\n".join(lines) + "\n")
                self.assertNotEqual(subprocess.run(generate, capture_output=True).returncode, 0)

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
            ]
            for name in files:
                path = (release if name.endswith(".exe") else root) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(pe(0x8664) if name.endswith(".exe") else name.encode())
            (release / "history.db").touch()
            (root / "assets/screenshots").mkdir(parents=True)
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
                    expected = (release / name).read_bytes() if name.endswith(".exe") else name.encode()
                    self.assertEqual(archive.read(f"DittoRs/{name}"), expected)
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
                (alternate / exe).write_bytes(pe(0x8664) + b"custom")
            other = root / "other dist"
            subprocess.run(
                [*command, tag, "--bin-dir", alternate, "--dist", other],
                stdout=subprocess.PIPE,
                check=True,
            )
            self.assertEqual(hashlib.sha256(package.read_bytes()).hexdigest(), digest)
            with ZipFile(other / package.name) as archive:
                for exe in ("dittors.exe", "dittors-cli.exe"):
                    self.assertEqual(archive.read(f"DittoRs/{exe}"), pe(0x8664) + b"custom")

            if os.environ.get("WIX") or shutil.which("candle.exe"):
                shutil.copyfile(ROOT / "scripts/dittors.wxs", script.with_name("dittors.wxs"))
                shutil.copyfile(ROOT / "assets/dittors.ico", root / "assets/dittors.ico")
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
                    self.assertIn("MinimumOSVersion: 10.0.19045.0", installer)
                    self.assertIn("- Architecture: x64", installer)


if __name__ == "__main__":
    unittest.main()
