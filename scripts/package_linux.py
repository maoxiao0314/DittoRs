"""Build a portable Linux x86_64 archive and an amd64 Debian package with Python 3.11+."""

import argparse
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from pathlib import Path

from package import ROOT, stage_markdown, write_checksum

BINARIES = ("dittors", "dittors-cli")
DOCS = ("README.md", "README_zh.md", "LICENSE")


def inspect_elf(path: Path) -> None:
    with path.open("rb") as exe:
        header = exe.read(20)
    if header[:6] != b"\x7fELF\x02\x01" or header[18:] != b"\x3e\0":
        raise SystemExit(f"Expected an x86_64 Linux ELF in {path}")
    output = subprocess.check_output(["readelf", "--version-info", path], text=True)
    versions = re.findall(r"\bGLIBC_(\d+(?:\.\d+)+)\b", output)
    if not versions:
        raise SystemExit(f"Missing glibc symbol versions in {path}")
    highest = max(versions, key=lambda v: tuple(map(int, v.split("."))))
    print(f"{path.name}: GLIBC_{highest}")


def root_owner(member: tarfile.TarInfo) -> tarfile.TarInfo:
    member.uid = member.gid = 0
    member.uname = member.gname = "root"
    return member


def build_deb(stage: Path, version: str, repo: str) -> Path:
    debian = stage / "debian"
    root = debian / "dittors"
    control = root / "DEBIAN"
    control.mkdir()
    (debian / "control").write_text("Source: dittors\n\nPackage: dittors\nArchitecture: amd64\n")
    output = subprocess.check_output(
        ["dpkg-shlibdeps", "-O", *(f"debian/dittors/usr/bin/{name}" for name in BINARIES)],
        cwd=stage, text=True,
    )
    depends = re.search(r"^shlibs:Depends=(.+)$", output, re.MULTILINE)
    if not depends:
        raise SystemExit(f"dpkg-shlibdeps returned no dependencies: {output}")
    # GPUI loads Vulkan or EGL at runtime. Wayland and opening folders are optional.
    (control / "control").write_text(
        f"""Package: dittors
Version: {version}
Architecture: amd64
Section: utils
Priority: optional
Maintainer: DittoRs contributors <maoxiao0314@users.noreply.github.com>
Homepage: {repo}
Depends: {depends[1]}, libvulkan1 | libegl1
Recommends: libwayland-client0, libwayland-egl1, xdg-utils
Suggests: tesseract-ocr, tesseract-ocr-eng, tesseract-ocr-chi-sim, tesseract-ocr-chi-tra
Description: Clipboard history manager for X11 and Wayland
 Search and organize local clipboard history, import Ditto databases
 and manage backups from the desktop app or the command line.
""", encoding="utf-8")
    for path in root.rglob("*"):
        path.chmod(0o755 if path.is_dir() or path.parent == root / "usr/bin" else 0o644)
    root.chmod(0o755)
    deb = stage / f"dittors_{version}_amd64.deb"
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "--build", root, deb], check=True)
    return deb


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="expected Git tag (vX.Y.Z)")
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--out", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        package = tomllib.load(manifest)["workspace"]["package"]
    version, repo = package["version"], package["repository"]
    if args.tag != f"v{version}":
        parser.error(f"tag {args.tag!r} does not match v{version}")
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out) as tmp:
        stage = Path(tmp)
        portable = stage / "DittoRs"
        portable.mkdir()
        portable.chmod(0o755)
        for name in BINARIES:
            inspect_elf(args.bin_dir / name)
            shutil.copyfile(args.bin_dir / name, portable / name)
            (portable / name).chmod(0o755)
        (portable / "portable.flag").touch()
        for name in ("dittors.desktop", "dittors.svg"):
            shutil.copyfile(ROOT / "assets" / name, portable / name)
        for name in DOCS:
            if name.endswith(".md"):
                stage_markdown(name, portable, DOCS, repo, args.tag)
            else:
                shutil.copyfile(ROOT / name, portable / name)
        for path in portable.iterdir():
            if path.name not in BINARIES:
                path.chmod(0o644)
        archive = stage / f"dittors-{args.tag}-x86_64-unknown-linux-gnu.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(portable, arcname="DittoRs", filter=root_owner)

        usr = stage / "debian/dittors/usr"
        for folder, names in (
            ("bin", BINARIES),
            ("share/doc/dittors", DOCS),
            ("share/applications", ("dittors.desktop",)),
            ("share/icons/hicolor/scalable/apps", ("dittors.svg",)),
        ):
            (usr / folder).mkdir(parents=True)
            for name in names:
                (portable / name).rename(usr / folder / name)
        deb = build_deb(stage, version, repo)
        for artifact in (archive, deb):
            write_checksum(artifact)
            artifact.replace(args.out / artifact.name)
            checksum = stage / f"{artifact.name}.sha256"
            checksum.replace(args.out / checksum.name)


if __name__ == "__main__":
    main()
