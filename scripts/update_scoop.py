"""Check the Windows release ZIPs. Use --write only with downloaded release assets."""

import argparse
import hashlib
import json
import tomllib
from pathlib import Path
from zipfile import Path as ZipPath, ZipFile

from package import check_machine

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
    if update["hash"]["url"] != "$url.sha256" or manifest["persist"] != "data":
        parser.error("expected the ZIP checksum sidecar and a persistent data directory")

    sums = (args.dist / "SHA256SUMS.txt").read_text(encoding="ascii").splitlines()
    arm = any("aarch64-" in line or "-arm64.msi" in line for line in sums)
    if not arm and (any(args.dist.glob(f"dittors-v{version}-aarch64-*.zip*")) or
                    (args.write and "arm64" in manifest["architecture"])):
        parser.error("missing ARM64 package in SHA256SUMS.txt")

    for key, cpu, machine in [("64bit", "x86_64", 0x8664), ("arm64", "aarch64", 0xAA64)]:
        if key == "arm64" and not arm:
            continue
        name = f"dittors-v{version}-{cpu}-pc-windows-msvc.zip"
        template = ("https://github.com/maoxiao0314/DittoRs/releases/download/v$version/"
                    f"dittors-v$version-{cpu}-pc-windows-msvc.zip")
        if key == "arm64":
            update["architecture"].setdefault(key, {"url": template})
        if update["architecture"][key]["url"] != template:
            parser.error(f"unexpected Scoop download URL for {key}")
        digest = verify_zip(args.dist, name, machine, sums, manifest)
        manifest["architecture"][key] = {"url": template.replace("$version", version), "hash": digest}
        print(f"Scoop {version}  {digest}  {name}")

    if args.write:
        manifest["version"] = version
        BUCKET.write_text(json.dumps(manifest, indent=4) + "\n", encoding="utf-8", newline="\n")


def verify_zip(dist, name, machine, sums, manifest):
    package = dist / name
    with package.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    line = f"{digest}  {name}"
    sidecar = (dist / f"{name}.sha256").read_text(encoding="ascii").splitlines()
    if [s for s in sums if s.endswith(f"  {name}")] != [line] or sidecar != [line]:
        raise SystemExit(f"missing, duplicate or incorrect checksum for {name}")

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
                raise SystemExit("unexpected Windows path in the release ZIP")
            if parts[0].casefold() == "data":
                raise SystemExit("release ZIP must not ship user data")
            key = member.rstrip("/").casefold()
            if key in seen:
                raise SystemExit("duplicate Windows path in the release ZIP")
            seen.add(key)
        for path in [*manifest["bin"], "portable.flag"]:
            if prefix + path not in files:
                raise SystemExit(f"expected exactly one {prefix}{path}")
        for path in manifest["bin"]:
            check_machine(ZipPath(archive, prefix + path), machine)
    return digest


if __name__ == "__main__":
    main()
