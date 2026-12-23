"""Check a Windows release ZIP. Use --write only with downloaded release assets."""

import argparse
import hashlib
import json
import tomllib
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
BUCKET = ROOT / "bucket/dittors.json"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    parser.add_argument("--write", action="store_true", help="update the tracked bucket")
    args = parser.parse_args()
    with (ROOT / "Cargo.toml").open("rb") as f:
        version = tomllib.load(f)["workspace"]["package"]["version"]
    manifest = json.loads(BUCKET.read_text(encoding="utf-8"))
    update = manifest["autoupdate"]
    url = update["architecture"]["64bit"]["url"].replace("$version", version)
    name = f"dittors-v{version}-x86_64-pc-windows-msvc.zip"
    if url != f"https://github.com/maoxiao0314/DittoRs/releases/download/v{version}/{name}":
        parser.error("Scoop download URL does not match the Windows release")
    if update["hash"]["url"] != "$url.sha256" or manifest["persist"] != "data":
        parser.error("expected the ZIP checksum sidecar and a persistent data directory")

    package = args.dist / name
    with package.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    line = f"{digest}  {name}"
    sums = (args.dist / "SHA256SUMS.txt").read_text(encoding="ascii").splitlines()
    sidecar = (args.dist / f"{name}.sha256").read_text(encoding="ascii").splitlines()
    if [s for s in sums if s.endswith(f"  {name}")] != [line] or sidecar != [line]:
        parser.error(f"missing, duplicate or incorrect checksum for {name}")

    with ZipFile(package) as archive:
        prefix = manifest["extract_dir"] + "/"
        files = archive.namelist()
        seen = set()
        for member in files:
            parts = member.removeprefix(prefix).rstrip("/").split("/")
            if (
                not member.startswith(prefix)
                or "\\" in member
                or ":" in member
                or any(not p or p.endswith((".", " ")) for p in parts)
            ):
                parser.error("unexpected Windows path in the release ZIP")
            if parts[0].casefold() == "data":
                parser.error("release ZIP must not ship user data")
            key = member.rstrip("/").casefold()
            if key in seen:
                parser.error("duplicate Windows path in the release ZIP")
            seen.add(key)
        for path in [*manifest["bin"], "portable.flag"]:
            if prefix + path not in files:
                parser.error(f"expected exactly one {prefix}{path}")

    if args.write:
        manifest["version"] = version
        manifest["architecture"]["64bit"] = {"url": url, "hash": digest}
        BUCKET.write_text(json.dumps(manifest, indent=4) + "\n", encoding="utf-8", newline="\n")
    print(f"Scoop {version}  {digest}  {name}")


if __name__ == "__main__":
    main()
