"""Synthetic Windows Sandbox benchmark input and offline SQLite scan."""

import argparse
import hashlib
import json
import os
import sqlite3
import statistics
import struct
import time
import zlib
from contextlib import closing
from datetime import datetime, timezone
from pathlib import Path

COUNT = 10_000
FIELDS = {
    "ditto": ("Main", "mText", "(SELECT count(*) FROM Data WHERE strClipBoardFormat='PNG')"),
    "dittors": ("clips", "preview_text", "sum(primary_kind='image')"),
    "ecopaste": ("clipboard_items", "search_text", "sum(kind='image')"),
    "clipboardx": ("clip_items", "search_text", "sum(kind='image')"),
}


def text(i):
    return f"Clipboard 剪贴板 sample {i:05d}"


def number(n):
    return struct.pack(">i", n)


def field(data):
    return number(len(data)) + data


def png(i):
    def chunk(label, data):
        return number(len(data)) + label + data + struct.pack(">I", zlib.crc32(label + data))

    rows = b"".join(b"\0" + bytes([i >> 8, i & 255, y * 4]) * 64 for y in range(64))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 64, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows))
        + chunk(b"IEND", b"")
    )


def samples(count=COUNT):
    # Stride ten repeats the 16-bit colour only after 32,768 images.
    for i in range(count - 1, -1, -1):
        yield i, png(i & 0xFFFF) if i % 10 == 0 else None


def copyq(path):
    # CopyQ v4, Qt 4.7 QDataStream. One tab, no commands or preferences.
    def string(s):
        return field(s.encode("utf-16-be"))

    tab = bytearray(number(COUNT))
    for i, image in samples():
        tab.extend(number(-2) + number(1) + string("7png" if image else "4"))
        tab.extend(b"\0" + field(image or text(i).encode()))
    with path.open("xb") as out:
        out.write(field(b"CopyQ v4") + number(1) + string("tabs"))
        out.write(number(11) + b"\0" + number(1) + string("Benchmark"))
        out.write(number(2) + string("name") + number(10) + b"\0" + string("Benchmark"))
        out.write(string("data") + number(12) + b"\0" + field(tab))


def asset(root, digest, suffix, data):
    dest = root / digest[:2] / (digest + suffix)
    dest.parent.mkdir(exist_ok=True, parents=True)
    with dest.open("xb") as f:
        f.write(data)


def eco_names(assets):
    # Reuse the content-addressed PNG names from the DittoRs JSONL export.
    names = {}
    for obj in assets.iterdir():
        if obj.stat().st_size > 64:  # UTF-16 payloads in this fixed corpus are smaller.
            data = obj.read_bytes()
            if data.startswith(b"\x89PNG\r\n\x1a\n"):
                names[data] = obj.name
    if len(names) != COUNT // 10:
        raise ValueError("Missing exported PNG assets")
    return names


def seed(tool, path, assets=None, *, count=COUNT):
    if count != COUNT and tool != "ditto":
        raise ValueError("Only the paired Ditto import supports a custom count")
    if tool == "copyq":
        copyq(path)
        return
    if tool == "dittors":
        raise ValueError("Use dittors-cli import-jsonl")
    table = FIELDS[tool][0]
    with closing(sqlite3.connect(path.as_uri() + "?mode=rw", uri=True)) as db, db:
        db.execute("PRAGMA foreign_keys=ON")
        db.execute("BEGIN IMMEDIATE")
        if db.execute(f"SELECT 1 FROM {table} LIMIT 1").fetchone():
            raise ValueError("Nonempty profile")
        if tool == "clipboardx":
            if db.execute("SELECT value FROM schema_meta WHERE key='version'").fetchone() != ("4",):
                raise ValueError("Expected ClipboardX schema v4")
        if tool == "ecopaste":
            names = eco_names(assets)
            root = path.parent.parent if path.parent.name.lower() == "db" else path.parent
        now = int(time.time() * 1000)
        for i, image in samples(count):
            ms = now - count + i
            plain = "" if image else text(i)
            data = image or plain.encode()
            digest = hashlib.sha256(data).hexdigest()
            kind = "image" if image else "text"
            if tool == "ditto":
                payload = image or (plain + "\0").encode("utf-16-le")
                row = db.execute(
                    """INSERT INTO Main(lDate,mText,lShortCut,lDontAutoDelete,CRC,bIsGroup,
                    lParentID,QuickPasteText,clipOrder,clipGroupOrder,globalShortCut,lastPasteDate,
                    stickyClipOrder,stickyClipGroupOrder,MoveToGroupShortCut,GlobalMoveToGroupShortCut)
                    VALUES(?,?,0,0,?,0,-1,'',?,?,0,?,-2147483647,-2147483647,0,0)""",
                    (ms // 1000, plain or "PNG 64 x 64", zlib.crc32(payload), ms, ms, ms // 1000),
                )
                db.execute(
                    "INSERT INTO Data(lParentID,strClipBoardFormat,ooData) VALUES(?,?,?)",
                    (row.lastrowid, "PNG" if image else "CF_UNICODETEXT", payload),
                )
            elif tool == "ecopaste":
                date = datetime.fromtimestamp(ms / 1000, timezone.utc).isoformat(timespec="milliseconds")
                content = plain
                if image:
                    digest = names[image]
                    asset(root / "resources/clipboard-images/origin", digest, ".png", data)
                    asset(root / "resources/clipboard-images/thumbnails", digest, ".png", data)
                    content = digest + ".png"
                edge = 64 if image else None
                db.execute(
                    """INSERT INTO clipboard_items(id,kind,content,content_hash,search_text,size,
                    width,height,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?)""",
                    (str(i), kind, content, digest, plain, len(data), edge, edge, date, date),
                )
            else:
                row = db.execute(
                    """INSERT INTO clip_items(content_hash,kind,preview_text,search_text,byte_size,
                    created_at,updated_at) VALUES(?,?,?,?,?,?,?)""",
                    (digest, kind, plain, plain, len(data), ms, ms),
                )
                if image:
                    asset(path.parent / "blobs", digest, ".blob", data)
                db.execute(
                    """INSERT INTO item_formats(item_id,tier,format_name,inline_data,blob_hash,byte_size)
                    VALUES(?,'canonical',?,?,?,?)""",
                    (
                        row.lastrowid,
                        "image/png" if image else "text/plain",
                        None if image else data,
                        digest if image else None,
                        len(data),
                    ),
                )


def query(tool, path):
    table, column, images = FIELDS[tool]
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        counts = db.execute(f"SELECT count(*), {images} FROM {table}").fetchone()
        if counts != (COUNT, COUNT // 10):
            raise ValueError(f"Unverified corpus counts {counts}")
        sql = f"SELECT {column} FROM {table} WHERE instr({column}, ?) > 0"
        timings = []
        for _ in range(10):
            started = time.perf_counter_ns()
            rows = db.execute(sql, ("09999",)).fetchall()
            timings.append(round((time.perf_counter_ns() - started) / 1e6, 4))
            if rows != [(text(9999),)]:
                raise ValueError("Expected one matching sample")
        result = dict(
            query_ms=statistics.median(timings[1:]),
            samples_ms=timings[1:],
            sqlite=sqlite3.sqlite_version,
        )
        if tool == "dittors" and db.execute(
            "SELECT sqlite_compileoption_used('ENABLE_DBSTAT_VTAB')"
        ).fetchone()[0]:
            result["page_bytes"] = dict(
                db.execute("SELECT name,sum(pgsize) FROM dbstat GROUP BY name")
            )
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tool", type=str.lower, choices=[*FIELDS, "copyq"])
    parser.add_argument("path", type=Path)
    parser.add_argument("--assets", type=Path)
    parser.add_argument("--mode", required=True, choices=["seed", "query"])
    args = parser.parse_args()
    if os.name != "nt" or os.getlogin().lower() != "wdagutilityaccount":
        parser.error("Only run inside a disposable Windows Sandbox")
    if args.mode == "seed" and args.tool == "ecopaste" and not args.assets:
        parser.error("Pass --assets with the exported JSONL asset directory")
    if args.mode == "query" and args.tool == "copyq":
        parser.error("Use the CopyQ CLI for non-SQLite tabs")
    for path in (args.path, args.assets):
        if path and (not path.is_absolute() or path.resolve().drive.lower() != "c:"):
            parser.error("Use a local sandbox path")
    result = dict(count=COUNT, images=COUNT // 10)
    if args.mode == "seed":
        seed(args.tool, args.path, args.assets)
    else:
        result.update(query(args.tool, args.path))
    print(json.dumps(result))


if __name__ == "__main__":
    main()
