"""Exercise the release contract without using a working profile or shipping real binaries."""

import configparser
import errno
import hashlib
import json
import os
import platform
import plistlib
import posixpath
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path
from unittest.mock import call, patch
from urllib.parse import urlsplit
from zipfile import ZipFile

import check_docs
import package
import package_macos

ROOT = Path(__file__).resolve().parents[1]


def pe(machine):
    return b"MZ".ljust(60, b"\0") + (64).to_bytes(4, "little") + b"PE\0\0" + machine.to_bytes(2, "little")


def links(markdown):
    yield from re.findall(r"\]\(\s*([^\s)]+)", markdown)
    yield from re.findall(r"""(?:src|srcset|href)=["']([^"']+)""", markdown)
    yield from re.findall(r"(?m)^\[.+?\]:\s+(\S+)", markdown)


class PackageTest(unittest.TestCase):
    def assert_licenses(self, payload):
        self.assertTrue(payload.startswith((ROOT / "LICENSE").read_bytes()))
        self.assertIn((ROOT / "assets/ocr/NOTICE.txt").read_bytes(), payload)
        self.assertIn((ROOT / "assets/ocr/LICENSE-2.0.txt").read_bytes(), payload)
        # The WiX license dialog uses the same text as the installed file.
        package.license_rtf(payload.decode("ascii")).encode("ascii")

    def test_bundled_model_matches_the_redistribution_notice(self):
        model = ROOT / "assets/ocr/ppocrv6-tiny.onnx"
        digest = hashlib.sha256(model.read_bytes()).hexdigest()
        self.assertIn(f"SHA-256: {digest}", (model.parent / "NOTICE.txt").read_text(encoding="ascii"))

    def test_markdown_paths_fragments_and_reference_definitions(self):
        contents = {
            "README.md": (
                "# Overview\n## 快速 `开始`\n## 快速 开始\n"
                "[setup](#快速-开始-1) [file](src.rs#L1-L2) [local][Guide]\n"
                '[guide]: <docs/Help page.md#%E8%AF%B4%E6%98%8E> "Read more"\n'
                '![img](a.png) <source srcset="a.png 1x, b.png 2x">\n'
                "`[mask][none]`\n```md\n# Hidden\n[missing](missing)\n```\n"
            ),
            "docs/Help page.md": "# 说明\n[home](../README.md#overview)\n",
            "src.rs": "a\nb\n",
            "a.png": "",
            "b.png": "",
        }
        with patch("builtins.print"):
            self.assertEqual(check_docs.check("test", contents, contents.__getitem__), 0)
            contents["README.md"] += (
                "[case](A.png) [hidden](#hidden) [range](src.rs#L3) [no][definition]\n"
            )
            contents.pop("b.png")
            self.assertEqual(check_docs.check("test", contents, contents.__getitem__), 5)

    @unittest.skipUnless((ROOT / ".git").exists(), "requires a Git checkout")
    def test_checkout_document_links(self):
        files, read = check_docs.repo_files(None)
        self.assertEqual(check_docs.check("checkout", files, read), 0)

    def test_package_resolves_only_the_current_tag_against_source(self):
        docs = {"docs/Guide.md": "# Rebuild\n"}
        repo = "https://github.com/a/b/blob/"
        remote = ((repo + "v1/",), docs, docs.__getitem__)
        packed = {"README.md": f"[current]({repo}v1/docs/Guide.md#rebuild) [old]({repo}v0/archive.md)"}
        with patch("builtins.print"):
            self.assertEqual(check_docs.check("package", packed, packed.__getitem__, remote), 0)
            packed["README.md"] += f" [broken]({repo}v1/docs/Guide.md#missing) [unshipped](docs/Guide.md)"
            self.assertEqual(check_docs.check("package", packed, packed.__getitem__, remote), 2)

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

    def test_quick_setup_and_msi_cannot_manage_the_same_profile_installation(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        search = product.find("{*}Property[@Id='QUICKINSTALLED']/{*}RegistrySearch")
        self.assertEqual(search.get("Root"), "HKCU")
        self.assertEqual(search.get("Name"), "UninstallString")
        self.assertIn("Installed OR NOT QUICKINSTALLED", [c.text for c in product.findall("{*}Condition")])
        setup = (ROOT / "scripts/dittors.iss").read_text(encoding="utf-8")
        self.assertIn("AppId=DittoRs.Quick\n", setup)
        self.assertTrue(search.get("Key").endswith(r"\Uninstall\DittoRs.Quick_is1"))
        self.assertIn(r"RegValueExists(HKCU64, 'Software\DittoRS', 'InstallDir')", setup)
        self.assertIn("PrivilegesRequired=lowest", setup)
        self.assertNotIn("[UninstallDelete]", setup)
        self.assertNotIn("[InstallDelete]", setup)

    def test_quick_setup_hashes_only_the_requested_architecture_and_checks_pe(self):
        with (ROOT / "Cargo.toml").open("rb") as f:
            version = tomllib.load(f)["workspace"]["package"]["version"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / "SHA256SUMS.txt"
            manifest.write_bytes(b"prior packages\n")
            for arch, machine in (("x64", 0x8664), ("arm64", 0xAA64)):
                name = f"DittoRs-{version}-windows-{arch}-setup.exe"
                args = ["package.py", "--bin-dir", tmp, "--dist", tmp, "--iscc", "ISCC.exe", "--setup-arch", arch]
                payload = pe(machine)
                (root / "dittors.exe").write_bytes(payload)
                (root / "dittors-cli.exe").write_bytes(pe(0))

                def compile_setup(cmd, cwd, check):
                    self.assertIn(f"/DArch={arch}", cmd)
                    self.assertIn(f"/DAppVersion={version}", cmd)
                    script = (cwd / "dittors.iss").read_text(encoding="utf-8-sig")
                    files = re.findall('^Source: "([^"]+)"', script, re.M)
                    self.assertEqual(set(files), {
                        "dittors.exe", "dittors-cli.exe", "LICENSE", "README.md",
                        "README_zh.md", "CHANGELOG.md", r"docs\windows-config.example.toml",
                    })
                    for file in files:
                        self.assertTrue((cwd / file.replace("\\", "/")).is_file())
                    self.assert_licenses((cwd / "LICENSE").read_bytes())
                    (cwd / name).write_bytes(payload)

                with patch.object(sys, "argv", args), patch("package.subprocess.run", side_effect=compile_setup) as iscc:
                    with self.assertRaisesRegex(SystemExit, "Expected PE machine"):
                        package.main()
                    iscc.assert_not_called()
                    (root / "dittors-cli.exe").write_bytes(payload)
                    package.main()
                    iscc.assert_called_once()
                self.assertEqual(manifest.read_bytes(), b"prior packages\n")
                self.assertEqual((root / name).read_bytes(), payload)
                self.assertEqual((root / (name + ".sha256")).read_bytes(),
                                 f"{hashlib.sha256(payload).hexdigest()}  {name}\n".encode())

    def test_installer_keeps_the_v020_upgrade_identity(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        self.assertEqual(product.get("UpgradeCode"), "8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE")
        self.assertEqual(product.get("Version"), "$(var.Version)")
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

    def test_failed_upgrade_can_roll_back_removal_of_the_previous_product(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        self.assertEqual(product.find("{*}MajorUpgrade").get("Schedule"), "afterInstallInitialize")
        self.assertIsNone(product.find(".//{*}Property[@Id='DISABLEROLLBACK']"))
        self.assertIsNone(product.find(".//{*}DisableRollback"))
        self.assertEqual(product.find("{*}Property[@Id='MSIRMSHUTDOWN']").get("Value"), "0")

    def test_secondary_volume_install_and_repair_have_exclusive_checked_routes(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        common = product.find("{*}SetProperty[@Id='SecondaryVolumeUI']")
        self.assertEqual((common.get("Sequence"), common.get("After")), ("ui", "CostFinalize"))
        for guard in ("UILevel = 5", "NOT DITTORSUPDATE", "NOT TRANSFORMS", "NOT PATCH",
                      "NOT ExplicitSetupOptions", "WindowsVolume AND PREVIOUSDIR",
                      "NOT (PREVIOUSDIR ~<< WindowsVolume)"):
            self.assertIn(guard, common.text)
        for event in product.findall(".//{*}Publish"):
            self.assertLessEqual(len(event.text or ""), 255, event.attrib)
        update = product.find(".//{*}Dialog[@Id='UpdateDlg']/{*}Control[@Id='Update']")
        route = update.find("{*}Publish[@Property='DittoRsVolumeUpdate']")
        self.assertEqual(route.text.strip(),
                         "SecondaryVolumeUI AND NOT Installed AND WIX_UPGRADE_DETECTED AND INSTALLDIR ~= PREVIOUSDIR")
        repair = product.find(".//{*}Publish[@Property='DittoRsVolumeRepair']")
        self.assertEqual((repair.get("Dialog"), repair.get("Control")), ("VerifyReadyDlg", "Repair"))
        self.assertEqual(" ".join(repair.text.split()),
                         'SecondaryVolumeUI AND Installed AND WixUI_InstallMode = "Repair" '
                         'AND OutOfDiskSpace <> 1 AND INSTALLDIR ~= PREVIOUSDIR')
        for event in (route, repair):
            self.assertEqual((event.get("Order"), event.get("Value")), ("1", "1"))
        sequence = product.find("{*}InstallUISequence")
        for element in ("ExecuteAction", "Show[@Dialog='ProgressDlg']"):
            self.assertEqual(sequence.find(f"{{*}}{element}").text,
                             "NOT DittoRsVolumeUpdate AND NOT DittoRsVolumeRepair")
        for name, after, flag, args in (
            ("ApplyOnSecondaryVolume", "ExecuteAction", "DittoRsVolumeUpdate", '/i "[OriginalDatabase]"'),
            ("RepairOnSecondaryVolume", "ApplyOnSecondaryVolume", "DittoRsVolumeRepair", "/fecmus [ProductCode]"),
        ):
            action = sequence.find(f"{{*}}Custom[@Action='{name}']")
            self.assertEqual((action.get("After"), action.text), (after, flag))
            command = product.find(f"{{*}}CustomAction[@Id='{name}']")
            self.assertEqual(command.get("Return"), "check")
            self.assertIn(f'"[SystemFolder]msiexec.exe" {args} /passive /norestart /le ', command.get("ExeCommand"))
            self.assertEqual("DITTORSUPDATE=1" in command.get("ExeCommand"), flag == "DittoRsVolumeUpdate")

    def test_installer_uses_the_application_icon(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        prop = product.find("{*}Property[@Id='ARPPRODUCTICON']")
        self.assertIsNotNone(prop)
        icon = product.find(f"{{*}}Icon[@Id='{prop.get('Value')}']")
        self.assertIsNotNone(icon)
        self.assertEqual(icon.get("SourceFile"), "assets/dittors.ico")
        self.assertEqual((ROOT / icon.get("SourceFile")).read_bytes()[:4], b"\0\0\1\0")

    def test_installer_owns_late_startup_without_deleting_other_run_entries(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        app = product.find(".//{*}Component[@Id='App']")
        self.assertIsNone(app.find("{*}Condition"))
        value = app.find("{*}RegistryValue[@Key='[StartupKey]']")
        self.assertEqual(value.get("Name"), "DittoRS")
        self.assertEqual(value.get("Value"), '"[INSTALLDIR]dittors.exe"')
        selector = product.find("{*}SetProperty[@Id='StartupKey']")
        self.assertEqual(selector.get("Value"), r"Software\Microsoft\Windows\CurrentVersion\Run")
        self.assertIn("EXISTINGRUN ~= InstalledExe", selector.text)
        self.assertIn("AUTOSTART = 1", selector.text)
        for key in product.findall(".//{*}RemoveRegistryKey"):
            self.assertEqual(key.get("Key"), r"Software\DittoRS\Installer")

    def test_installed_copy_has_a_separate_upgrade_route(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        event = product.find(".//{*}Publish[@Value='UpdateDlg']")
        self.assertEqual((event.get("Dialog"), event.get("Control")), ("WelcomeDlg", "Next"))
        self.assertGreater(int(event.get("Order")), 2)
        self.assertEqual(event.text.strip(), "NOT Installed AND WIX_UPGRADE_DETECTED AND PREVIOUSDIR")
        update = product.find(".//{*}Dialog[@Id='UpdateDlg']")
        checks = update.findall("{*}Control[@Type='CheckBox']")
        self.assertEqual([box.get("CheckBoxPropertyRef") for box in checks], ["LaunchAfterSetup"])
        self.assertIsNotNone(update.find(".//{*}Publish[@Event='EndDialog'][@Value='Return']"))
        guard = product.find("{*}Condition[@Message='!(loc.UpdateRequiresInstall)']")
        self.assertIn("NOT DITTORSUPDATE OR", guard.text)
        self.assertIn("PREVIOUSDIR AND WIX_UPGRADE_DETECTED", guard.text)

    def test_installer_wizard_and_per_user_options(self):
        product = ET.parse(ROOT / "scripts/dittors.wxs").find("{*}Product")
        props = {p.get("Id"): p.get("Value") for p in product.findall("{*}Property")}
        self.assertEqual(props["WIXUI_INSTALLDIR"], "INSTALLDIR")
        self.assertIsNotNone(product.find(".//{*}UIRef[@Id='WixUI_InstallDir']"))
        options = product.find(".//{*}Dialog[@Id='InstallOptionsDlg']")
        controls = options.findall("{*}Control[@Type='CheckBox']")
        self.assertCountEqual([node.get("Property") for node in controls],
                              ["AUTOSTART", "DESKTOPSHORTCUT", "LaunchAfterSetup"])
        for node in controls:
            self.assertIsNone(props.get(node.get("Property")))
            self.assertEqual(node.get("CheckBoxValue"), "1")
        sequence = product.find("{*}InstallUISequence")
        launch = sequence.find("{*}Custom[@Action='LaunchDittoRs']")
        self.assertEqual(launch.get("After"), "RepairOnSecondaryVolume")
        self.assertEqual(launch.text.strip(),
                         "UILevel = 5 AND LaunchAfterSetup = 1 AND NOT Installed AND NOT DITTORSUPDATE AND NOT REMOVE AND NOT PATCH")
        self.assertEqual(sequence.find("{*}Show[@Dialog='ExitDialog'][@OnExit='success']").text, "0")
        self.assertIsNone(product.find(".//{*}Publish[@Value='LaunchDittoRs']"))
        self.assertEqual(product.find(".//{*}Shortcut[@Id='Uninstall']").get("Arguments"), "/x [ProductCode]")
        self.assertFalse(product.findall(".//{*}RemoveFile"))
        for key, height in (("WixUIBannerBmp", 58), ("WixUIDialogBmp", 312)):
            asset = product.find(f"{{*}}WixVariable[@Id='{key}']").get("Value")
            self.assertIn(Path(asset).name, package.MSI_ASSETS)
            bmp = (ROOT / asset).read_bytes()
            self.assertEqual(bmp[:2], b"BM")
            self.assertEqual(int.from_bytes(bmp[18:22], "little"), 493)
            self.assertEqual(int.from_bytes(bmp[22:26], "little"), height)
        messages = ET.parse(ROOT / "scripts/dittors.wxl")
        for key in ("WelcomeDlgTitle", "LicenseAgreementDlgLicenseAcceptedCheckBox",
                    "InstallDirDlgTitle", "OptionsTitle", "Desktop", "Startup", "DataKept",
                    "VerifyReadyDlgInstallText", "VerifyReadyDlgRepairText", "SetupIncomplete", "Launch"):
            text = messages.find(f"{{*}}String[@Id='{key}']").text
            self.assertRegex(text, "[一-鿿]")
            text.encode("gbk")
        self.assertIn("will be kept", messages.find("{*}String[@Id='VerifyReadyDlgRemoveText']").text)
        self.assertEqual(package.license_rtf("a{b}\\c\nd").split("18 ")[1], r"a\{b\}\\c\par" + "\nd}")

    def assert_document_links(self, path, source, result, shipped, tag):
        prefix = f"https://github.com/maoxiao0314/DittoRs/blob/{tag}/"
        for before, after in zip(links(source), links(result), strict=True):
            with self.subTest(document=path, target=before):
                url = urlsplit(before)
                if url.scheme or url.netloc or not url.path:
                    self.assertEqual(after, before)
                    continue
                target = posixpath.normpath(
                    posixpath.join(posixpath.dirname(path), url.path)
                )
                if target in shipped:
                    self.assertEqual(after, before)
                else:
                    self.assertTrue((ROOT / target).is_file())
                    base = prefix
                    if target.startswith("assets/screenshots/"):
                        base = f"https://raw.githubusercontent.com/maoxiao0314/DittoRs/{tag}/"
                    self.assertEqual(after, base + target + before[len(url.path):])

    def test_rewrite_preserves_examples_and_rewrites_references(self):
        source = (
            "Use `[example](missing.md)` or [the guide][guide].\n"
            "~~~md\n[example](gone.md)\n~~~\n"
            '[guide]: <docs/my guide.md#中文> "Title"\n'
            "![preview](assets/screenshots/demo.gif)\n"
            "[local](README_zh.md#安装)\n"
        )
        with tempfile.TemporaryDirectory() as directory, patch.object(package, "ROOT", Path(directory)):
            root = Path(directory)
            stage = root / "out"
            stage.mkdir()
            (root / "README.md").write_text(source, encoding="utf-8")
            package.stage_markdown("README.md", stage, ("README_zh.md",), "https://github.com/a/b", "v1")
            self.assertEqual((stage / "README.md").read_text(encoding="utf-8"), source.replace(
                "docs/my guide.md", "https://github.com/a/b/blob/v1/docs/my%20guide.md"
            ).replace("assets/screenshots/", "https://raw.githubusercontent.com/a/b/v1/assets/screenshots/"))

    def test_release_document_links_in_zip_and_installer(self):
        with (ROOT / "Cargo.toml").open("rb") as manifest:
            package = tomllib.load(manifest)["workspace"]["package"]
        tag = "v" + package["version"]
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
                self.assert_licenses(archive.read("DittoRs/LICENSE"))
                for path in sorted(shipped):
                    if not path.endswith(".md"):
                        continue
                    source = (ROOT / path).read_text(encoding="utf-8")
                    result = archive.read("DittoRs/" + path).decode("utf-8")
                    self.assert_document_links(path, source, result, installed, tag)

    def test_macos_native_and_cross_targets_on_either_host(self):
        native = ROOT / "target/release"
        self.assertEqual(package_macos.build_dirs("arm64"), {
            "arm64": native, "x86_64": ROOT / "target/x86_64-apple-darwin/release",
        })
        self.assertEqual(package_macos.build_dirs("x86_64"), {
            "arm64": ROOT / "target/aarch64-apple-darwin/release", "x86_64": native,
        })
        with self.assertRaisesRegex(SystemExit, "Unsupported Mac build host"):
            package_macos.build_dirs("unknown")

    def test_macos_agent_bundle_and_versioned_documents(self):
        with (ROOT / "Cargo.toml").open("rb") as manifest:
            package = tomllib.load(manifest)["workspace"]["package"]
        version = package["version"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("dittors", "dittors-cli", "config.toml", "icon.icns"):
                (root / name).write_bytes(name.encode())
            app = package_macos.stage_app(root, root, root / "icon.icns", version, package["repository"])
            self.assertEqual(app.name, "DittoRs.app")
            contents = app / "Contents"
            resources = contents / "Resources"
            docs = {"LICENSE", "README.md", "README_zh.md"}
            self.assertEqual(
                {p.relative_to(contents).as_posix() for p in contents.rglob("*") if p.is_file()},
                {"Info.plist", "MacOS/dittors", "MacOS/dittors-cli", "Resources/DittoRs.icns"}
                | {f"Resources/{name}" for name in docs},
            )
            info = plistlib.loads((contents / "Info.plist").read_bytes())
            self.assertEqual(info["CFBundleIdentifier"], "io.github.maoxiao0314.dittors")
            self.assertEqual(info["CFBundleName"], "DittoRs")
            self.assertEqual(info["CFBundleExecutable"], "dittors")
            self.assertEqual(info["CFBundlePackageType"], "APPL")
            self.assertEqual(info["CFBundleVersion"], version)
            self.assertEqual(info["CFBundleShortVersionString"], version)
            self.assertEqual(info["LSMinimumSystemVersion"], "13.0")
            self.assertIs(info["NSHighResolutionCapable"], True)
            self.assertIs(info["LSUIElement"], True)
            self.assertEqual((resources / info["CFBundleIconFile"]).read_bytes(), b"icon.icns")
            self.assert_licenses((resources / "LICENSE").read_bytes())
            for name in ("dittors", "dittors-cli"):
                binary = contents / "MacOS" / name
                self.assertEqual(binary.read_bytes(), name.encode())
                if os.name == "posix":
                    self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
            for name in ("README.md", "README_zh.md"):
                self.assert_document_links(
                    name, (ROOT / name).read_text(encoding="utf-8"),
                    (resources / name).read_text(encoding="utf-8"), docs, f"v{version}",
                )

    @patch.object(package_macos.time, "sleep")
    def test_busy_macos_image_retries_only_its_test_mount(self, sleep):
        mount = Path("mounted-x86_64")
        busy = subprocess.CalledProcessError(errno.EBUSY, "hdiutil")
        detach = call("hdiutil", "detach", mount)
        with patch.object(package_macos, "run", side_effect=[busy, None]) as command:
            package_macos.detach_test_image(mount)
            self.assertEqual(command.call_args_list, [detach, detach])
            sleep.assert_called_once_with(1)

        with patch.object(package_macos, "run", side_effect=[busy] * 3 + [None]) as command:
            package_macos.detach_test_image(mount)
            self.assertEqual(command.call_args_list, [detach] * 3 + [call("hdiutil", "detach", mount, "-force")])

    @patch.object(package_macos.time, "sleep")
    def test_macos_detach_errors_remain_fatal(self, sleep):
        denied = subprocess.CalledProcessError(errno.EACCES, "hdiutil")
        busy = subprocess.CalledProcessError(errno.EBUSY, "hdiutil")
        for errors in ([denied], [busy] * 4):
            with patch.object(package_macos, "run", side_effect=errors) as command:
                with self.assertRaises(subprocess.CalledProcessError) as caught:
                    package_macos.detach_test_image(Path("mounted-arm64"))
                self.assertIs(caught.exception, errors[-1])
                self.assertEqual(command.call_count, len(errors))
                self.assertEqual(sleep.call_count, len(errors) - 1)
                sleep.reset_mock()

    @unittest.skipUnless(os.name == "posix", "DMG symlinks need a POSIX host")
    def test_failed_signature_check_detaches_the_image(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp)
            mount = stage / "mounted-arm64"
            icon = stage / "DittoRs.icns"
            icon.write_bytes(b"icon")

            def run(*args):
                if args[:2] == ("hdiutil", "attach"):
                    (mount / "Applications").symlink_to("/Applications")
                    resources = mount / "DittoRs.app/Contents/Resources"
                    resources.mkdir(parents=True)
                    shutil.copyfile(icon, resources / icon.name)
                if args[0] == "codesign":
                    raise subprocess.CalledProcessError(1, args)

            with patch.object(package_macos, "run", side_effect=run) as command:
                with self.assertRaises(subprocess.CalledProcessError):
                    package_macos.check_image(stage / "test.dmg", "arm64", stage, icon)
                command.assert_called_with("hdiutil", "detach", mount)

    def test_homebrew_requires_both_images_sidecars_and_published_checksums(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            script = root / "scripts/update_homebrew.py"
            shutil.copyfile(ROOT / "scripts/update_homebrew.py", script)
            shutil.copyfile(ROOT / "Cargo.toml", root / "Cargo.toml")
            with (root / "Cargo.toml").open("rb") as manifest:
                version = tomllib.load(manifest)["workspace"]["package"]["version"]
            cask = root / "Casks/dittors.rb"
            candidate = root / "ci/Casks/dittors.rb"
            sums = root / "SHA256SUMS.txt"
            lines, hashes = [], {}
            for arch in ("arm64", "x86_64"):
                name = package_macos.dmg_name(version, arch)
                self.assertEqual(name, f"DittoRs-{version}-macos-{arch}.dmg")
                (root / name).write_bytes(arch.encode())
                hashes[arch] = hashlib.sha256(arch.encode()).hexdigest()
                lines.append(f"{hashes[arch]}  {name}\n")
                (root / f"{name}.sha256").write_bytes(lines[-1].encode())

            def update(*args, valid=True):
                result = subprocess.run([sys.executable, script, "--dist", root, *args], capture_output=True)
                self.assertEqual(result.returncode == 0, valid, result.stderr)

            update("--candidate", "--output", cask, valid=False)
            update("--candidate", "--output", candidate)
            self.assertFalse(cask.exists())
            update("--write", valid=False)
            sums.write_bytes("".join(lines).encode())
            update("--write")
            expected = candidate.read_bytes()
            self.assertEqual(cask.read_bytes(), expected)
            text = expected.decode()
            self.assertIn('arch arm: "arm64", intel: "x86_64"', text)
            self.assertIn(f'version "{version}"', text)
            for label, arch in (("arm", "arm64"), ("intel", "x86_64")):
                self.assertRegex(text, rf'{label}:\s+"{hashes[arch]}"')
            self.assertIn('releases/download/v#{version}/DittoRs-#{version}-macos-#{arch}.dmg', text)
            self.assertIn('app "DittoRs.app"', text)
            self.assertIn('binary "#{appdir}/DittoRs.app/Contents/MacOS/dittors-cli"', text)
            self.assertIn("depends_on macos: :ventura", text)
            self.assertIn("io.github.maoxiao0314.dittors.plist", text)
            self.assertIn("Gatekeeper", text)
            self.assertIn("Accessibility", text)
            for changes in (lines[:1], lines + lines[:1]):
                sums.write_bytes("".join(changes).encode())
                update("--write", valid=False)
            sums.write_bytes("".join(lines).encode())
            (root / f"{name}.sha256").write_bytes(lines[0].encode())
            update("--write", valid=False)
            (root / f"{name}.sha256").write_bytes(lines[1].encode())
            (root / name).write_bytes(b"tampered")
            update("--write", valid=False)
            self.assertEqual(cask.read_bytes(), expected)

    def test_linux_launcher_matches_the_desktop_app(self):
        desktop = configparser.ConfigParser(interpolation=None)
        desktop.read(ROOT / "assets/dittors.desktop", encoding="utf-8")
        entry = desktop["Desktop Entry"]
        self.assertEqual(entry["Type"], "Application")
        self.assertEqual(entry["Name"], "DittoRs")
        self.assertEqual(entry["Exec"], "dittors --toggle")
        self.assertEqual(entry["Icon"], "dittors")
        self.assertEqual(entry["StartupWMClass"], "dittors")
        self.assertIn("Utility", entry["Categories"].split(";"))
        self.assertTrue(entry["Comment"] and entry["Comment[zh_CN]"])

    @unittest.skipUnless(
        sys.platform == "linux" and platform.machine() == "x86_64" and shutil.which("dpkg-shlibdeps"),
        "Linux x86_64 with dpkg-dev required",
    )
    def test_linux_packages(self):
        with (ROOT / "Cargo.toml").open("rb") as manifest:
            version = tomllib.load(manifest)["workspace"]["package"]["version"]
        tag = f"v{version}"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            dist = root / "dist"
            script = [sys.executable, str(ROOT / "scripts/package_linux.py"), "--bin-dir", root,
                      "--out", dist, "--tag"]
            binaries = ("dittors", "dittors-cli")
            for name in binaries:
                shutil.copyfile("/bin/true", root / name)
            (root / "history.db").touch()
            (root / "config.toml").touch()
            self.assertNotEqual(subprocess.run([*script, "v0.0.0"], capture_output=True).returncode, 0)
            with (root / "dittors-cli").open("r+b") as exe:
                exe.seek(18)
                exe.write(b"\xb7\0")  # AArch64
            result = subprocess.run([*script, tag], capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Expected an x86_64 Linux ELF", result.stderr)
            self.assertFalse(list(dist.iterdir()))
            shutil.copyfile("/bin/true", root / "dittors-cli")
            result = subprocess.run([*script, tag], check=True, capture_output=True)
            self.assertIn(b"GLIBC_", result.stdout)
            archive = dist / f"dittors-{tag}-x86_64-unknown-linux-gnu.tar.gz"
            deb = dist / f"dittors_{version}_amd64.deb"
            for item in (archive, deb):
                digest = hashlib.sha256(item.read_bytes()).hexdigest()
                self.assertEqual((dist / f"{item.name}.sha256").read_text(), f"{digest}  {item.name}\n")
            control = subprocess.check_output(["dpkg-deb", "--field", deb], text=True)
            self.assertIn(f"Version: {version}\n", control)
            self.assertIn("Architecture: amd64\n", control)
            self.assertRegex(control, r"Depends: libc6 \(>= [0-9.]+\)")
            self.assertIn("libvulkan1 | libegl1", control)
            installed = root / "installed"
            subprocess.run(["dpkg-deb", "--extract", deb, installed], check=True)
            docs = ("README.md", "README_zh.md", "LICENSE")
            paths = {
                **{name: f"usr/bin/{name}" for name in binaries},
                **{name: f"usr/share/doc/dittors/{name}" for name in docs},
                "dittors.desktop": "usr/share/applications/dittors.desktop",
                "dittors.svg": "usr/share/icons/hicolor/scalable/apps/dittors.svg",
            }
            self.assertCountEqual(
                (str(p.relative_to(installed)) for p in installed.rglob("*") if p.is_file()),
                paths.values(),
            )
            with tarfile.open(archive) as tar:
                self.assertCountEqual(tar.getnames(), [
                    "DittoRs", "DittoRs/portable.flag", *(f"DittoRs/{name}" for name in paths)
                ])
                self.assertTrue(tar.getmember("DittoRs").isdir())
                self.assertEqual(tar.extractfile("DittoRs/portable.flag").read(), b"")
                self.assert_licenses(tar.extractfile("DittoRs/LICENSE").read())
                for name, path in paths.items():
                    member = tar.getmember(f"DittoRs/{name}")
                    self.assertTrue(member.isfile())
                    self.assertEqual((member.uid, member.gid), (0, 0))
                    self.assertEqual(member.mode, 0o755 if name in binaries else 0o644)
                    actual = installed / path
                    self.assertEqual(actual.stat().st_mode & 0o777, member.mode)
                    self.assertEqual(actual.read_bytes(), tar.extractfile(member).read())
                    if name.endswith(".md"):
                        self.assert_document_links(name, (ROOT / name).read_text(encoding="utf-8"),
                                                   actual.read_text(encoding="utf-8"), docs, tag)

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
            (root / "assets/ocr").mkdir()
            (root / "assets/ocr/NOTICE.txt").write_bytes(b"notice")
            (root / "assets/ocr/LICENSE-2.0.txt").write_bytes(b"model license")
            for asset in package.MSI_ASSETS:
                shutil.copyfile(ROOT / "assets" / asset, root / "assets" / asset)

            command = [sys.executable, str(script), "--zip-only", "--tag"]
            mismatch = subprocess.run([*command, f"{tag}-mismatch"], capture_output=True)
            self.assertNotEqual(mismatch.returncode, 0)
            self.assertIn(f"does not match {tag}".encode(), mismatch.stderr)
            dist = root / "target/dist"
            self.assertFalse(dist.exists())

            subprocess.run([*command, tag], stdout=subprocess.PIPE, check=True)
            zip_path = dist / f"dittors-{tag}-x86_64-pc-windows-msvc.zip"
            with ZipFile(zip_path) as archive:
                self.assertCountEqual(
                    archive.namelist(),
                    [f"DittoRs/{name}" for name in [*files, "portable.flag"]],
                )
                for name in files:
                    expected = (release / name).read_bytes() if name.endswith(".exe") else name.encode()
                    if name == "LICENSE":
                        expected = b"LICENSE\nnotice\nmodel license"
                    self.assertEqual(archive.read(f"DittoRs/{name}"), expected)
                self.assertEqual(archive.read("DittoRs/portable.flag"), b"")
            digest = hashlib.sha256(zip_path.read_bytes()).hexdigest()
            self.assertEqual(
                (dist / "SHA256SUMS.txt").read_bytes(),
                f"{digest}  {zip_path.name}\n".encode(),
            )
            sidecar = dist / f"{zip_path.name}.sha256"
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
            self.assertEqual(hashlib.sha256(zip_path.read_bytes()).hexdigest(), digest)
            with ZipFile(other / zip_path.name) as archive:
                for exe in ("dittors.exe", "dittors-cli.exe"):
                    self.assertEqual(archive.read(f"DittoRs/{exe}"), pe(0x8664) + b"custom")

            if os.environ.get("WIX") or shutil.which("candle.exe"):
                for name in ("dittors.wxs", "dittors.wxl"):
                    shutil.copyfile(ROOT / "scripts" / name, script.with_name(name))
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
