# Verify a release

Download the package and `SHA256SUMS.txt` from the same [release](https://github.com/maoxiao0314/DittoRs/releases). The [release workflow](../.github/workflows/release.yml) attests each package, its individual checksum file and the combined list. Windows installers and executables have no Authenticode signature. The macOS app is signed ad hoc and has no Apple notarization.

Use the GitHub CLI to check both files. The commands constrain the repository, workflow and source tag. To also pin the source commit, run `git rev-parse 'v0.11.10^{commit}'` in a trusted checkout with the release tag. Pass that full commit ID to each verification with `--source-digest`. The annotated tag object has a different ID. Change the filename and tag to match your download. If the hash differs or verification fails, do not run the download.

## Linux

Run these commands in a directory containing only the downloaded package and the checksum list. Check that the `OK` line names your package.

```sh
(
    set -e
    for file in dittors_0.11.10_amd64.deb SHA256SUMS.txt; do
        gh attestation verify "$file" --repo maoxiao0314/DittoRs \
            --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml \
            --source-ref refs/tags/v0.11.10
    done
    sha256sum --check --ignore-missing SHA256SUMS.txt
)
```

## macOS

Choose `arm64` for Apple Silicon or `x86_64` for Intel. Verify GitHub provenance and the checksum before opening the image. The embedded ad hoc signature lets macOS check bundle integrity. It carries no verified developer identity.

```sh
(
    set -e
    dmg=DittoRs-0.11.10-macos-arm64.dmg
    for file in "$dmg" SHA256SUMS.txt; do
        gh attestation verify "$file" --repo maoxiao0314/DittoRs \
            --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml \
            --source-ref refs/tags/v0.11.10
    done
    shasum -a 256 "$dmg" | grep -Fx -f - SHA256SUMS.txt
    hdiutil verify "$dmg"
)
```

After copying the app to Applications, run `codesign --verify --deep --strict --verbose=2 /Applications/DittoRs.app`. See [first launch](../README.md#macos) for Gatekeeper and Accessibility.

## Windows

In PowerShell, compare the hash with the line for that exact filename.

```powershell
$package = 'DittoRs-0.11.10-windows-x64.msi'
$ErrorActionPreference = 'Stop'
foreach ($file in $package, 'SHA256SUMS.txt') {
    gh attestation verify $file --repo maoxiao0314/DittoRs --signer-workflow maoxiao0314/DittoRs/.github/workflows/release.yml --source-ref refs/tags/v0.11.10
    if ($LASTEXITCODE) { throw "Verification failed for $file" }
}
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $package).Hash.ToLowerInvariant()
if ("$hash  $package" -cnotin (Get-Content -LiteralPath .\SHA256SUMS.txt)) {
    throw "Missing or mismatched checksum for $package"
}
```

## Windows targets

The [CI matrix](../.github/workflows/ci.yml) builds both MSVC targets on Windows x64 and checks the PE machine type and runtime imports. Tag runs pass the checked binaries to the package job. For a local build with the MSVC ARM64 cross tools and WiX 3.14 installed, run the following from the repository root.

```powershell
rustup target add aarch64-pc-windows-msvc
cargo build --locked --release --workspace --target x86_64-pc-windows-msvc --target aarch64-pc-windows-msvc
python scripts/package.py --bin-dir target/x86_64-pc-windows-msvc/release --arm64-bin-dir target/aarch64-pc-windows-msvc/release
```

Both MSIs use the existing per-user upgrade family. Separate component IDs distinguish the native EXEs. Same-version major upgrades let an ARM64 MSI replace the x64 build of the same release. CI checks the MSI platform metadata for both targets and runs installation and removal on x64. Native ARM64 installation, architecture switching and desktop behavior require an ARM64 machine. The Scoop manifest lists a separate hash for each portable ZIP. The [WinGet manifest generator](../scripts/New-WinGetManifest.ps1) reads the product codes and shared upgrade code from the two MSIs. Publishing the GitHub release does not submit a WinGet update.

The new [quick installer](../scripts/dittors.iss) uses [Inno Setup](https://jrsoftware.org/isdl.php) at build time only. For a local x64 build with ISCC on PATH, run the following from the repository root.

```powershell
$bin = 'target/x86_64-pc-windows-msvc/release'
$version = (Get-Item "$bin/dittors.exe").VersionInfo.FileVersion
./scripts/Build-FastSetup.ps1 -BinDir $bin -Architecture x64 -OutputDir target/dist -Version $version
```

Set the architecture to `arm64` and use the corresponding ARM64 binaries for the other package. CI checks the downloaded compiler's SHA-256 before running it. The release job includes both setup EXEs in the checksum list and build provenance. Only run a setup EXE after verifying its own filename, tag and hash.

## Windows upgrade recovery

Save edits, finish imports and exit DittoRs from the tray. The [Files in Use dialog](https://learn.microsoft.com/en-us/windows/win32/msi/msirmfilesinuse-dialog) lets Windows close the registered application. It can appear even on a successful update.

[Error 1926](https://learn.microsoft.com/en-us/windows/win32/msi/windows-installer-error-messages) with error 5 on `Config.Msi\*.rbf` means Windows Installer was denied permission to secure a rollback file on that volume. Windows can log this during cleanup even when the install succeeds. Let setup finish and verify the installed version before retrying.

If a v0.11.6 wizard ends up partly off-screen, use Alt+Tab to select Setup. Press Alt+Space, select **Move**, then use an arrow key, the mouse and Enter to bring it back. If it shows **Setup complete**, click **Finish**. Repair reinstalls program files and cannot move a window. New builds put the optional launch checkbox before installation and close on success.

For regular same-folder maintenance on a non-system drive, **Update** or **Repair** uses [Windows Installer progress mode](https://learn.microsoft.com/en-us/windows/win32/msi/standard-installer-command-line-options#passive). Windows handles open files through Restart Manager. This mode avoids a prompt per rollback file and keeps a separate error log in `%TEMP%\DittoRs-update-{ProductCode}.log` or `%TEMP%\DittoRs-repair-{ProductCode}.log`. It does not grant additional permissions. The wizard waits for the operation and treats a nonzero result as incomplete. The v0.11.6 package uses progress mode for updates only. If the log shows 3010, Windows requires a restart to finish.

1. Check **Settings → Apps → Installed apps** under the same Windows account. Starting with 0.11.6, removal of the previous product is part of the [upgrade transaction](https://docs.firegiant.com/wix3/xsd/wix/majorupgrade/). This lets Windows roll it back if installation fails. An earlier failed update can leave no registered product.
2. If the entry is gone, run the verified MSI once and accept the default program folder, `%LOCALAPPDATA%\Programs\DittoRS`. The normal profile is separate, at `%LOCALAPPDATA%\DittoRS`. Keep any existing profile overrides. Do not point the installer at a profile.
3. If Windows still refuses access, leave the registered copy in place and use the [ZIP with the existing profile](#offline-windows-installation). Keep only one copy running. Do not delete `Config.Msi`, take ownership of it, change its permissions or disable rollback.

## Offline Windows installation

**Quick setup EXE.** Verify the matching `-setup.exe` using the same steps as the MSI. To switch installers, exit DittoRs and remove the previous installation in **Installed apps** first. Leave the data folder in place. Quick setup through v0.11.8 needs a manual upgrade. Builds with **Update and restart** can download and verify the matching Quick setup executable in the app. Offline, quit and run the verified EXE yourself.

**Portable ZIP.** Verify the ZIP for your CPU. For a new portable profile, extract the whole archive to a writable folder and run `dittors.exe`. To keep the default MSI profile, back it up and exit DittoRs first. Extract a **fresh** ZIP into a separate folder, such as `%LOCALAPPDATA%\Programs\DittoRs-ZIP`. Before starting the app, rename `portable.flag` to `portable.flag.off` in that folder. From PowerShell in the extracted folder, run `.\dittors-cli.exe stats` and check the clip count. Launch `dittors.exe` and pin it to Start if desired. This route has no MSI repair or uninstall entry. To remove it, turn off login startup, exit and remove just that program folder.

Keep the flag for a portable installation that already has a `data` folder. The flag selects a profile, it does not move data. Without it, both executables use `%LOCALAPPDATA%\DittoRS` unless you set `DITTORS_DATA_DIR` or pass `--data-dir`. Keep the ZIP separate from any MSI-managed folder. If you switch editions, check that shortcuts and login startup point to the intended copy.

**If you need MSI.** Windows Installer [checks software restriction policy](https://learn.microsoft.com/en-us/windows/win32/msi/windows-installer-and-software-restriction-policy) before it runs the package. In an offline Windows 11 Sandbox this step took about 120 seconds, even for a minimal registry-only control MSI. Microsoft tracks [slow installations in Sandbox](https://github.com/microsoft/Windows-Sandbox/issues/68). A similar wait on a desktop needs its own log. DittoRs has no custom network verification action. Wait for one installation to finish before starting another.

To capture a verbose log, start one installation from PowerShell.

```powershell
msiexec.exe /i ".\DittoRs-0.11.10-windows-x64.msi" /L*v "$env:TEMP\DittoRs-install.log"
```

Compare the timestamps on consecutive `SOFTWARE RESTRICTION POLICY` lines. A gap between `Verifying package` and the signature result is time spent in Windows policy checks. For a failure, look just above the first `Return value 3`. Redact names, file paths and identifiers before sharing a short excerpt. Keep Windows security policies enabled.
