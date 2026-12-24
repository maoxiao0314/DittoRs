# DittoRs

[![CI](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/maoxiao0314/DittoRs?label=release)](https://github.com/maoxiao0314/DittoRs/releases/latest)
[![License](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows_10_%26_11-x64_%7C_ARM64-0078D4)

[English](README.md) · [简体中文](README_zh.md) · [Releases](https://github.com/maoxiao0314/DittoRs/releases) · [Contribute](CONTRIBUTING.md)

A native **Windows 10 22H2 / 11** clipboard manager built with Rust and GPUI. It runs without WebView2. Keep [Ditto](https://github.com/sabrogden/Ditto) groups, pins, aliases and multi-paste. Search screenshots offline, pin images to the desktop or queue clips for pasting. DittoRs follows your Windows display language and lets you switch between English and Simplified Chinese.

**25.43 GB → 1.78 GB** · In [one read-only import](docs/PERFORMANCE.md), DittoRs preserved **38,088 clips and 90,234 format payloads**. The figures compare the source database with the deduplicated, losslessly compressed payloads.

[**x64 MSI**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/DittoRs-0.6.0-windows-x64.msi) · [x64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/dittors-v0.6.0-x86_64-pc-windows-msvc.zip) · [**ARM64 MSI**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/DittoRs-0.6.0-windows-arm64.msi) · [ARM64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/dittors-v0.6.0-aarch64-pc-windows-msvc.zip) · [SHA-256](https://github.com/maoxiao0314/DittoRs/releases/download/v0.6.0/SHA256SUMS.txt) · [Scoop](#scoop)

![Search, filter, preview and paste synthetic clips on Windows 11](assets/screenshots/demo.gif)

<details>
<summary>English interface · light and dark screenshots</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-en-dark.png">
  <img src="assets/screenshots/quick-paste-en-light.png" alt="Quick Paste with a pinned JSON clip, its alias and a syntax-highlighted preview">
</picture>

*Quick Paste in English, previewing a pinned JSON clip. Windows 11 at 150% scaling, with synthetic data. [Light](assets/screenshots/quick-paste-en-light.png) · [Dark](assets/screenshots/quick-paste-en-dark.png)*

</details>

## Get started

1. Use [Scoop](#scoop) or install the MSI for your account and launch **DittoRs** from Start. For a portable copy, extract the entire ZIP to a writable folder and run `dittors.exe`. The source archives on GitHub contain code only.
2. Copy a line of text. Return to your editor, press **Ctrl + backtick** to open history, type a few words and press **Enter**. You can also click the tray icon to show or hide history. Right-click for the menu.
3. Press **Ctrl+,** for settings or **Ctrl+O** to [import from Ditto](#import-from-ditto). If the shortcut is already taken, right-click the tray icon and choose **Settings**. **Open logs folder** takes you to the current profile and its `capture.log`.

Choose **Settings → General → Language** to switch immediately. In `config.toml`, `language = "auto"` selects Simplified Chinese for Chinese Windows display languages and English otherwise. Use `"en"` or `"zh-CN"` to override it.

| Edition | Configuration and history |
| --- | --- |
| Installer | `%LOCALAPPDATA%\DittoRS` |
| Portable | `data` beside `dittors.exe` when `portable.flag` is present |
| Scoop | `%USERPROFILE%\scoop\persist\dittors\data` by default |

Both programs accept `--data-dir`, which overrides `DITTORS_DATA_DIR` and the defaults. Use a local disk for the history. [Configuration example](docs/windows-config.example.toml)

Exit the tray app before upgrading. Run the new MSI or keep the existing `data` folder beside `dittors.exe` when updating the portable ZIP.

Both x64 and ARM64 builds link the Visual C++ runtime statically. The minimum target is Windows 10 22H2 (build 19045). Desktop tests run on Windows 11 x64. Windows 10 has [compatibility and simulated fallback tests](docs/WINDOWS_PITFALLS.md). ARM64 has cross-build, PE and installer checks. Device testing on Windows 10 and ARM64 is still pending.

The downloads have no Authenticode signature. Compare the PowerShell `Get-FileHash` result with `SHA256SUMS.txt` and [verify the GitHub build provenance](docs/SIGNING.md).

### Scoop

With [Scoop](https://scoop.sh/) and Git installed, add the project's bucket and install the portable build in PowerShell.

```powershell
scoop bucket add dittors https://github.com/maoxiao0314/DittoRs
scoop install dittors/dittors
```

Open **DittoRs** from Start. Exit the tray app before running `scoop update dittors`. Scoop keeps the entire `data` folder, including history, settings and the vault. The MSI and Scoop editions use separate profiles. Back up before switching.

## Code signing policy

**Application under review.** DittoRs releases are currently unsigned. The following credit applies once the SignPath Foundation approves the application.

> Free code signing provided by SignPath.io, certificate by SignPath Foundation.

Only Windows MSI installers and executable files built by GitHub Actions from official release tags in [this repository](https://github.com/maoxiao0314/DittoRs) will be eligible for signing.

**Committers, Reviewers, and Approvers** · [@maoxiao0314](https://github.com/maoxiao0314) (project owner)

The owner uses multi-factor authentication (MFA) on both GitHub and SignPath. A maintainer must review every external pull request before merging it. The approver must manually approve each signing request.

[Privacy policy](PRIVACY.md) · [Signing documentation](docs/SIGNING.md#code-signing-policy)

## Find and paste

Each data directory runs one instance. Starting DittoRs again opens the existing window and leaves paused capture paused.

Search covers the first **131,072 Unicode characters** of each ordinary text clip. List summaries use at most 2,000 characters. The original paste payload stays intact. New Ditto imports also match a distinct short title and body. Profiles without extended text indexing rebuild the index on first open. Existing version 1 profiles keep their indexed text.

Choose **Links** or **Code** to add `type:link` or `type:code` to your query. **All** clears the type while keeping other filters. Hover over a result to pin, copy, edit, float an image or delete the clip. Select a color to copy its HEX, RGB or HSL value from the preview.

Try `app:code pin:true` for pinned clips from a matching application, `type:img ocr:invoice` for screenshots, or `file:.rs` for copied file paths. Click a filter chip to remove just that condition. File clips refer to the original files. Moving or deleting those files can break a later paste.

Use `note:"release notes"` for a phrase in notes, `alias:sig` for part of an alias or `keep:true` for clips protected from automatic deletion. Combine filters with spaces. Quote the whole expression, such as `"keep:true"`, to search for the literal text.

| Shortcut | Action |
| --- | --- |
| Ctrl + backtick / Esc | Open history / go back or hide |
| Ctrl+Shift+K | Keep the window open while switching apps |
| ↑ ↓ or Ctrl+P / Ctrl+N | Move through results |
| Page Up / Page Down · Ctrl+Home / Ctrl+End | Move one page or to the first or last result. Hold Shift to extend a selection |
| Ctrl+Shift+P / Ctrl+D | Show only pinned clips in the current search / toggle protection from automatic deletion |
| Enter / Shift+Enter / Ctrl+Enter | Paste with the default mode / use the other mode / copy only |
| Alt+Enter / Ctrl+1–9 | Paste all formats / paste a numbered result |
| Ctrl+click / Shift+click | Select in click order / select a range |
| Ctrl+Shift+Enter / Ctrl+Shift+V | Paste in reverse order / transform text |
| Ctrl+G / Ctrl+M / Ctrl+T | Browse groups / move clips / toggle pin |
| F2 / Shift+F2 | Edit a text clip / rename the current group |
| F4 / Alt+Q / F6 | Set an alias / find an alias / bind a global shortcut |
| F3 / Ctrl+I / Ctrl+R | Preview / float an image on the desktop / run OCR again |
| Ctrl+0 / Ctrl+wheel | Toggle fit and actual pixels / zoom in the original image view |
| Ctrl+Q / Ctrl+Shift+Q / Ctrl+Shift+G | Enqueue / edit the queue / paste the next clip globally |
| Ctrl+Shift+L / Ctrl+L | Open the vault / lock it while inside |
| Ctrl+O / Ctrl+, | Import from Ditto / open settings |

After Ctrl+End or Ctrl+Shift+End, Enter and Ctrl+Q wait for the last clip or the full selection to load. If you press both while waiting, only the last command runs. Wait for the selection before pinning or editing.

Drag the title or empty space in the header to move the window. Settings, the editor, forms and menus stay open when you switch apps. The vault locks on focus loss.

Click once to select and double-click to paste. Settings lets you enable single-click paste, choose a middle-click action and adjust row density. Drag the lower-right corner to resize. Plain-text mode leaves images and files intact.

Under **Settings → Shortcuts**, click a binding and press the new keys. Esc cancels recording. Backspace clears either optional global shortcut, for pasting the latest clip as text or pausing capture. Numbered paste accepts Ctrl, Alt or neither. [Example configuration](docs/windows-config.example.toml)

Hiding the window keeps your F2 draft in memory until you exit DittoRs. Press Esc twice to discard changes. In the text editor, Ctrl+S replaces the clip with plain text and Ctrl+Shift+S saves a new clip. Use **Save image as…** in the menu or preview for full-resolution PNG or WebP.

## Import from Ditto

Use an offline, fully flushed `Ditto.db` backup. An empty history offers a read-only import when it finds a local database. You can also choose a file with `Ctrl+O` or run the following in PowerShell from the program directory. The first command samples the newest 1,000 clips. The second resumes from the same unchanged snapshot.

```powershell
.\dittors-cli.exe import-ditto .\Ditto.db --limit 1000
.\dittors-cli.exe import-ditto .\Ditto.db
.\dittors-cli.exe search "type:img" --count-only
.\dittors-cli.exe search "keep:true" --offset 20 --limit 20
```

The importer reads the source in batches and preserves groups, sticky order, notes, aliases, format names and original payload bytes. Check `skipped` and `skipped_groups` for damaged records. Keep the source backup until you have checked the result.

The last search skips 20 matching clips and prints the next 20. Add `--count-only` to count just that page without printing clipboard text. The default limit is 20.

### Other history sources and JSONL

In builds from this branch, choose **Settings → Data → Migrate history** to import a CopyQ export, an offline EcoPaste or ClipboardX database, or a JSONL file. The [migration guide](docs/MIGRATION.md) lists supported versions and examples. Keep the original asset folders alongside the database.

Use `dittors-cli.exe export-jsonl history.jsonl` to exchange ordinary history. Keep the JSONL and its `.assets` folder together. Both are unencrypted. The vault is excluded.

## Privacy and recovery

**Ordinary history, screenshots and their backups are unencrypted.** The default policy skips detected credentials in live text. You can switch to `ephemeral` for temporary memory storage or initialize the vault and select `vault`. Detection can miss secrets. Existing clips and imports stay in ordinary history.

Edit limits directly in **Settings → Data**. Press Enter to save or click Undo. Count and age limits apply to ordinary history, including imports. Both default to unlimited. Pinned clips and clips marked Keep are exempt. Capture size limits apply to new copies. **Privacy** lets you ignore specific executables and, optionally, unknown sources. If a copy is missing, check `capture.log` in the profile directory. It records skip reasons without clipboard contents.

Settings can export a snapshot or restore a trusted archive into a new profile. Restoring restarts the app and retains the previous profile. Backups include configuration, a consistent database snapshot, referenced blobs and the encrypted vault if present. Keep your vault passphrase safe. A backup cannot recover it.

The CLI accepts a new archive name and restores only to a new or empty directory. Quit the tray app before `doctor` so it can check all configured global shortcuts.

```powershell
.\dittors-cli.exe backup .\history.tar
.\dittors-cli.exe --data-dir .\restored restore .\history.tar
.\dittors-cli.exe --data-dir .\restored doctor
```

For a suspected privacy issue, see [private reporting](SECURITY.md). The [performance guide](docs/PERFORMANCE.md) explains how to compare versions using synthetic data.

## Clipboard tools compared

These examples cover workflows documented by each project. Follow the links for details.

| Tool | Platform | Typical workflow |
| --- | --- | --- |
| DittoRs | Windows 10 22H2 / 11 · x64, ARM64 | Read-only Ditto import, replay of all saved formats, offline OCR, a paste queue and a separate encrypted vault |
| [Ditto](https://github.com/sabrogden/Ditto#readme) | Windows | Store text, images, HTML and custom formats locally and paste back into the previous window |
| [ClipboardX](https://github.com/GXSZone/ClipboardX#readme) | Windows, macOS, Linux | Read-only Ditto import, offline OCR, account vault, sequential paste and WebDAV sync |
| [EcoPaste 2.1](https://github.com/ayangweb/EcoPaste/releases/tag/v2.1.0) | Windows 10/11, macOS 13+ | Group search, rich previews, per-app rules, backup and restore |
| [CopyQ](https://github.com/hluk/CopyQ#readme) | Windows, macOS, Linux | Edit clips in tabs and automate custom formats with [scripts](https://copyq.readthedocs.io/en/stable/scripting-api.html) |
| [Windows Win+V](https://support.microsoft.com/en-us/windows/apps/using-the-clipboard) | Built into Windows | Pin or sync text, HTML and bitmaps, with up to 25 entries and a 4 MB limit per item |

DittoRs has **42 configurable shortcuts**. The four global actions use `RegisterHotKey`. DittoRs installs no `WH_KEYBOARD_LL` keyboard hook.

In one Linux release run of `dittors-cli bench --count 10000` with synthetic data, the first 20 results took **0.558 ms** for `剪贴板` (FTS5) and **0.156 ms** for `中文` (LIKE). These are query times only.

In a [Windows 11 scrolling test](docs/PERFORMANCE.md#rapid-scrolling) with 10,000 synthetic clips and 300 events, the P95 difference between requested and actual list position was **0 px** for both line and pixel input. This excludes device and display latency.

### Windows Sandbox measurements

One Windows 11 x64 guest, 9,000 bilingual text clips and 1,000 PNGs. All values are MiB. Memory covers the full process tree, first at idle and then after opening history, typing a query and hiding the panel. [Method, startup times, CPU, search timings and raw samples](docs/BENCHMARKS.md)

| Build | Extracted | Profile | Idle working set | Idle private | Private after use |
| --- | ---: | ---: | ---: | ---: | ---: |
| DittoRs v0.6.0 | 44.3 | 10.3 | 60.8 | 51.5 | 52.5 |
| Ditto 3.25.113.0 | 13.0 | 4.4 | 15.5 | 3.4 | 6.5 |
| CopyQ v17.0.0 | 64.1 | 0.8 | 74.0 | 23.8 | 35.4 |
| EcoPaste v2.1.0 | 26.2 | 4.8 | 76.5 | 103.7 | 124.0 |
| ClipboardX v0.8.24 | 42.5 | 7.1 | 37.2 | 90.7 | 96.2 |

## Build on Windows

Install [Rust with rustup](https://rustup.rs/) and Visual Studio Build Tools with **Desktop development with C++**, MSVC x64 and the Windows 11 SDK. Open PowerShell at the repository root.

```powershell
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
cargo test --locked --workspace
cargo build --locked --release
```

Exit the test instance from the tray before running the next command. Both executables are in `target\release`. The [contributor guide](CONTRIBUTING.md) maps common changes to crates, tests and Windows tools.

[Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Changelog](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
