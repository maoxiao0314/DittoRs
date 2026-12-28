"""Package and verify Apple Silicon and Intel disk images on a macOS build host."""

import argparse
import errno
import platform
import plistlib
import shutil
import subprocess
import tempfile
import time
import tomllib
from pathlib import Path

from package import ROOT, stage_markdown, write_checksum

BINARIES = ("dittors", "dittors-cli")
DOCS = ("LICENSE", "README.md", "README_zh.md")
BUNDLE_ID = "io.github.maoxiao0314.dittors"


def build_dirs(host: str) -> dict[str, Path]:
    targets = {"arm64": "aarch64-apple-darwin", "x86_64": "x86_64-apple-darwin"}
    if host not in targets:
        raise SystemExit(f"Unsupported Mac build host: {host}")
    return {
        arch: ROOT / "target" / ("" if arch == host else target) / "release"
        for arch, target in targets.items()
    }


def dmg_name(version: str, arch: str) -> str:
    return f"DittoRs-{version}-macos-{arch}.dmg"


def stage_app(root: Path, bin_dir: Path, icon: Path, version: str, repo: str) -> Path:
    app = root / "DittoRs.app"
    contents = app / "Contents"
    executables = contents / "MacOS"
    resources = contents / "Resources"
    executables.mkdir(parents=True)
    resources.mkdir()
    info = {
        "CFBundleIdentifier": BUNDLE_ID,
        "CFBundleName": "DittoRs",
        "CFBundleExecutable": "dittors",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "CFBundleIconFile": "DittoRs.icns",
        "LSMinimumSystemVersion": "13.0",
        "NSHighResolutionCapable": True,
        "LSUIElement": True,
    }
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    for name in BINARIES:
        shutil.copyfile(bin_dir / name, executables / name)
        (executables / name).chmod(0o755)
    shutil.copyfile(icon, resources / info["CFBundleIconFile"])
    for name in DOCS:
        if name.endswith(".md"):
            stage_markdown(name, resources, DOCS, repo, f"v{version}")
        else:
            shutil.copyfile(ROOT / name, resources / name)
    return app


def run(*args: str | Path) -> None:
    print("+", *args, flush=True)
    subprocess.run(args, check=True)


def make_icon(stage: Path) -> Path:
    iconset = stage / "DittoRs.iconset"
    iconset.mkdir()
    run("xcrun", "swift", ROOT / "scripts/macos_icon.swift", ROOT / "assets/dittors.svg", iconset)
    icon = stage / "DittoRs.icns"
    run("iconutil", "-c", "icns", "-o", icon, iconset)
    return icon


def detach_test_image(mount: Path) -> None:
    # macOS can hold the mounted CLI open briefly after doctor exits.
    for delay in (1, 2, 4):
        try:
            run("hdiutil", "detach", mount)
            return
        except subprocess.CalledProcessError as error:
            if error.returncode != errno.EBUSY:
                raise
        time.sleep(delay)
    # Only our private, read-only test mount can reach this fallback.
    run("hdiutil", "detach", mount, "-force")


def check_image(dmg: Path, arch: str, stage: Path, icon: Path) -> None:
    run("hdiutil", "verify", dmg)
    mount = stage / f"mounted-{arch}"
    mount.mkdir()
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg)
    try:
        app = mount / "DittoRs.app"
        contents = app / "Contents"
        if (mount / "Applications").readlink() != Path("/Applications"):
            raise SystemExit("Invalid Applications shortcut")
        if (contents / "Resources/DittoRs.icns").read_bytes() != icon.read_bytes():
            raise SystemExit("Unexpected application icon")
        run("plutil", "-lint", contents / "Info.plist")
        run("codesign", "--verify", "--deep", "--strict", "--verbose=2", app)
        cli = contents / "MacOS/dittors-cli"
        run("codesign", "--verify", "--strict", "--verbose=2", cli)
        for name in BINARIES:
            binary = contents / "MacOS" / name
            run("lipo", "-info", binary)
            run("lipo", binary, "-verify_arch", arch)
        if arch == platform.machine():
            run(cli, "--data-dir", stage / "diagnostics", "doctor")
    finally:
        detach_test_image(mount)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="expected Git tag (vX.Y.Z)")
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        package = tomllib.load(manifest)["workspace"]["package"]
    version = package["version"]
    if args.tag is not None and args.tag != f"v{version}":
        parser.error(f"tag {args.tag!r} does not match v{version}")
    dist = args.dist.resolve()
    dist.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dist) as tmp:
        stage = Path(tmp)
        icon = make_icon(stage)
        artifacts = []
        for arch, bin_dir in build_dirs(platform.machine()).items():
            volume = stage / arch
            app = stage_app(volume, bin_dir, icon, version, package["repository"])
            (volume / "Applications").symlink_to("/Applications", target_is_directory=True)
            cli = app / "Contents/MacOS/dittors-cli"
            run("codesign", "--force", "--sign", "-", "--identifier", f"{BUNDLE_ID}.cli", cli)
            run("codesign", "--force", "--deep", "--sign", "-", app)
            dmg = stage / dmg_name(version, arch)
            run(
                "hdiutil", "create", "-volname", "DittoRs", "-srcfolder", volume,
                "-fs", "HFS+", "-format", "UDZO", "-o", dmg,
            )
            check_image(dmg, arch, stage, icon)
            artifacts.append(dmg)
        sums = b"".join(write_checksum(dmg) for dmg in artifacts)
        for dmg in artifacts:
            dmg.replace(dist / dmg.name)
            sidecar = dmg.with_suffix(".dmg.sha256")
            sidecar.replace(dist / sidecar.name)
        (dist / "SHA256SUMS.txt").write_bytes(sums)


if __name__ == "__main__":
    main()
