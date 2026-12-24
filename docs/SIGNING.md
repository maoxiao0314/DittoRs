# Verify Windows releases

The Windows installers and executables currently have no Authenticode signature. Starting with v0.6.0, the [release workflow](../.github/workflows/release.yml) publishes GitHub build attestations for both MSIs, both ZIPs and `SHA256SUMS.txt`.

Download the package and `SHA256SUMS.txt` from the same [release](https://github.com/maoxiao0314/DittoRs/releases). In PowerShell, replace the example filename with your download. Compare the SHA-256 hash with the line for that exact filename, then verify both files with the GitHub CLI.

```powershell
$package = 'DittoRs-0.6.0-windows-x64.msi'
Get-FileHash -Algorithm SHA256 -LiteralPath $package
Get-Content -LiteralPath .\SHA256SUMS.txt

foreach ($file in $package, 'SHA256SUMS.txt') {
    gh attestation verify $file --repo maoxiao0314/DittoRs --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml
    if ($LASTEXITCODE) { throw "Verification failed for $file" }
}
```

Check that the verified workflow and tag match the intended release. If the hash differs or verification fails, do not run the download.

## Windows targets

The [CI matrix](../.github/workflows/ci.yml) builds both MSVC targets on Windows x64 and checks the PE machine type and runtime imports. Tag runs pass the checked binaries to the package job. For a local build with the MSVC ARM64 cross tools and WiX 3.14 installed, run the following from the repository root.

```powershell
rustup target add aarch64-pc-windows-msvc
cargo build --locked --release --workspace --target x86_64-pc-windows-msvc --target aarch64-pc-windows-msvc
python scripts/package.py --bin-dir target/x86_64-pc-windows-msvc/release --arm64-bin-dir target/aarch64-pc-windows-msvc/release
```

Both installers use the existing per-user upgrade family. Separate component IDs distinguish the native EXEs. Same-version major upgrades let an ARM64 MSI replace the x64 build of the same release. CI checks the MSI platform metadata for both targets and runs installation and removal on x64. Native ARM64 installation, architecture switching and desktop behavior require an ARM64 machine. Scoop checks each portable ZIP. WinGet reads both MSI product codes and the shared upgrade code from the published installers.
