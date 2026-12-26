"""Exercise the footprint gates with synthetic headers and a simulated CLI."""

import contextlib
import importlib.util
import io
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "footprint", Path(__file__).with_name("check-footprint.py")
)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


class FootprintTest(unittest.TestCase):
    def test_size_limit_is_inclusive_and_machine_type_is_checked(self):
        with (
            tempfile.TemporaryDirectory() as folder,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            path = Path(folder) / "test"
            elf = b"\x7fELF\x02\x01".ljust(18, b"\0") + b"\x3e\0"
            pe = b"MZ".ljust(60, b"\0") + (64).to_bytes(4, "little") + b"PE\0\0\x64\x86"
            for platform, header in [("linux", elf), ("windows", pe)]:
                path.write_bytes(header)
                for limit in gate.LIMITS_MIB[platform]:
                    with path.open("r+b") as handle:
                        handle.truncate(int(limit * 2**20))
                    gate.check_size(path, platform, limit)
                    with path.open("ab") as handle:
                        handle.write(b"x")
                    with self.assertRaisesRegex(ValueError, "exceeds"):
                        gate.check_size(path, platform, limit)
                path.write_bytes(header[:-2] + b"\0\0")
                with self.assertRaisesRegex(ValueError, "x64"):
                    gate.check_size(path, platform, limit)

    def test_wrong_counts_and_identical_rewrites_do_not_pass_as_fast_queries(self):
        with tempfile.TemporaryDirectory() as folder:
            profile = Path(folder) / "profile"
            image = profile / ".short-terms-v2"

            def execute(args, **kwargs):
                if "import-ditto" in args:
                    profile.mkdir(exist_ok=True)
                    image.write_bytes(b"DTST" + version.to_bytes(4, "little"))
                    return "complete imported=20000"
                self.assertIn("--count-only", args)
                if rewrite:
                    image.write_bytes(image.read_bytes())
                return f"plan=LIKE returned={int(rewrite)} elapsed_ms=0.001"

            for version, rewrite, reason in [
                (2, False, "v3 index header"),
                (3, False, "count"),
                (3, True, "rewrote"),
            ]:
                with patch.object(gate.subprocess, "check_output", execute):
                    with self.assertRaisesRegex(ValueError, reason):
                        gate.probe("cli", "source", profile, "无", 1, {})

    def test_latency_gate_checks_both_terms_and_both_phases_at_threshold(self):
        for label, term in [("single", "无"), ("double", "中文")]:
            for phase in ("cold", "warm"):

                def probe(
                    cli,
                    source,
                    profile,
                    query,
                    expected,
                    samples,
                    term=term,
                    phase=phase,
                ):
                    for name, values in samples.items():
                        slow = query == term and name == phase and len(values) != 0
                        values.append(1.5 if slow else 0.01)

                with (
                    patch.object(gate, "probe", probe),
                    patch.object(gate, "make_source"),
                ):
                    with self.assertRaisesRegex(ValueError, f"{label} {phase} median"):
                        with contextlib.redirect_stdout(io.StringIO()):
                            gate.check_search("cli")
