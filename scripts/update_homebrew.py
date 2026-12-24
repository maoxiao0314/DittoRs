"""Verify both macOS disk images. Only --write updates the published Homebrew tap."""

import argparse
import hashlib
import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CASK = ROOT / "Casks/dittors.rb"


def verify_dmgs(dist: Path, version: str, *, candidate: bool = False) -> dict[str, str]:
    sums = {}
    if not candidate:
        for line in (dist / "SHA256SUMS.txt").read_text(encoding="ascii").splitlines():
            match = re.fullmatch(r"([0-9a-f]{64})  ([\w.-]+)", line)
            if not match or match[2] in sums:
                raise SystemExit("malformed or duplicate entry in SHA256SUMS.txt")
            sums[match[2]] = match[1]

    hashes = {}
    for arch in ("arm64", "x86_64"):
        name = f"DittoRs-{version}-macos-{arch}.dmg"
        with (dist / name).open("rb") as image:
            digest = hashlib.file_digest(image, "sha256").hexdigest()
        sidecar = (dist / f"{name}.sha256").read_text(encoding="ascii").splitlines()
        if sidecar != [f"{digest}  {name}"] or (not candidate and sums.get(name) != digest):
            raise SystemExit(f"missing or incorrect checksum for {name}")
        hashes[arch] = digest
    return hashes


def render_cask(version: str, hashes: dict[str, str]) -> str:
    return f'''cask "dittors" do
  arch arm: "arm64", intel: "x86_64"

  version "{version}"
  sha256 arm:   "{hashes["arm64"]}",
         intel: "{hashes["x86_64"]}"

  url "https://github.com/maoxiao0314/DittoRs/releases/download/v#{{version}}/DittoRs-#{{version}}-macos-#{{arch}}.dmg"
  name "DittoRs"
  desc "Clipboard manager with local search and offline OCR"
  homepage "https://github.com/maoxiao0314/DittoRs"

  depends_on macos: :ventura

  app "DittoRs.app"
  binary "#{{appdir}}/DittoRs.app/Contents/MacOS/dittors-cli"

  zap trash: [
    "~/Library/Application Support/DittoRs/config.toml",
    "~/Library/LaunchAgents/io.github.maoxiao0314.dittors.plist",
  ]

  caveats <<~EOS
    DittoRs is signed ad hoc and has not been notarized. If Gatekeeper blocks
    the first launch, verify the download before choosing Open Anyway in
    System Settings > Privacy & Security.
    Allow DittoRs under Privacy & Security > Accessibility for automatic paste.
    Without permission, paste manually with Command-V.
  EOS
end
'''


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true", help="update Casks/dittors.rb")
    mode.add_argument("--candidate", action="store_true", help="use only DMGs and sidecars in CI")
    parser.add_argument("--output", type=Path, help="temporary cask path for --candidate")
    args = parser.parse_args()
    if args.candidate != bool(args.output):
        parser.error("--candidate and --output must be supplied together")
    if args.output and args.output.resolve() == CASK.resolve():
        parser.error("candidate builds cannot update the published cask")

    with (ROOT / "Cargo.toml").open("rb") as f:
        version = tomllib.load(f)["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        parser.error(f"invalid release version: {version}")
    try:
        hashes = verify_dmgs(args.dist, version, candidate=args.candidate)
    except OSError as error:
        parser.error(str(error))
    for arch, digest in hashes.items():
        print(f"Homebrew {version}  {digest}  DittoRs-{version}-macos-{arch}.dmg")
    if args.write or args.candidate:
        path = args.output or CASK
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(render_cask(version, hashes), encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
