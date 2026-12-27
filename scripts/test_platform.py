"""Keep the portable crates and desktop consumers independent of desktop backend internals."""

import os
import re
import tomllib
import unittest
from pathlib import Path

CRATES = Path(__file__).resolve().parents[1] / "crates"
CLIENTS = ("clip-app", "clip-cli", "clip-platform")
BINDINGS = (
    '#[cfg(target_os = "macos")]\nuse clip_macos::MacOS as Host;',
    '#[cfg(target_os = "windows")]\nuse clip_win32::Windows as Host;',
    '#[cfg(target_os = "linux")]\nuse clip_linux::Linux as Host;',
)
MACOS = 'cfg(target_os = "macos")'
LINUX = 'cfg(target_os = "linux")'
TABLES = ("dependencies", "dev-dependencies", "build-dependencies")


class PlatformBoundary(unittest.TestCase):
    def test_backend_is_selected_only_at_the_executable_entry_points(self):
        native = re.compile(
            r"\b(?:clip_win32|windows(?:_sys)?|clip_linux|clip_macos|objc2(?:_app_kit|_foundation)?|x11rb|wayland_client|zbus|ashpd)\s*::"
        )
        for name in CLIENTS:
            src = CRATES / name / "src"
            for path in src.rglob("*.rs"):
                code = path.read_text(encoding="utf-8")
                if name != "clip-platform" and path == src / "main.rs":
                    for binding in BINDINGS:
                        self.assertIn(binding, code, str(path))
                        code = code.replace(binding, "", 1)
                self.assertNotRegex(code, native, str(path))

    def test_desktop_dependencies_are_target_scoped(self):
        native = {
            "windows", "windows-sys", "clip-win32", "winresource",
            "clip-macos", "objc2", "objc2-app-kit", "objc2-foundation",
            "clip-linux", "x11rb", "wayland-client", "zbus", "ashpd",
        }
        found = set()
        for name in CLIENTS:
            with (CRATES / name / "Cargo.toml").open("rb") as file:
                manifest = tomllib.load(file)
            for target, section in {"": manifest, **manifest.get("target", {})}.items():
                for table in TABLES:
                    for dep in native.intersection(section.get(table, {})):
                        found.add((name, target, table, dep))
        self.assertEqual(found, {
            ("clip-app", MACOS, "dependencies", "clip-macos"),
            ("clip-cli", MACOS, "dependencies", "clip-macos"),
            ("clip-app", LINUX, "dependencies", "clip-linux"),
            ("clip-cli", LINUX, "dependencies", "clip-linux"),
            ("clip-app", "cfg(windows)", "dependencies", "clip-win32"),
            ("clip-app", "cfg(windows)", "dev-dependencies", "clip-win32"),
            ("clip-app", "cfg(windows)", "build-dependencies", "winresource"),
            ("clip-cli", "cfg(windows)", "dependencies", "clip-win32"),
        })

    def test_unix_backends_have_no_dependencies_on_other_targets(self):
        for backend, target in (("clip-linux", LINUX), ("clip-macos", MACOS)):
            with (CRATES / backend / "Cargo.toml").open("rb") as file:
                manifest = tomllib.load(file)
            for table in TABLES:
                self.assertFalse(manifest.get(table), table)
            self.assertEqual(set(manifest["target"]), {target})


class ZbusBackport(unittest.TestCase):
    def test_review_new_zbus_advisories_after_cargo_deny(self):
        # The weekly CI audit fetches RustSec before running these offline tests.
        cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
        advisories = {p.stem for p in (cargo / "advisory-dbs").glob("*/crates/zbus/RUSTSEC-*.md")}
        if not advisories:
            self.skipTest("No local cargo-deny advisory database")
        self.assertEqual(advisories - {"RUSTSEC-2026-0724"}, set(), "Review vendor/zbus against new advisories")
