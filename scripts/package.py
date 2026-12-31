"""Package Windows binaries as a portable ZIP, WiX MSI or Inno Setup EXE."""

import argparse
import hashlib
import os
import posixpath
import re
import shutil
import struct
import subprocess
import tempfile
import tomllib
from pathlib import Path
from urllib.parse import quote, unquote, urlsplit
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
MSI_ASSETS = ("dittors.ico", "installer-banner.bmp", "installer-dialog.bmp")


def stage_license(stage: Path) -> None:
    # All desktop packages ship the CLI with the unmodified Tiny weights embedded.
    parts = ("LICENSE", "assets/ocr/NOTICE.txt", "assets/ocr/LICENSE-2.0.txt")
    (stage / "LICENSE").write_bytes(b"\n".join((ROOT / name).read_bytes() for name in parts))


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


BLOCKS = re.compile(r"^ {0,3}(`{3,}|~{3,})[^\n]*\n.*?(?:^ {0,3}\1[ \t]*$|\Z)|<!--.*?-->", re.M | re.S)
INLINE_CODE = re.compile(r"(?<!`)(`+)(?!`)[^\n]*?(?<!`)\1(?!`)")
LINKS = re.compile(
    r"(?:\]\(\s*|^ {0,3}\[[^\]\n]+\]:\s+)(?:<(?P<angle>[^>\n]+)>|(?P<link>(?:[^\s()<>]|\([^()\s]*\))+))"
    r"""|\b(?P<attr>href|src|srcset)\s*=\s*["'](?P<html>[^"'\n]+)["']""",
    re.M | re.I,
)


def markdown_prose(text: str) -> str:
    """Mask comments and code examples while preserving source offsets."""
    text = BLOCKS.sub(lambda m: re.sub(r"[^\n]", " ", m[0]), text)
    return INLINE_CODE.sub(lambda m: " " * len(m[0]), text)


def link_spans(prose: str):
    for match in LINKS.finditer(prose):
        if (match["attr"] or "").lower() == "srcset":
            start = match.start("html")
            for item in re.finditer(r"(?:^|,)\s*([^\s,]+)", match["html"]):
                yield start + item.start(1), start + item.end(1)
        else:
            yield match.span(match.lastgroup)


def stage_markdown(path: str, stage: Path, files: tuple[str, ...], repo: str, tag: str) -> None:
    source = (ROOT / path).read_text(encoding="utf-8")
    chunks = []
    last = 0
    for start, end in link_spans(markdown_prose(source)):
        link = source[start:end]
        url = urlsplit(link)
        if url.scheme or url.netloc or not url.path:
            continue
        target = posixpath.normpath(posixpath.join(posixpath.dirname(path), unquote(url.path)))
        if target in files:
            continue
        base = f"{repo}/blob/{tag}/"
        if target.startswith("assets/screenshots/"):
            slug = repo.removeprefix("https://github.com/")
            base = f"https://raw.githubusercontent.com/{slug}/{tag}/"
        chunks.extend((source[last:start], base + quote(target) + link[len(url.path):]))
        last = end
    text = "".join(chunks) + source[last:]
    (stage / path).write_text(text, encoding="utf-8", newline="\n")


def check_machine(path: Path, expected: int) -> None:
    with path.open("rb") as exe:
        header = exe.read(64)
        if len(header) != 64 or header[:2] != b"MZ":
            raise SystemExit(f"Invalid PE header in {path}")
        exe.seek(int.from_bytes(header[60:], "little"))
        if exe.read(6) != b"PE\0\0" + expected.to_bytes(2, "little"):
            raise SystemExit(f"Expected PE machine {expected:#06x} in {path}")


def wizard_icon(icon: Path) -> bytes:
    """Reuse the 96px PNG already in the executable icon."""
    data = icon.read_bytes()
    count = int.from_bytes(data[4:6], "little")
    for width, height, size, offset in struct.iter_unpack("<BB6xII", data[6:6 + count * 16]):
        if width == height == 96 and data.startswith(b"\x89PNG\r\n\x1a\n", offset):
            return data[offset:offset + size]
    raise SystemExit("Missing 96px PNG in " + str(icon))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="expected Git tag (vX.Y.Z)")
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--arm64-bin-dir", type=Path, help="include ARM64 alongside x64")
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--zip-only", action="store_true", help="skip the MSI installer")
    mode.add_argument("--iscc", type=Path, help="build only a quick installer with ISCC")
    parser.add_argument("--setup-arch", choices=("x64", "arm64"))
    args = parser.parse_args()
    if bool(args.iscc) != bool(args.setup_arch) or (args.iscc and args.arm64_bin_dir):
        parser.error("quick setup needs --iscc, --setup-arch and a single --bin-dir")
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
            if path == "LICENSE":
                stage_license(stage)
            elif path.endswith(".md"):
                stage_markdown(path, stage, docs + binaries, package["repository"], tag)
            else:
                shutil.copyfile(ROOT / path, stage / path)

        builds = [("x86_64", "x64", 0x8664, args.bin_dir)]
        if args.arm64_bin_dir:
            builds.append(("aarch64", "arm64", 0xAA64, args.arm64_bin_dir))
        if args.iscc:
            builds = [("", args.setup_arch, 0x8664 if args.setup_arch == "x64" else 0xAA64, args.bin_dir)]
            (stage / "assets").mkdir()
            shutil.copyfile(ROOT / "assets/dittors.ico", stage / "assets/dittors.ico")
            (stage / "assets/wizard.png").write_bytes(wizard_icon(stage / "assets/dittors.ico"))
            script = (ROOT / "scripts/dittors.iss").read_text(encoding="utf-8")
            (stage / "dittors.iss").write_text(script, encoding="utf-8-sig")
        elif not args.zip_only:
            for name in ("dittors.wxs", "dittors.wxl"):
                shutil.copyfile(ROOT / "scripts" / name, stage / name)
            license_text = (stage / "LICENSE").read_text(encoding="ascii")
            (stage / "License.rtf").write_text(license_rtf(license_text), encoding="ascii")
            (stage / "assets").mkdir()
            for asset in MSI_ASSETS:
                shutil.copyfile(ROOT / "assets" / asset, stage / "assets" / asset)
            wix = Path(os.environ["WIX"]) / "bin" if os.environ.get("WIX") else Path()

        artifacts = []
        for cpu, arch, machine, binary_dir in builds:
            for path in binaries:
                shutil.copyfile(binary_dir / path, stage / path)
                check_machine(stage / path, machine)
            if args.iscc:
                subprocess.run(
                    [args.iscc.resolve(), "/Qp", f"/DAppVersion={version}", f"/DArch={arch}", "dittors.iss"],
                    cwd=stage, check=True,
                )
                artifacts.append(stage / f"DittoRs-{version}-windows-{arch}-setup.exe")
                continue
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
        for artifact in artifacts:
            artifact.replace(dist / artifact.name)
            checksum = stage / f"{artifact.name}.sha256"
            checksum.replace(dist / checksum.name)
        if not args.iscc:
            manifest = stage / "SHA256SUMS.txt"
            manifest.write_bytes(b"".join(sums))
            manifest.replace(dist / manifest.name)


if __name__ == "__main__":
    main()
