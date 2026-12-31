# Contributing to DittoRs

Bug reports, documentation fixes, regression tests and code changes are welcome. You can write issues and pull requests in English or Chinese. 欢迎用中文提问、报告问题或提交改动。

For a bug, include the DittoRs version, installation method and a small reproduction with invented clips. Specify the Windows build, Linux distribution and X11 or Wayland session, or macOS version and chip. For desktop issues, include the source and target apps, keyboard layout and display scale. Review the output of `dittors-cli doctor` before sharing it. Follow the [private reporting guide](SECURITY.md) for privacy or security issues.

Follow our [code of conduct](CODE_OF_CONDUCT.md). For performance changes, include the workload, machine and [measurements](docs/BENCHMARKS.md). See [release verification](docs/SIGNING.md) for the packaging workflow.

## Run from source on Windows

1. Install [Git for Windows](https://git-scm.com/download/win) and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/). Select **Desktop development with C++** with the MSVC build tools for x64 or ARM64 and a Windows 11 SDK.
2. Install [rustup](https://rustup.rs/) with the MSVC toolchain. The workspace declares Rust 1.100 as its minimum. CI uses 1.100.1 for release builds. The repository requests rustfmt and Clippy.
3. Open PowerShell on Windows 10 22H2 or 11. Clone your fork, or use the commands below to try the upstream project.

```powershell
git clone https://github.com/maoxiao0314/DittoRs.git
Set-Location DittoRs
rustc -Vv
cargo build --locked -p clip-cli
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
```

On x64, check that `rustc -Vv` reports `host: x86_64-pc-windows-msvc`. See [Windows targets](docs/SIGNING.md#windows-targets) to cross-compile ARM64 on x64. The first build compiles the renderer and its shaders. If Cargo cannot locate `link.exe`, `rc.exe` or `fxc.exe`, check the installed C++ workload and SDK in Visual Studio Installer, then reopen Developer PowerShell.

The app starts in the tray. Quit other instances first to free the default hotkey. Press **Ctrl + backtick** to show history. A separate profile isolates files, but every instance can see the same desktop clipboard. Use synthetic clips on a test desktop. Choose **Quit DittoRs** from the tray before rebuilding.

## Run from source on Linux

Follow the [Linux build instructions](README.md#build-on-linux). Use a separate profile when testing changes. For clipboard, global shortcut and window tests, use the [isolated Xvfb and Sway sessions](docs/TESTING.md#isolated-linux-desktop-tests) so the tests cannot take ownership of your desktop clipboard.

## Run from source on macOS

On macOS 13 or later, install Xcode with Metal support. Follow the [macOS build instructions](README.md#build-on-macos). Build the OCR helper with `cargo build --locked -p clip-cli`, then run `cargo run --locked -p clip-app -- --data-dir target/mac-profile --show` from a test account. Native tests use isolated pasteboards and a temporary LaunchAgent. Verify copy-only behavior before granting Accessibility for automatic paste.

## Pick a starting point

| If you are changing… | Start in | Focused check |
| --- | --- | --- |
| Search syntax, privacy rules or paste transforms | [clip-core](crates/clip-core/src) | `cargo test -p clip-core` |
| Ranking, CJK indexes, packed payloads, backups or the vault | [clip-store](crates/clip-store/src) | `cargo test -p clip-store` |
| [History import and exchange](docs/MIGRATION.md) | [clip-migrate](crates/clip-migrate) | `cargo test -p clip-migrate` |
| Configuration, shortcut mappings, geometry or desktop contracts | [clip-platform](crates/clip-platform/src) | `cargo test -p clip-platform` |
| Screenshot OCR, model loading or dictionaries | [Shared preprocessing](crates/clip-platform/src/ocr.rs) and [CTC recognition](crates/clip-cli/src/neural.rs) | `cargo test -p clip-platform -p clip-cli` |
| Windows clipboard, hotkey registration or focus | [clip-win32](crates/clip-win32/src) | `cargo test -p clip-win32` |
| X11, Wayland, the Linux tray or startup | [clip-linux](crates/clip-linux/src) | `cargo test -p clip-linux` |
| Pasteboard, Carbon shortcuts or the menu bar | [clip-macos](crates/clip-macos/src) | `cargo test -p clip-macos` |
| Popup, local input controls, renderer lifecycle or Vault broker | [clip-app](crates/clip-app/src) | `cargo test -p clip-app` |
| Commands or diagnostic output | [clip-cli](crates/clip-cli) | `cargo test -p clip-cli` |

Keep `dittors-cli` beside the desktop executable. After building both in release mode, run `python3 scripts/check-ocr.py target/release/dittors-cli` (add `.exe` on Windows) to check Tiny on a generated image without using your clipboard or profile.

See the [architecture](docs/ARCHITECTURE.md) for the boundaries between these crates. For a larger feature, please open an issue first so others can discuss the behavior and avoid duplicate work.

## Before submitting

Open or find an issue first. Create a topic branch from `main`, link the issue in the pull request and merge through GitHub after checks pass. Never push changes directly to `main`. Keep each pull request focused on one change and include a regression test when fixing a bug. Run these checks from the repository root.

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace -- -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic
cargo test --locked --workspace
```

Run these checks on the target desktop. Use an isolated profile and synthetic clips for [platform checks](docs/TESTING.md). Cover both languages and themes for UI changes. Verify keyboard and IME behavior against the [design guide](DESIGN.md). For privacy changes, verify both protected and ordinary samples and keep test inputs out of logs.

CI also runs `cargo deny --locked check` in a separate job. For dependency changes, use the [version pinned in CI](.github/workflows/ci.yml) and review the resulting `Cargo.lock` diff. The [dependency policy](deny.toml) covers RustSec advisories, licenses, sources and workspace declarations. Each temporary exception for an unmaintained crate names its immediate dependents and expires. Remove the exception when the dependency path disappears.

- Use generated fixtures for tests. Keep Ditto sources read-only. Never upload real history, vaults, credentials or unredacted logs.
- Keep unsafe Rust in the native bindings in `clip-win32` and `clip-macos`. Explain handle ownership and lifetimes with a `// SAFETY:` comment at each unsafe block. Use GPUI through GPUI Kit. Keep database I/O, image processing, OCR and expensive cryptography off the UI thread.
- Describe which [desktop checks](docs/TESTING.md) you ran. For configuration changes, keep the [Windows](docs/windows-config.example.toml), [Linux](docs/linux-config.example.toml) and [macOS](docs/macos-config.example.toml) examples consistent with the defaults. Each native build tests its own example.
- For user-visible changes, update both READMEs and the Unreleased section of [CHANGELOG.md](CHANGELOG.md). Documentation-only fixes can skip the changelog.

### Storage, UI and footprint checks

- For [paired measurements](docs/BENCHMARKS.md), keep a release CLI from each revision and use independent copies of the same synthetic history. Check IDs, ordering, pages and counts before comparing times. Report query time separately from process startup and include slower cases.
- For storage changes, restore both older and newly created archives. Compare original IDs, format names and bytes, including inline text and shared packs.
- For popup or process changes, test both the default resident UI and `--daemon`. Check [worker restart](docs/TESTING.md#optional-desktop-process-and-search-checks), focus restoration and cancellation of pending private copies when the vault locks.

Build Linux release binaries with `bash scripts/build-linux-release.sh`. The x64 CI jobs run `scripts/check-footprint.py` against the actual release binaries. Report the reason and measured impact before changing a size or timing limit.

## Packaging

See [Debian and portable packages](docs/TESTING.md#linux-packages) and [macOS disk images](docs/TESTING.md#macos-packages). The following steps cover Windows.

On an x64 Windows host, `cargo build --locked --release --workspace` creates both executables in `target\release`. Install Python 3.11 or newer for packaging. The installer also needs WiX Toolset 3.14 with `WIX` set to its installation folder or its `bin` directory on `PATH`.

```powershell
python -m unittest discover -s scripts
python scripts/package.py --zip-only
python scripts/package.py
python scripts/update_scoop.py
```

Packaging writes the ZIP, per-user MSI and checksums to `target\dist`. Use `--bin-dir` for another binary directory and `--dist` for a clean output directory. The last command checks the ZIP against the Scoop layout and both checksum files without changing the bucket. See [Windows targets](docs/SIGNING.md#windows-targets) to package x64 and ARM64 together.

## Publishing

Wait for all platform checks to pass on the release commit. Push an annotated `vX.Y.Z` tag on that commit matching the workspace version. The [release workflow](.github/workflows/release.yml) uses the matching `## vX.Y.Z` section in [CHANGELOG.md](CHANGELOG.md) as the release notes, with a short verification notice as the fallback. It checks Windows and Linux installation and removal, verifies both macOS disk images and publishes one checksum list and GitHub provenance for all three platforms.

### Scoop and Homebrew

After publication, `sync-distribution` matches the public checksums to the attested packages, validates both architectures, opens a tracking issue and creates a PR from `chore/sync-distribution-vX.Y.Z`. It can merge only its own PR for the latest release, pinned to the verified commit with exactly the two generated manifests. After verifying the merged tree, the same job deletes its branch only if the head still matches. A manual merge of a bot channel or Dependabot PR triggers the same check for that PR alone. Other changes, including dependency updates, still require review.

Before a merge, reruns reuse the issue and branch. If GitHub blocks PR creation or merging, check the job summary, review the two manifests and finish through a PR. Keep branch protections in place.

To reproduce the changes locally, [verify the published artifacts](docs/SIGNING.md) and run the following commands from the matching checkout. Use a fresh output directory for each release.

```powershell
$version = (cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json).packages[0].version
$dist = "target\published\v$version"
gh release download "v$version" -R maoxiao0314/DittoRs --dir $dist
python scripts/update_scoop.py --dist $dist --write
python scripts/update_homebrew.py --dist $dist --write
git diff -- bucket/dittors.json Casks/dittors.rb
```

The bucket also supports Scoop's [checkver and autoupdate](https://github.com/ScoopInstaller/Scoop/wiki/App-Manifest-Autoupdate) using the ZIP's `.sha256` file.

When the build inputs still match the release tag, documentation, channel and CI metadata updates on `main` reuse the verified packages. CI checks the attested checksum list, downloads and verifies each package, regenerates both manifests and tests Scoop installation. Pull requests, new tags and changes to code or packaging still run the full platform checks. The weekly audit only runs `cargo deny`, documentation checks and Python tests.

### WinGet

On Windows, use the same release directory. The helper verifies each MSI checksum and reads its product code without installing it. Omit `-ReleaseDir` to download the MSI and checksums from GitHub instead.

```powershell
$dir = .\scripts\New-WinGetManifest.ps1 -Version $version -ReleaseDir $dist
winget validate --manifest $dir
```

Review the three YAML files under `target\winget\manifests` and follow the [WinGet submission checklist](https://github.com/microsoft/winget-pkgs/blob/master/.github/PULL_REQUEST_TEMPLATE.md). When ready to open a public PR, run [`wingetcreate submit`](https://github.com/microsoft/winget-create/blob/main/doc/submit.md) with `$dir`. Each MSI build has a new product code, so submit only manifests generated from the published installer.

Contributions are distributed under [GPL-3.0-only](LICENSE).
