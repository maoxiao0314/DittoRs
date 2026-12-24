# Verify a release

Download the package and `SHA256SUMS.txt` from the same [release](https://github.com/maoxiao0314/DittoRs/releases). Since v0.6.0, the [release workflow](../.github/workflows/release.yml) has published GitHub build attestations for the Windows MSIs and ZIPs and the checksum list. Starting with v0.7.0, the same list and attestations cover the Linux `.deb` and `.tar.gz` too. Windows installers and executables have no Authenticode signature.

Use the GitHub CLI to check both files. Change the filename and tag to match your download. If the hash differs or verification fails, do not run the download.

## Linux

Run these commands in a directory containing only the downloaded package and the checksum list. Check that the `OK` line names your package.

```sh
(
    set -e
    for file in dittors_0.7.0_amd64.deb SHA256SUMS.txt; do
        gh attestation verify "$file" --repo maoxiao0314/DittoRs \
            --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml \
            --source-ref refs/tags/v0.7.0
    done
    sha256sum --check --ignore-missing SHA256SUMS.txt
)
```

## Windows

In PowerShell, compare the hash with the line for that exact filename.

```powershell
$package = 'DittoRs-0.7.0-windows-x64.msi'
Get-FileHash -Algorithm SHA256 -LiteralPath $package
Get-Content -LiteralPath .\SHA256SUMS.txt

foreach ($file in $package, 'SHA256SUMS.txt') {
    gh attestation verify $file --repo maoxiao0314/DittoRs --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml --source-ref refs/tags/v0.7.0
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
