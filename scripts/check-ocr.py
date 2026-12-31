"""Exercise the packaged OCR engine using only a generated bitmap and a private profile."""

import argparse
import os
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path


def chunk(kind: bytes, data: bytes) -> bytes:
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def hello() -> bytes:
    # Five pixels per letter, rendered at 4x without a system font or image library.
    glyphs = {
        "H": (17, 17, 17, 31, 17, 17, 17),
        "E": (31, 16, 16, 30, 16, 16, 31),
        "L": (16, 16, 16, 16, 16, 16, 31),
        "O": (14, 17, 17, 17, 17, 17, 14),
    }
    white = b"\xff" * 4
    rows = []
    for row in zip(*(glyphs[c] for c in "HELLO")):
        letters = [b"".join(b"\0" * 4 if bits & mask else white for mask in (16, 8, 4, 2, 1)) for bits in row]
        rows.append(white * 2 + white.join(letters) + white * 2)
    padding = [b"\xff" * len(rows[0])] * 2
    rows = padding + rows + padding
    header = struct.pack(">IIBBBBB", len(rows[0]), len(rows) * 4, 8, 0, 0, 0, 0)
    pixels = b"".join((b"\0" + row) * 4 for row in rows)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(pixels)) + chunk(b"IEND", b""))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--fixture", type=Path, help="retain the PNG for an isolated clipboard test")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        image = root / "hello.png"
        image.write_bytes(hello())
        env = dict(os.environ, DITTORS_DATA_DIR=str(root / "profile"), TESSDATA_PREFIX=str(root / "absent"))
        result = subprocess.check_output(
            [args.cli.resolve(), "ocr", "--model", "builtin", image],
            cwd=root, env=env, timeout=60, encoding="utf-8",
        ).strip()
        if result != "HELLO":
            raise SystemExit(f"Expected HELLO from the embedded model, got {result!r}")
        if (root / "profile").exists():
            raise SystemExit("Standalone OCR unexpectedly created a clipboard profile")
        if args.fixture:
            args.fixture.write_bytes(image.read_bytes())
        print("Built-in OCR recognized HELLO without installed language data")


if __name__ == "__main__":
    main()
