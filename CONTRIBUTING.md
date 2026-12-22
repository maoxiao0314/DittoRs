# Contributing to DittoRs

Bug reports, documentation fixes, regression tests and code changes are welcome. You can write issues and pull requests in English or Chinese. 欢迎用中文提问、报告问题或提交改动。

For a bug, include your Windows build, source and target apps, keyboard layout, display scaling and a small reproduction. Use sample text. Follow the [private reporting guide](SECURITY.md) for privacy or security issues.

## Run from source on Windows

1. Install [Git for Windows](https://git-scm.com/download/win) and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/). Select **Desktop development with C++** with the MSVC x64/x86 build tools and a Windows 11 SDK.
2. Install [rustup](https://rustup.rs/) with the default x64 MSVC toolchain. Use stable Rust 1.100.1 or newer. The repository requests rustfmt and Clippy.
3. Open PowerShell on Windows 11 x64. Clone your fork, or use the commands below to try the upstream project.

```powershell
git clone https://github.com/maoxiao0314/DittoRs.git
Set-Location DittoRs
rustc -Vv
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
```

Check that `rustc -Vv` reports `host: x86_64-pc-windows-msvc`. The first build compiles the renderer and its shaders. If Cargo cannot locate `link.exe`, `rc.exe` or `fxc.exe`, check the installed C++ workload and SDK in Visual Studio Installer, then reopen Developer PowerShell.

The app starts in the tray. Exit any other DittoRs instance first so the default hotkey is free. Press **Ctrl + backtick** to show history. A separate profile keeps test data out of your regular history. The desktop clipboard is shared, so pause capture before copying sensitive material. Exit from the tray before rebuilding.

## Pick a starting point

| If you are changing… | Start in | Focused check |
| --- | --- | --- |
| Search syntax, privacy rules or paste transforms | [clip-core](crates/clip-core/src) | `cargo test -p clip-core` |
| Ranking, blobs, backups or the vault | [clip-store](crates/clip-store/src) | `cargo test -p clip-store` |
| Ditto import | [clip-migrate](crates/clip-migrate) | `cargo test -p clip-migrate` |
| Clipboard, hotkeys, focus or OCR | [clip-win32](crates/clip-win32/src) | `cargo test -p clip-win32` |
| Windows, keyboard navigation or previews | [clip-app](crates/clip-app/src) | `cargo test -p clip-app` |
| Commands or diagnostic output | [clip-cli](crates/clip-cli) | `cargo test -p clip-cli` |

See the [architecture](docs/ARCHITECTURE.md) for the boundaries between these crates. For a larger feature, please open an issue first so others can discuss the behavior and avoid duplicate work.

## Before submitting

Create a topic branch from `main`. Keep each pull request focused on one change and include a regression test when fixing a bug. Run these checks from the repository root.

```powershell
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

- Use generated fixtures for tests. Keep Ditto sources read-only. Never upload real history, vaults, credentials or unredacted logs.
- Keep unsafe Rust inside `clip-win32`. Explain handle ownership and lifetimes with a `// SAFETY:` comment at each unsafe block. Use GPUI through GPUI Kit. Keep database I/O, image processing, OCR and expensive cryptography off the UI thread.
- Describe which [Windows checks](docs/TESTING.md) you ran. For performance changes, include a [reproducible workload](docs/PERFORMANCE.md) and results from both versions.
- For user-visible changes, update both READMEs and the Unreleased section of [CHANGELOG.md](CHANGELOG.md). Documentation-only fixes can skip the changelog.

## Packaging

A normal `cargo build --locked --release` creates both executables in `target\release`. Only packaging needs Python 3.11 or newer. The installer also needs WiX Toolset 3.14 with `WIX` set to its installation folder or its `bin` directory on `PATH`.

```powershell
python scripts/test_package.py
python scripts/package.py --zip-only
python scripts/package.py
```

The last command creates the ZIP, per-user MSI and checksums in `target\dist`. Use `--bin-dir` for another binary directory. Maintainers publish by pushing a new `vX.Y.Z` tag matching the Cargo workspace version. The [release workflow](.github/workflows/release.yml) builds on Windows and checks installation, removal and backup recovery before publishing.

Contributions are distributed under [GPL-3.0-only](LICENSE).
