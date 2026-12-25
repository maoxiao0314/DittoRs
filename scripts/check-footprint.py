"""Check x64 release sizes and first and repeat short searches offline.

    python3 scripts/check-footprint.py linux target/release
    python scripts/check-footprint.py windows target/x86_64-pc-windows-msvc/release

Cold means the first query after import, without flushing the OS page cache.
Use --size-only for cross-built artifacts that cannot run on the host.
"""

import argparse
import hashlib
import os
import re
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing
from pathlib import Path
from statistics import median

# The v0.9.0 Unicode rule tables affect the standalone Linux CLI. The Windows
# GUI also ships the paused tray resources. See docs/PRINCIPAL_REVIEW.md for measured sizes.
LIMITS_MIB = {"linux": (19.5, 5.35), "windows": (10.6, 4.5)}
LIMIT_MS = 1.5


def check_size(path, platform, limit):
    with path.open("rb") as binary:
        header = binary.read(64)
        if platform == "windows":
            binary.seek(int.from_bytes(header[60:64], "little"))
            valid = header.startswith(b"MZ") and binary.read(6) == b"PE\0\0\x64\x86"
        else:
            valid = header.startswith(b"\x7fELF\x02\x01") and header[18:20] == b"\x3e\0"
    if not valid:
        raise ValueError(f"{path} is not an x64 {platform} binary")
    size = path.stat().st_size
    print(f"{path}: {size} bytes ({size / 2**20:.3f} MiB), limit {limit} MiB")
    if size > limit * 2**20:
        raise ValueError(f"{path} exceeds {limit} MiB")


def make_source(path):
    # Same sparse single and dense double character workload as cold_short.rs.
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            PRAGMA encoding='UTF-16le';
            CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT,
                              bIsGroup INTEGER, lParentID INTEGER);
            CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
                              strClipBoardFormat TEXT, ooData BLOB);
            CREATE INDEX data_parent ON Data(lParentID);
            WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<20000)
            INSERT INTO Main SELECT x,1700000000+x,
              (CASE WHEN x=7 THEN '无' WHEN x%4=0 THEN '中文' ELSE '检索' END)||x,0,-1 FROM n;
            INSERT INTO Data SELECT lID,lID,'CF_UNICODETEXT',CAST(mText||char(0) AS BLOB) FROM Main;
        """)


def probe(cli, source, profile, term, expected, samples):
    def run(*args):
        return subprocess.check_output(
            [cli, "--data-dir", profile, *args],
            encoding="utf-8",
            stderr=subprocess.PIPE,
            timeout=120,
        ).strip()

    report = run("import-ditto", source, "--limit", "20000")
    if "imported=20000" not in report.split():
        raise ValueError("Expected 20,000 imported rows")
    image = profile / ".short-terms-v2"
    original = image.read_bytes()
    if not original.startswith(b"DTST\x02\0\0\0"):
        raise ValueError("Missing v2 index header after import")
    digest = hashlib.sha256(original).digest()
    # A byte-identical rewrite must fail even on a coarse filesystem clock.
    os.utime(image, (1700000000, 1700000000))
    stamp = image.stat().st_mtime_ns
    for phase in ("cold", "warm"):
        result = run("search", term, "--limit", "20", "--count-only")
        match = re.fullmatch(
            rf"plan=LIKE returned={expected} elapsed_ms=(\d+\.\d+)", result
        )
        if not match:
            raise ValueError(f"Unexpected {phase} search plan, count or timing")
        if (
            image.stat().st_mtime_ns != stamp
            or hashlib.sha256(image.read_bytes()).digest() != digest
        ):
            raise ValueError(f"{phase} search rewrote the writer's index")
        samples[phase].append(float(match[1]))


def check_search(cli):
    with tempfile.TemporaryDirectory(prefix="dittors-footprint-") as tmp:
        source = Path(tmp) / "synthetic.db"
        make_source(source)
        for label, term, expected in (("single", "无", 1), ("double", "中文", 20)):
            samples = {"cold": [], "warm": []}
            for i in range(3):
                profile = Path(tmp) / f"{label}-{i}"
                probe(cli, source, profile, term, expected, samples)
            for phase, times in samples.items():
                elapsed = median(times)
                print(f"{label} {phase}: samples_ms={times} median_ms={elapsed:.3f}")
                if elapsed >= LIMIT_MS:
                    raise ValueError(
                        f"{label} {phase} median must be below {LIMIT_MS} ms"
                    )


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("platform", choices=LIMITS_MIB)
    parser.add_argument("bin_dir", type=Path)
    parser.add_argument("--size-only", action="store_true", help="Do not run the CLI")
    args = parser.parse_args()
    suffix = ".exe" if args.platform == "windows" else ""
    gui = args.bin_dir / f"dittors{suffix}"
    cli = args.bin_dir / f"dittors-cli{suffix}"
    gui_limit, cli_limit = LIMITS_MIB[args.platform]
    check_size(gui, args.platform, gui_limit)
    check_size(cli, args.platform, cli_limit)
    if args.size_only:
        print("Size-only check requested. Search latency was not measured.")
    elif sys.platform != {"windows": "win32", "linux": "linux"}[args.platform]:
        parser.error("Run on the target OS to measure search latency")
    else:
        check_search(cli.resolve(strict=True))


if __name__ == "__main__":
    main()
