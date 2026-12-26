# Contributing to DittoRs

Bug reports, documentation fixes, regression tests and code changes are welcome. You can write issues and pull requests in English or Chinese. 欢迎用中文提问、报告问题或提交改动。

For a bug, include your Windows build, Linux distribution and display session, or macOS version and chip, source and target apps, keyboard layout, display scaling and a small reproduction. Use sample text. Follow the [private reporting guide](SECURITY.md) for privacy or security issues.

Follow our [code of conduct](CODE_OF_CONDUCT.md). For performance changes, include the workload, machine and [measurements](docs/BENCHMARKS.md). See [release verification](docs/SIGNING.md) for the packaging workflow.

## Run from source on Windows

1. Install [Git for Windows](https://git-scm.com/download/win) and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/). Select **Desktop development with C++** with the MSVC build tools for x64 or ARM64 and a Windows 11 SDK.
2. Install [rustup](https://rustup.rs/) with the default x64 MSVC toolchain. Use stable Rust 1.100.1 or newer. The repository requests rustfmt and Clippy.
3. Open PowerShell on Windows 10 22H2 or 11. Clone your fork, or use the commands below to try the upstream project.

```powershell
git clone https://github.com/maoxiao0314/DittoRs.git
Set-Location DittoRs
rustc -Vv
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
```

Check that `rustc -Vv` reports `host: x86_64-pc-windows-msvc`. The first build compiles the renderer and its shaders. If Cargo cannot locate `link.exe`, `rc.exe` or `fxc.exe`, check the installed C++ workload and SDK in Visual Studio Installer, then reopen Developer PowerShell.

The app starts in the tray. Exit any other DittoRs instance first so the default hotkey is free. Press **Ctrl + backtick** to show history. A separate profile keeps test data out of your regular history. The desktop clipboard is shared, so pause capture before copying sensitive material. Exit from the tray before rebuilding.

## Run from source on Linux

Follow the [Linux build instructions](README.md#build-on-linux). Use a separate profile when testing changes. For clipboard, global shortcut and window tests, use the [isolated Xvfb and Sway sessions](docs/TESTING.md#isolated-linux-desktop-tests) so the tests cannot take ownership of your desktop clipboard.

## Run from source on macOS

Install Xcode with Metal support and set `MACOSX_DEPLOYMENT_TARGET=13.0`. Run `cargo run --locked -p clip-app -- --data-dir target/mac-profile --show` from a test account. Native tests use isolated pasteboards and a temporary LaunchAgent.

## Pick a starting point

| If you are changing… | Start in | Focused check |
| --- | --- | --- |
| Search syntax, privacy rules or paste transforms | [clip-core](crates/clip-core/src) | `cargo test -p clip-core` |
| Ranking, blobs, backups or the vault | [clip-store](crates/clip-store/src) | `cargo test -p clip-store` |
| [History import and exchange](docs/MIGRATION.md) | [clip-migrate](crates/clip-migrate) | `cargo test -p clip-migrate` |
| Configuration, shortcut mappings, geometry or desktop contracts | [clip-platform](crates/clip-platform/src) | `cargo test -p clip-platform` |
| Windows clipboard, hotkey registration, focus or OCR | [clip-win32](crates/clip-win32/src) | `cargo test -p clip-win32` |
| X11, Wayland, the Linux tray or startup | [clip-linux](crates/clip-linux/src) | `cargo test -p clip-linux` |
| Pasteboard, Carbon shortcuts, the menu bar or Vision | [clip-macos](crates/clip-macos/src) | `cargo test -p clip-macos` |
| Popup, keyboard navigation or previews | [clip-app](crates/clip-app/src) | `cargo test -p clip-app` |
| Commands or diagnostic output | [clip-cli](crates/clip-cli) | `cargo test -p clip-cli` |

See the [architecture](docs/ARCHITECTURE.md) for the boundaries between these crates. For a larger feature, please open an issue first so others can discuss the behavior and avoid duplicate work.

## Before submitting

Create a topic branch from `main`. Keep each pull request focused on one change and include a regression test when fixing a bug. Run these checks from the repository root.

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --lib --bins -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic
cargo test --locked --workspace
```

Run these checks on the target desktop. Use an isolated profile and synthetic clips for [platform checks](docs/TESTING.md). Cover both languages and themes for UI changes. For privacy changes, verify both protected and ordinary samples and keep test inputs out of logs.

CI also runs `cargo deny --locked check` in a separate job. For dependency changes, use the [version pinned in CI](.github/workflows/ci.yml) and review the resulting `Cargo.lock` diff. The [dependency policy](deny.toml) covers RustSec advisories, licenses, sources and workspace declarations. Each temporary exception for an unmaintained crate names its immediate dependents and expires. Remove the exception when the dependency path disappears.

- Use generated fixtures for tests. Keep Ditto sources read-only. Never upload real history, vaults, credentials or unredacted logs.
- Keep unsafe Rust in the native bindings in `clip-win32` and `clip-macos`. Explain handle ownership and lifetimes with a `// SAFETY:` comment at each unsafe block. Use GPUI through GPUI Kit. Keep database I/O, image processing, OCR and expensive cryptography off the UI thread.
- Describe which [desktop checks](docs/TESTING.md) you ran. For performance changes, include a [reproducible workload](docs/PERFORMANCE.md) and results from both versions.
- For user-visible changes, update both READMEs and the Unreleased section of [CHANGELOG.md](CHANGELOG.md). Documentation-only fixes can skip the changelog.

### Storage, UI and footprint checks

Use [paired synthetic measurements](docs/VNEXT_PRINCIPAL_OVERHAUL.md#reproduction) for storage and search changes. Keep a release CLI from each revision. Separate query time from process startup and report slower cases. Restore both older and newly created archives and verify original IDs, format names and bytes. Keep native calls in the platform backends and shared event decisions in `clip-platform`. For input or rendering changes, check composition, undo after hiding, both locales and [worker restart](docs/TESTING.md#optional-desktop-process-and-search-checks).

Build Linux release binaries with `bash scripts/build-linux-release.sh`. The x64 CI jobs run `scripts/check-footprint.py` against the actual release binaries. Report the reason and measured impact before changing a size or timing limit.

## Packaging

See [Debian and portable packages](docs/TESTING.md#linux-packages) and [macOS disk images](docs/TESTING.md#macos-packages). The following steps cover Windows.

A normal `cargo build --locked --release` creates both executables in `target\release`. Only packaging needs Python 3.11 or newer. The installer also needs WiX Toolset 3.14 with `WIX` set to its installation folder or its `bin` directory on `PATH`.

```powershell
python -m unittest discover -s scripts
python scripts/package.py --zip-only
python scripts/package.py
python scripts/update_scoop.py
```

Packaging writes the ZIP, per-user MSI and checksums to `target\dist`. Use `--bin-dir` for another binary directory and `--dist` for a clean output directory. The last command checks the ZIP against the Scoop layout and both checksum files without changing the bucket. See [Windows targets](docs/SIGNING.md#windows-targets) to package x64 and ARM64 together.

## Publishing

Push a new `vX.Y.Z` tag matching the workspace version and the heading in [CHANGELOG.md](CHANGELOG.md). The [release workflow](.github/workflows/release.yml) checks Windows and Linux installation and removal and verifies both macOS disk images. It publishes one checksum list and GitHub provenance for all three platforms.

### Scoop and Homebrew

Keep the bucket and tap on the last published release until the new assets are available. [Verify their provenance](docs/SIGNING.md) before updating either manifest. From the matching checkout, download the published artifacts with GitHub CLI. Use a fresh output directory for each release.

```powershell
$version = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).packages[0].version
$dist = "target\published\v$version"
gh release download "v$version" -R maoxiao0314/DittoRs --dir $dist
python scripts/update_scoop.py --dist $dist --write
python scripts/update_homebrew.py --dist $dist --write
git diff -- bucket/dittors.json Casks/dittors.rb
```

Review both architectures, URLs and hashes. Commit both manifests to `main` together. The bucket also supports Scoop's [checkver and autoupdate](https://github.com/ScoopInstaller/Scoop/wiki/App-Manifest-Autoupdate) using the ZIP's `.sha256` file.

When the build inputs still match the release tag, documentation and channel updates on `main` reuse the verified packages. CI checks the attested checksum list, downloads and verifies each package, regenerates both manifests and tests Scoop installation. Pull requests, new tags and changes to code or packaging still run the full platform checks.

### WinGet

On Windows, use the same release directory. The helper verifies each MSI checksum and reads its product code without installing it. Omit `-ReleaseDir` to download the MSI and checksums from GitHub instead.

```powershell
$dir = .\scripts\New-WinGetManifest.ps1 -Version $version -ReleaseDir $dist
winget validate --manifest $dir
```

Review the three YAML files under `target\winget\manifests` and follow the [WinGet submission checklist](https://github.com/microsoft/winget-pkgs/blob/master/.github/PULL_REQUEST_TEMPLATE.md). When ready to open a public PR, run [`wingetcreate submit`](https://github.com/microsoft/winget-create/blob/main/doc/submit.md) with `$dir`. Each MSI build has a new product code, so submit only manifests generated from the published installer.

Contributions are distributed under [GPL-3.0-only](LICENSE).
