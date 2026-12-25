# Verify a release

Download the package and `SHA256SUMS.txt` from the same [release](https://github.com/maoxiao0314/DittoRs/releases). The [release workflow](../.github/workflows/release.yml) attests all eight packages, their individual checksum files and the combined list. Windows installers and executables have no Authenticode signature. The macOS app is signed ad hoc and has no Apple notarization.

Use the GitHub CLI to check both files. Change the filename and tag to match your download. If the hash differs or verification fails, do not run the download.

## Linux

Run these commands in a directory containing only the downloaded package and the checksum list. Check that the `OK` line names your package.

```sh
(
    set -e
    for file in dittors_0.10.0_amd64.deb SHA256SUMS.txt; do
        gh attestation verify "$file" --repo maoxiao0314/DittoRs \
            --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml \
            --source-ref refs/tags/v0.10.0
    done
    sha256sum --check --ignore-missing SHA256SUMS.txt
)
```

## macOS

Choose `arm64` for Apple Silicon or `x86_64` for Intel. Verify GitHub provenance and the checksum before opening the image. The embedded ad hoc signature lets macOS check bundle integrity. It carries no verified developer identity.

```sh
(
    set -e
    dmg=DittoRs-0.10.0-macos-arm64.dmg
    for file in "$dmg" SHA256SUMS.txt; do
        gh attestation verify "$file" --repo maoxiao0314/DittoRs \
            --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml \
            --source-ref refs/tags/v0.10.0
    done
    shasum -a 256 "$dmg" | grep -Fx -f - SHA256SUMS.txt
    hdiutil verify "$dmg"
)
```

After copying the app to Applications, run `codesign --verify --deep --strict --verbose=2 /Applications/DittoRs.app`. See [first launch](../README.md#macos) for Gatekeeper and Accessibility.

## Windows

In PowerShell, compare the hash with the line for that exact filename.

```powershell
$package = 'DittoRs-0.10.0-windows-x64.msi'
Get-FileHash -Algorithm SHA256 -LiteralPath $package
Get-Content -LiteralPath .\SHA256SUMS.txt

foreach ($file in $package, 'SHA256SUMS.txt') {
    gh attestation verify $file --repo maoxiao0314/DittoRs --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml --source-ref refs/tags/v0.10.0
    if ($LASTEXITCODE) { throw "Verification failed for $file" }
}
```

## Windows targets

The [CI matrix](../.github/workflows/ci.yml) builds both MSVC targets on Windows x64 and checks the PE machine type and runtime imports. Tag runs pass the checked binaries to the package job. For a local build with the MSVC ARM64 cross tools and WiX 3.14 installed, run the following from the repository root.

```powershell
rustup target add aarch64-pc-windows-msvc
cargo build --locked --release --workspace --target x86_64-pc-windows-msvc --target aarch64-pc-windows-msvc
python scripts/package.py --bin-dir target/x86_64-pc-windows-msvc/release --arm64-bin-dir target/aarch64-pc-windows-msvc/release
```

Both installers use the existing per-user upgrade family. Separate component IDs distinguish the native EXEs. Same-version major upgrades let an ARM64 MSI replace the x64 build of the same release. CI checks the MSI platform metadata for both targets and runs installation and removal on x64. Native ARM64 installation, architecture switching and desktop behavior require an ARM64 machine. Scoop checks each portable ZIP. WinGet reads both MSI product codes and the shared upgrade code from the published installers.
