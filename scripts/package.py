#!/usr/bin/env python3
"""Package a Windows x64 release with Python 3.11+ and optionally wixl."""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
RELEASE = ROOT / "target/x86_64-pc-windows-msvc/release"
DIST = ROOT / "target/dist"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="expected Git tag, e.g. v1.0.0")
    parser.add_argument("--zip-only", action="store_true", help="skip the MSI installer")
    args = parser.parse_args()
    with (ROOT / "Cargo.toml").open("rb") as f:
        version = tomllib.load(f)["workspace"]["package"]["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version) or any(
        int(n) > limit for n, limit in zip(version.split("."), (255, 255, 65535))
    ):
        parser.error(f"invalid MSI version: {version}")
    if args.tag is not None and args.tag != f"v{version}":
        parser.error(f"tag {args.tag!r} does not match v{version}")

    name = f"DittoRS-{version}-windows-x64"
    DIST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=DIST) as tmp:
        stage = Path(tmp)
        binaries = ("dittors.exe", "dittors-cli.exe")
        for path in binaries:
            shutil.copy(RELEASE / path, stage / path)
        (stage / "docs").mkdir()
        docs = ("LICENSE", "README.md", "README_zh.md", "docs/windows-config.example.toml")
        for path in docs:
            shutil.copyfile(ROOT / path, stage / path)

        portable = stage / f"{name}-portable.zip"
        with ZipFile(portable, "w", compression=ZIP_DEFLATED) as archive:
            for path in (*binaries, *docs):
                archive.write(stage / path, f"DittoRS/{path}")
            archive.writestr("DittoRS/portable.flag", b"")

        artifacts = [portable]
        if not args.zip_only:
            msi = stage / f"{name}.msi"
            shutil.copyfile(ROOT / "scripts/dittors.wxs", stage / "dittors.wxs")
            subprocess.run(
                ["wixl", "-a", "x64", "-D", f"Version={version}", "-o", msi.name, "dittors.wxs"],
                cwd=stage,
                check=True,
            )
            artifacts.append(msi)
        for artifact in artifacts:
            with artifact.open("rb") as f:
                digest = hashlib.file_digest(f, "sha256").hexdigest()
            checksum = stage / f"{artifact.name}.sha256"
            checksum.write_text(f"{digest}  {artifact.name}\n", encoding="ascii", newline="\n")
            artifact.replace(DIST / artifact.name)
            checksum.replace(DIST / checksum.name)
            print(digest, artifact.name)


if __name__ == "__main__":
    main()
