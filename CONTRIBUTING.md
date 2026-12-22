# Contributing to DittoRS

Start with the [architecture](docs/ARCHITECTURE.md) and [Windows integration checks](docs/WINDOWS_PITFALLS.md). For a bug, include the Windows build, source and target applications, keyboard layout, scaling and a small synthetic reproduction. Redact usernames, paths, screenshots and diagnostic output. Never attach real clipboard databases, keys, vaults or backups.

## Local development

Use the [private reporting guidance](SECURITY.md) for security issues. For search performance changes, compare release builds with the [synthetic benchmark](docs/PERFORMANCE.md).

Use stable Rust 1.100.1 or newer with rustfmt, Clippy and the `x86_64-pc-windows-msvc` target. Keep the checkout on the WSL2 Linux filesystem. Install cargo-xwin, Clang, LLVM, LLD and Python 3. Install the Windows SDK on the host so `fxc.exe` is available through WSL Interop.

Run the portable checks from the repository root.

```bash
cargo fmt --all -- --check
cargo clippy --locked -p clip-core -p clip-store -p clip-migrate -p clip-cli --all-targets -- -D warnings
cargo test --locked -p clip-core -p clip-store -p clip-migrate -p clip-cli
```

For the desktop build, run the following in WSL2 Bash with Windows Interop enabled. Regenerate shaders after cleaning the build directory or updating the renderer. If SDK discovery fails, set `GPUI_FXC_PATH` to the WSL path of the x64 compiler. If your LLVM installation uses an unversioned resource compiler, export both `RC_PATH=llvm-rc` and `RC_x86_64_pc_windows_msvc=llvm-rc` to override the LLVM 23 defaults.

```bash
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=/usr/bin/env
bash scripts/prepare-gpui-shaders.sh
cargo xwin clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings
cargo xwin test --locked --workspace --target x86_64-pc-windows-msvc
source scripts/release-env.sh
cargo xwin build --locked --release --workspace --target x86_64-pc-windows-msvc
```

Use a checkout and Cargo home without spaces for the release flags. The release environment maps local source paths out of Rust panics and C assertions. Native Windows CI uses the x64 SDK's `rc.exe` for both `RC_PATH` and `RC_x86_64_pc_windows_msvc`.

For a portable package, use `python3 scripts/package.py --zip-only` with Python 3.11 or newer. Install `wixl` and omit `--zip-only` to include the MSI. Run `python3 scripts/test_package.py` and verify both artifacts with `(cd target/dist && sha256sum --strict -c SHA256SUMS.txt)`.

Release tags must match the workspace version. Test the name locally with `python3 scripts/package.py --tag v0.1.0`. Pushing a matching `v*` tag starts the native MSVC build on Windows. The workflow packages both binaries, checks the portable archive and installer on Windows, then creates a GitHub Release with checksums.

## Before opening a pull request

- Add a regression test for the behavior you changed. Generate small synthetic databases in temporary directories. Keep migration sources read-only and test retries after failure.
- Keep unsafe Rust inside `clip-win32`. Explain handle ownership, pointer lifetimes and thread assumptions with a `// SAFETY:` comment at each unsafe block.
- Use GPUI through GPUI Kit. Keep database access, image work, OCR and expensive cryptography off the UI thread.
- Keep dependencies and lockfile changes focused. Document new defaults, shortcuts and data format changes in both READMEs where relevant.
- Follow the relevant [manual tests](docs/TESTING.md). Report commands run, results and anything you could not verify on a Windows desktop. Clearly distinguish a compiled test binary from a passing test.

The project is distributed under [GPL-3.0-only](LICENSE).
