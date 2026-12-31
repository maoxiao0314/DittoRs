"""Check JSONL import and recompression on disposable, byte-exact synthetic clips."""

import argparse
import hashlib
import json
import random
import sqlite3
import struct
import subprocess
import tempfile
import time
import zlib
from contextlib import closing
from pathlib import Path


def png_chunk(name, data):
    return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


def pictures(rows):
    width, height = len(rows[0]) // 3, len(rows)
    rgb = b"".join(b"\0" + row for row in rows)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = (b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", ihdr)
           + png_chunk(b"IDAT", zlib.compress(rgb, 6)) + png_chunk(b"IEND", b""))
    dib = bytearray(b"".join(reversed(rows)))
    dib[::3], dib[2::3] = dib[2::3], dib[::3]
    header = struct.pack("<IiiHHII16x", 40, width, height, 1, 24, 0, len(dib))
    return {"CF_DIB": header + dib, "PNG": png}


def rich_text():
    # Copied tables have repeated markup but independent values and cell styles.
    rng = random.Random(203)
    for _ in range(4):
        cells = [(rng.randrange(1500), rng.randrange(100), rng.randrange(5000))
                 for _ in range(9000)]
        html = "".join(f'<tr><td class="c{c}">Project {p}</td><td>{n}</td></tr>\n'
                       for p, c, n in cells)
        rtf = "".join(rf"\trowd\cellx2000\cellx3000 \cf{c} Project {p}\cell {n}\cell\row "
                      for p, c, n in cells)
        yield {"HTML Format": f"<table>{html}</table>".encode(),
               "Rich Text Format": (r"{\rtf1 " + rtf + "}").encode()}


def corpus():
    rng = random.Random(781)
    for i in range(6):
        text = "".join(f"Clipboard history 剪贴板 {i} / {n} 日志\n" for n in range(500))
        yield {"CF_UNICODETEXT": (text + "\0").encode("utf-16-le")}
        rows = []
        for y in range(540):
            if y % 20 == 0:
                line = b"".join(rng.choice([b"\xfa\xfa\xfa", b"\x17\x27\x35"]) * 4
                                for _ in range(240))
            rows.append(line if y % 20 < 12 else b"\xfa" * 2880)
        yield pictures(rows)
        row = bytes((x + i) % 256 for x in range(960))
        yield pictures([bytes(v for x in row for v in (x, y % 256, (x + y) % 256))
                        for y in range(540)])
    yield pictures([rng.randbytes(2880) for _ in range(540)])
    yield {"Synthetic Binary": rng.randbytes(512 * 1024)}


def cli(binary, profile, *args):
    result = subprocess.run(
        [binary, "--data-dir", profile, *args], encoding="utf-8", capture_output=True, timeout=180
    )
    if result.returncode:
        raise RuntimeError(result.stderr)
    return result.stdout


def make_manifest(binary, root, samples):
    # Let the CLI produce canonical BLAKE3 asset names without a Python dependency.
    source = root / "synthetic.db"
    with closing(sqlite3.connect(source)) as db:
        db.executescript("""
            CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT);
            CREATE TABLE Data(lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
            CREATE INDEX data_parent ON Data(lParentID);
        """)
        for stamp, formats in samples.items():
            db.execute("INSERT INTO Main VALUES (?,?,?)", (stamp, stamp, "sample"))
            db.executemany("INSERT INTO Data VALUES (?,?,?)",
                           [(stamp, name, data) for name, data in formats.items()])
        db.commit()
    cli(binary, root / "seed", "import-ditto", source)
    path = root / "source.jsonl"
    cli(binary, root / "seed", "export-jsonl", path)
    verify(path, samples)
    return path


def verify(path, samples):
    remaining = samples.copy()
    assets = path.with_suffix(".jsonl.assets")
    for line in path.read_text(encoding="utf-8").splitlines():
        clip = json.loads(line)
        expected = remaining.pop(clip["item"]["created_at_ms"] // 1000).copy()
        for fmt in clip["formats"]:
            if expected.pop(fmt["name"]) != (assets / fmt["asset"]).read_bytes():
                raise ValueError(f"Byte mismatch for {fmt['name']}")
        if expected:
            raise ValueError(f"Missing formats: {list(expected)}")
    if remaining:
        raise ValueError(f"Missing clips: {list(remaining)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--seed-cli", type=Path, help="Use a common baseline to generate input")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--rich", action="store_true", help="Use table HTML and RTF instead of images")
    group.add_argument("--fragmented", action="store_true", help="Delete two of eight random objects")
    args = parser.parse_args()
    binary = args.cli.resolve(strict=True)
    seed = (args.seed_cli or binary).resolve(strict=True)
    sample_set = rich_text() if args.rich else corpus()
    if args.fragmented:
        rng = random.Random(782)
        sample_set = ({"Synthetic Binary": rng.randbytes(256 * 1024)} for _ in range(8))
    samples = dict(enumerate(sample_set, 1700000000))
    report = {"cli_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "clips": len(samples)}
    with tempfile.TemporaryDirectory(prefix="dittors-roundtrip-") as tmp:
        root = Path(tmp)
        profile = root / "profile"
        manifest = make_manifest(seed, root, samples)
        report["manifest_sha256"] = hashlib.sha256(manifest.read_bytes()).hexdigest()
        for command in [("import-jsonl", manifest), ("recompress",)]:
            start = time.perf_counter()
            result = cli(binary, profile, *command)
            elapsed = time.perf_counter() - start
            if args.fragmented and command[0] == "import-jsonl":
                # Exercise deletion triggers only in our disposable profile.
                with closing(sqlite3.connect(profile / "history.db")) as db:
                    db.execute("PRAGMA foreign_keys = ON")
                    for stamp in list(samples)[:2]:
                        db.execute("DELETE FROM clips WHERE created_at_ms=?", (stamp * 1000,))
                        del samples[stamp]
                    db.commit()
                cli(binary, profile, "gc")
            total = sum(p.stat().st_size for p in profile.rglob("*") if p.is_file())
            stats = dict(field.split("=") for field in cli(binary, profile, "stats").split())
            health = cli(binary, profile, "doctor").split()
            if not {"sqlite=ok", "foreign_keys=ok", "cas=ok", "orphans=0"} <= set(health):
                raise ValueError(health)
            restored = root / f"{command[0]}.jsonl"
            cli(binary, profile, "export-jsonl", restored)
            verify(restored, samples)
            # Each generated format in this corpus is unique and stored out of line.
            uri = (profile / "history.db").as_uri() + "?mode=ro"
            with closing(sqlite3.connect(uri, uri=True)) as db:
                stored = dict(db.execute("""
                    SELECT format_name, sum(stored_size) FROM clip_formats
                    JOIN blobs ON blobs.hash = clip_formats.blob_hash GROUP BY format_name
                """))
            if sum(stored.values()) != int(stats["stored_bytes"]):
                raise ValueError(f"Unaccounted payloads: {stats}")
            report[command[0]] = {
                "seconds": round(elapsed, 3),
                "profile_bytes": total,
                "pack_bytes": sum(f.stat().st_size for f in (profile / "blobs").glob("pack-*.dtp")),
                "stored_bytes": int(stats["stored_bytes"]),
                "raw_bytes": int(stats["raw_bytes"]),
                "format_bytes": stored,
                "roundtrip": True,
                "doctor": True,
            }
            if command[0] == "recompress":
                fields = dict(pair.split("=") for pair in result.split() if "=" in pair)
                if "reclaimed_bytes" in fields:
                    old = report["import-jsonl"]["pack_bytes"]
                    if old - report["recompress"]["pack_bytes"] != int(fields["reclaimed_bytes"]):
                        raise ValueError("Pack length change differs from reported savings")
        # Reopen the new backup with the baseline reader and check every representation.
        archive = root / "snapshot.tar"
        restored = root / "restored"
        cli(binary, profile, "backup", archive)
        cli(seed, restored, "restore", archive)
        cli(seed, restored, "export-jsonl", root / "restored.jsonl")
        verify(root / "restored.jsonl", samples)
        report["backup_roundtrip"] = True
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
