# DittoRs

[English](README.md) · [简体中文](README_zh.md) · [Releases](https://github.com/maoxiao0314/DittoRs/releases) · [Contribute](CONTRIBUTING.md)

A native clipboard manager for **Windows 11 x64**, written in Rust. DittoRs reimplements the [Ditto](https://github.com/sabrogden/Ditto) workflows for groups, sticky clips, aliases and multi-paste. It adds offline screenshot search, image pinning and a paste queue. DittoRs is an independent project.

[**Download the installer**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/DittoRs-0.3.0-windows-x64.msi) · [Portable ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/dittors-v0.3.0-x86_64-pc-windows-msvc.zip) · [SHA-256](https://github.com/maoxiao0314/DittoRs/releases/download/v0.3.0/SHA256SUMS.txt)

Upgrading from v0.2.0? Exit DittoRs from the tray first. Run the new MSI or, for a portable copy, keep the existing `data` folder beside `dittors.exe`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-en-dark.png">
  <img src="assets/screenshots/quick-paste-en-light.png" alt="Quick Paste with a pinned JSON clip, its alias and a syntax-highlighted preview">
</picture>

*Quick Paste with a pinned JSON clip on Windows 11 at 150% scaling. [Light](assets/screenshots/quick-paste-en-light.png) · [Dark](assets/screenshots/quick-paste-en-dark.png). Captured with a synthetic profile.*

## Get started

1. Install the MSI for your account and launch **DittoRs** from Start. For a portable copy, extract the entire ZIP to a writable folder and run `dittors.exe`. The source archives on GitHub contain code only.
2. Copy a line of text. Return to your editor, press **Ctrl + backtick** to open history, type a few words and press **Enter**. The app stays in the notification area when hidden.
3. Press **Ctrl+,** for settings or **Ctrl+O** to [import from Ditto](#import-from-ditto). If the shortcut is already taken, open the tray menu to change it.

Choose **Settings → General → Language** to switch immediately. In `config.toml`, `language = "auto"` selects Simplified Chinese for Chinese Windows display languages and English otherwise. Use `"en"` or `"zh-CN"` to override it.

| Edition | Configuration and history |
| --- | --- |
| Installer | `%LOCALAPPDATA%\DittoRS` |
| Portable | `data` beside `dittors.exe` when `portable.flag` is present |

Both programs accept `--data-dir`, which overrides `DITTORS_DATA_DIR` and the defaults. Use a local disk for the history. [Configuration example](docs/windows-config.example.toml)

The downloads are unsigned. Run `Get-FileHash -LiteralPath (Read-Host 'File path')` in PowerShell, enter the path to your download and compare the hash with its entry in `SHA256SUMS.txt`. For a missing `VCRUNTIME140.dll`, install the [Microsoft Visual C++ x64 Redistributable](https://aka.ms/vs/17/release/vc_redist.x64.exe).

## Find and paste

Try `app:code pin:true` for pinned clips from a matching application, `type:img ocr:invoice` for screenshots, or `file:.rs` for copied file paths. Click a filter chip to remove just that condition. File clips refer to the original files. Moving or deleting those files can break a later paste.

Use `note:"release notes"` for a phrase in notes, `alias:sig` for part of an alias or `keep:true` for clips protected from automatic deletion. Combine filters with spaces. Quote the whole expression, such as `"keep:true"`, to search for the literal text.

| Shortcut | Action |
| --- | --- |
| Ctrl + backtick / Esc | Open history / go back or hide |
| ↑ ↓ or Ctrl+P / Ctrl+N | Move through results |
| Page Up / Page Down · Ctrl+Home / Ctrl+End | Move one page or to the first or last result. Hold Shift to extend a selection |
| Ctrl+Shift+P / Ctrl+D | Show only pinned clips in the current search / toggle protection from automatic deletion |
| Enter / Shift+Enter / Ctrl+Enter | Paste / paste plain text / copy only |
| Alt+Enter / Ctrl+1–9 | Paste all formats / paste a numbered result |
| Ctrl+click / Shift+click | Select in click order / select a range |
| Ctrl+Shift+Enter / Ctrl+Shift+V | Paste in reverse order / transform text |
| Ctrl+G / Ctrl+M / Ctrl+T | Browse groups / move clips / toggle pin |
| F4 / Alt+Q / F6 | Set an alias / find an alias / bind a global shortcut |
| F3 / Ctrl+I / Ctrl+R | Preview / float an image on the desktop / run OCR again |
| Ctrl+0 / Ctrl+wheel | Toggle fit and actual pixels / zoom in the original image view |
| Ctrl+Q / Ctrl+Shift+Q / Ctrl+Shift+G | Enqueue / edit the queue / paste the next clip globally |
| Ctrl+Shift+L / Ctrl+L | Open the vault / lock it while inside |
| Ctrl+O / Ctrl+, | Import from Ditto / open settings |

Plain-text paste keeps images and files in their original formats. In the tray menu you can pause capture before copying confidential material.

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

One read-only import of a 25.43 GB snapshot preserved 38,088 clips and 90,234 formats. Deduplication and lossless compression reduced the payloads to 1.78 GB. The original snapshot was unchanged. See [measurements and limits](docs/PERFORMANCE.md).

## Privacy and recovery

**Ordinary history, screenshots and their backups are unencrypted.** The default policy skips detected credentials in live text. You can switch to `ephemeral` for temporary memory storage or initialize the vault and select `vault`. Detection can miss secrets. Existing clips and imports stay in ordinary history.

Settings can export a snapshot or restore a trusted archive into a new profile. Restoring restarts the app and retains the previous profile. Backups include configuration, a consistent database snapshot, referenced blobs and the encrypted vault if present. Keep your vault passphrase safe. A backup cannot recover it.

The CLI accepts a new archive name and restores only to a new or empty directory. Quit the tray app before `doctor` so it can check both hotkeys.

```powershell
.\dittors-cli.exe backup .\history.tar
.\dittors-cli.exe --data-dir .\restored restore .\history.tar
.\dittors-cli.exe --data-dir .\restored doctor
```

For a suspected privacy issue, see [private reporting](SECURITY.md). The [performance guide](docs/PERFORMANCE.md) explains how to compare versions using synthetic data.

## Build on Windows

Install [Rust with rustup](https://rustup.rs/) and Visual Studio Build Tools with **Desktop development with C++**, MSVC x64 and the Windows 11 SDK. Open PowerShell at the repository root.

```powershell
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
cargo test --locked --workspace
cargo build --locked --release
```

Exit the test instance from the tray before running the next command. Both executables are in `target\release`. The [contributor guide](CONTRIBUTING.md) maps common changes to crates, tests and Windows tools.

[Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Changelog](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
