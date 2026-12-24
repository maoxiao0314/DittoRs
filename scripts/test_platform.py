"""Keep the portable crates and desktop consumers independent of Win32 internals."""

import re
import tomllib
import unittest
from pathlib import Path

CRATES = Path(__file__).resolve().parents[1] / "crates"
CLIENTS = ("clip-app", "clip-cli", "clip-platform")
BINDING = '#[cfg(target_os = "windows")]\nuse clip_win32::Windows as Host;'


class PlatformBoundary(unittest.TestCase):
    def test_backend_is_selected_only_at_the_executable_entry_points(self):
        native = re.compile(r"\b(?:clip_win32|windows(?:_sys)?)\s*::")
        for name in CLIENTS:
            src = CRATES / name / "src"
            for path in src.rglob("*.rs"):
                code = path.read_text(encoding="utf-8")
                if name != "clip-platform" and path == src / "main.rs":
                    code = code.replace(BINDING, "", 1)
                self.assertNotRegex(code, native, str(path))

    def test_windows_dependencies_are_target_scoped(self):
        native = {"windows", "windows-sys", "clip-win32", "winresource"}
        found = set()
        for name in CLIENTS:
            with (CRATES / name / "Cargo.toml").open("rb") as file:
                manifest = tomllib.load(file)
            for target, section in {"": manifest, **manifest.get("target", {})}.items():
                for table in ("dependencies", "dev-dependencies", "build-dependencies"):
                    for dep in native.intersection(section.get(table, {})):
                        found.add((name, target, table, dep))
        self.assertEqual(found, {
            ("clip-app", "cfg(windows)", "dependencies", "clip-win32"),
            ("clip-app", "cfg(windows)", "dev-dependencies", "clip-win32"),
            ("clip-app", "cfg(windows)", "build-dependencies", "winresource"),
            ("clip-cli", "cfg(windows)", "dependencies", "clip-win32"),
        })
