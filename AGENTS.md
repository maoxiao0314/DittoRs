# AGENTS.md — DittoRS Coding & Verification Rules (WSL2 + cargo-xwin)

## 1. Project Context
- Project: **DittoRS** — a modern, pure-Rust + GPUI Kit 1.0 Windows 11 clipboard manager that achieves full productivity parity with Ditto (including read-only lossless `Ditto.db` migration) plus modern storage, privacy, OCR, and preview upgrades.
- Read `SPEC.md` completely before writing any code. Never deviate from the architecture boundaries in `SPEC.md`.
- **Development Environment (Plan A)**: All coding, Git operations, and Codex runs happen inside **WSL2 (Linux ext4)**.
  - OS-agnostic crates (`clip-core`, `clip-store`, `clip-migrate`, `clip-cli`) MUST build and pass tests natively on Linux.
  - Windows runtime target is `x86_64-pc-windows-msvc`, cross-compiled from WSL2 using **`cargo-xwin`** and executed on the Windows 11 host via WSL Interop (`runner = "/usr/bin/env"` in `.cargo/config.toml`).

## 2. Hard Toolchain & Dependency Rules (2026-12 Baseline)
- **Rust Toolchain**: Target stable **Rust `1.100.1+`** with `edition = "2024"` and `rust-version = "1.100"`.
- **UI Framework**: Use `gpui-kit = "1.0"` (which pins official `gpui = "=0.3.0"`). NEVER add a separate direct `gpui` dependency with a mismatched version.
- **GPUI Kit API Reference**: Before writing or editing ANY code in `clip-app`, consult `docs/gpui-kit-llms-full.txt` (or `cargo doc`) for exact APIs (`gpui_kit::init(cx)`, `Root`, `Window`, `Context`, `uniform_list`, theme tokens, input components). NEVER guess or hallucinate GPUI APIs from older 0.1/0.2 tutorials.
- **Windows API**: Use the unified **`windows` `0.100+`** crate family (resolve latest `0.10x` in M0 with minimal required feature flags; NEVER fall back to legacy `0.5x`/`0.6x`). Keep all `unsafe` blocks strictly isolated inside `crates/clip-win32`, with a `// SAFETY:` comment on every `unsafe` block.
- **SQLite**: Use `rusqlite = "0.44"` with `features = ["bundled", "jiff", "functions", "limits"]`. NEVER downgrade below `0.41` (RUSTSEC-2026-0459).
- **Date/Time**: Use `jiff = "1.1"`. NEVER introduce `chrono` (RUSTSEC-2026-0543).

## 3. Non-Negotiable Windows Engineering Constraints
- Wrap every `OpenClipboard` call in an RAII guard with exponential backoff retry (never call on the UI thread).
- Check `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`, and `Clipboard Viewer Ignore` BEFORE reading clipboard payloads.
- Guard against Delayed Rendering: only fetch formats permitted by `clip-core::policy` and enforce byte size caps.
- Prevent self-write feedback loops using `GetClipboardSequenceNumber()` + atomic guard.
- Use standard `RegisterHotKey` for global hotkeys. NEVER install a global `WH_KEYBOARD_LL` keyboard hook unless explicitly approved in a separate RFC.
- Never `.unwrap()` or `.expect()` on fallible Win32, SQLite, or filesystem calls in production paths. Use `thiserror` typed errors and graceful degradation.

## 4. Build, Verification & Milestone Discipline (WSL2 + cargo-xwin)
- Execute ONLY the single milestone requested by the user. Do NOT jump ahead to future milestones or add unrequested features.
- **NEVER run plain `cargo test --workspace` or `cargo clippy --workspace` without `--target x86_64-pc-windows-msvc` on Linux**, because `clip-win32` and `clip-app` target Windows.
- Before reporting any milestone complete, run ALL of the applicable commands below in WSL2 bash and paste the actual summary output:
  1. Formatting (always):
     `cargo fmt --all -- --check`
  2. OS-agnostic fast native tests (always):
     `cargo test -p clip-core -p clip-store -p clip-migrate -p clip-cli`
  3. Full Windows target lint & build check (always from M0 onward):
     `cargo xwin clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  4. Windows target tests (from M3 onward, runs `.exe` on Windows host via WSL Interop):
     `cargo xwin test --workspace --target x86_64-pc-windows-msvc`
- For milestones touching `clip-store` or `clip-migrate`, also run the corresponding `clip-cli` verification command (`cargo run --release -p clip-cli -- bench --count 10000` or `import-ditto`).
- Keep changes modular, concise, and well-tested. Never modify or write to a user's original `Ditto.db` file.