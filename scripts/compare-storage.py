"""Compare two trusted DittoRs CLIs using a disposable mixed corpus."""

import argparse
import hashlib
import sqlite3
import subprocess
import tempfile
import time
from contextlib import closing
from pathlib import Path

from sandbox import Corpus


def make_ditto(path):
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate, mText, lShortCut,
              lDontAutoDelete, CRC, bIsGroup, lParentID, QuickPasteText, clipOrder,
              clipGroupOrder, globalShortCut, lastPasteDate, stickyClipOrder,
              stickyClipGroupOrder, MoveToGroupShortCut, GlobalMoveToGroupShortCut);
            CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID, strClipBoardFormat, ooData);
            CREATE INDEX data_parent ON Data(lParentID);
        """)
    Corpus.seed("ditto", path)


def cli(binary, profile, *args):
    result = subprocess.run(
        [binary, "--data-dir", profile, *args], encoding="utf-8", capture_output=True
    )
    if result.returncode:
        raise RuntimeError(result.stderr)
    return result.stdout.strip()


def measure(root, binary, source, label):
    profile = root / label
    start = time.perf_counter()
    report = cli(binary, profile, "import-ditto", source)
    elapsed = time.perf_counter() - start
    if "imported=10000" not in report.split() or "skipped=0" not in report.split():
        raise ValueError(report)
    files = [p for p in profile.rglob("*") if p.is_file()]
    payloads = [
        p for p in files
        if p.is_relative_to(profile / "blobs") and p.suffix in {".dtp", ".raw", ".zst", ".webp"}
    ]
    index = profile / ".short-terms-v2"
    total = sum(p.stat().st_size for p in files)
    db = profile / "history.db"
    wal = profile / "history.db-wal"
    print(
        label, f"{elapsed:.3f}", len(payloads), sum(p.stat().st_size for p in payloads),
        index.stat().st_size if index.is_file() else 0, db.stat().st_size,
        wal.stat().st_size if wal.is_file() else 0, total, sep="\t",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    binaries = [path.resolve(strict=True) for path in (args.baseline, args.candidate)]
    with tempfile.TemporaryDirectory(prefix="dittors-packs-") as folder:
        root = Path(folder).resolve()
        source = root / "Ditto.db"
        make_ditto(source)
        original = hashlib.sha256(source.read_bytes()).digest()
        print("build\tseconds\tblob_files\tblob_bytes\tshort_index_bytes\tdb_bytes\twal_bytes\tprofile_bytes")
        for iteration in range(3):
            for side in (iteration % 2, 1 - iteration % 2):
                label = ("baseline", "candidate")[side]
                measure(root, binaries[side], source, f"{label}-{iteration}")
        if hashlib.sha256(source.read_bytes()).digest() != original:
            raise ValueError("Source changed")
        for binary, name in zip(binaries, ("baseline", "candidate")):
            archive = root / f"{name}.tar"
            restored = root / f"{name}-restored"
            cli(binary, root / f"{name}-0", "backup", archive)
            cli(binaries[1], restored, "restore", archive)
            for term, expected in (("剪贴板", 9000), ("type:img", 1000)):
                result = cli(binaries[1], restored, "search", term, "--limit", "10000", "--count-only")
                if f"returned={expected}" not in result.split():
                    raise ValueError(result)
            print(f"{name} backup_bytes={archive.stat().st_size} restored=9000+1000")
        print("source_unchanged=true")


if __name__ == "__main__":
    main()
