"""Package Windows x64 and optional ARM64 releases with Python 3.11+ and WiX Toolset 3.14."""

import argparse
import hashlib
import os
import posixpath
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path
from urllib.parse import urlsplit
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]


def license_rtf(text: str) -> str:
    escaped = re.sub(r"[\\{}]", r"\\\g<0>", text)
    return r"{\rtf1\ansi\deff0{\fonttbl{\f0 Segoe UI;}}\fs18 " + escaped.replace("\n", "\\par\n") + "}"


def write_checksum(artifact: Path) -> bytes:
    with artifact.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    line = f"{digest}  {artifact.name}\n".encode("ascii")
    artifact.with_name(f"{artifact.name}.sha256").write_bytes(line)
    print(digest, artifact.name)
    return line


def stage_markdown(path: str, stage: Path, files: tuple[str, ...], repo: str, tag: str) -> None:
    def rewrite(match: re.Match[str]) -> str:
        prefix, link = match.groups()
        url = urlsplit(link)
        if url.scheme or url.netloc or not url.path:
            return match[0]
        target = posixpath.normpath(posixpath.join(posixpath.dirname(path), url.path))
        if target in files:
            return match[0]
        base = f"{repo}/blob/{tag}/"
        if target.startswith("assets/screenshots/"):
            slug = repo.removeprefix("https://github.com/")
            base = f"https://raw.githubusercontent.com/{slug}/{tag}/"
        return prefix + base + target + link[len(url.path):]

    links = r"""(\]\(|(?:src|srcset|href)=["']|^\[[^\]]+\]:\s+)([^\s)"']+)"""
    source = (ROOT / path).read_text(encoding="utf-8")
    text = re.sub(links, rewrite, source, flags=re.MULTILINE)
    (stage / path).write_text(text, encoding="utf-8", newline="\n")


def check_machine(path: Path, expected: int) -> None:
    with path.open("rb") as exe:
        header = exe.read(64)
        if len(header) != 64 or header[:2] != b"MZ":
            raise SystemExit(f"Invalid PE header in {path}")
        exe.seek(int.from_bytes(header[60:], "little"))
        if exe.read(6) != b"PE\0\0" + expected.to_bytes(2, "little"):
            raise SystemExit(f"Expected PE machine {expected:#06x} in {path}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="expected Git tag (vX.Y.Z)")
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--arm64-bin-dir", type=Path, help="include ARM64 alongside x64")
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    parser.add_argument(
        "--zip-only", action="store_true", help="skip the MSI installer"
    )
    args = parser.parse_args()
    with (ROOT / "Cargo.toml").open("rb") as f:
        package = tomllib.load(f)["workspace"]["package"]
        version = package["version"]
    if not re.fullmatch(r"\d+\.\d+\.\d+", version) or any(
        int(n) > limit for n, limit in zip(version.split("."), (255, 255, 65535))
    ):
        parser.error(f"invalid MSI version: {version}")
    if args.tag is not None and args.tag != f"v{version}":
        parser.error(f"tag {args.tag!r} does not match v{version}")

    tag = f"v{version}"
    dist = args.dist.resolve()
    dist.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dist) as tmp:
        stage = Path(tmp)
        binaries = ("dittors.exe", "dittors-cli.exe")
        docs = (
            "LICENSE",
            "README.md",
            "README_zh.md",
            "CHANGELOG.md",
            "docs/windows-config.example.toml",
        )
        for path in docs:
            (stage / path).parent.mkdir(parents=True, exist_ok=True)
            if path.endswith(".md"):
                stage_markdown(path, stage, docs + binaries, package["repository"], tag)
            else:
                shutil.copyfile(ROOT / path, stage / path)

        builds = [("x86_64", "x64", 0x8664, args.bin_dir)]
        if args.arm64_bin_dir:
            builds.append(("aarch64", "arm64", 0xAA64, args.arm64_bin_dir))
        if not args.zip_only:
            for name in ("dittors.wxs", "dittors.wxl"):
                shutil.copyfile(ROOT / "scripts" / name, stage / name)
            license_text = (stage / "LICENSE").read_text(encoding="ascii")
            (stage / "License.rtf").write_text(license_rtf(license_text), encoding="ascii")
            (stage / "assets").mkdir()
            shutil.copyfile(ROOT / "assets/dittors.ico", stage / "assets/dittors.ico")
            wix = Path(os.environ["WIX"]) / "bin" if os.environ.get("WIX") else Path()

        artifacts = []
        for cpu, arch, machine, binary_dir in builds:
            for path in binaries:
                shutil.copyfile(binary_dir / path, stage / path)
                check_machine(stage / path, machine)
            portable = stage / f"dittors-{tag}-{cpu}-pc-windows-msvc.zip"
            with ZipFile(portable, "w", compression=ZIP_DEFLATED) as archive:
                for path in (*binaries, *docs):
                    archive.write(stage / path, f"DittoRs/{path}")
                archive.writestr("DittoRs/portable.flag", b"")
            artifacts.append(portable)
            if args.zip_only:
                continue
            msi = stage / f"DittoRs-{version}-windows-{arch}.msi"
            subprocess.run(
                [wix / "candle.exe", "-arch", arch, f"-dVersion={version}", "dittors.wxs"],
                cwd=stage,
                check=True,
            )
            subprocess.run(
                [wix / "light.exe", "-ext", "WixUIExtension", "-ext", "WixUtilExtension",
                 "-loc", "dittors.wxl", "-out", msi.name, "dittors.wixobj"],
                cwd=stage,
                check=True,
            )
            artifacts.append(msi)
        sums = [write_checksum(artifact) for artifact in artifacts]
        manifest = stage / "SHA256SUMS.txt"
        manifest.write_bytes(b"".join(sums))
        for artifact in artifacts:
            artifact.replace(dist / artifact.name)
            checksum = stage / f"{artifact.name}.sha256"
            checksum.replace(dist / checksum.name)
        manifest.replace(dist / manifest.name)


if __name__ == "__main__":
    main()
