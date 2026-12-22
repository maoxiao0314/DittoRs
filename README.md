# DittoRS

English · [简体中文](README_zh.md)

DittoRS is a local clipboard manager for Windows 11 x64. Press **Ctrl + backtick** to search your history, then **Enter** to paste into the previous window. You can import a Ditto database, search text in screenshots with offline Windows OCR, and queue several clips for pasting one at a time.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-dark.png">
  <img src="assets/screenshots/quick-paste-light.png" alt="Quick Paste with a pinned JSON clip, its alias and a syntax-highlighted preview">
</picture>

v0.1.0 on Windows 11 at 150% scaling · [Light](assets/screenshots/quick-paste-light.png) · [Dark](assets/screenshots/quick-paste-dark.png). Both captures use 11 synthetic clips and sample application labels. The interface is in Chinese.

## Get started

For v0.1.0, compare the SHA-256 of `dittors-v0.1.0-x86_64-pc-windows-msvc.zip` or the MSI with its entry in `SHA256SUMS.txt`. In PowerShell, run `Get-FileHash .\dittors-v0.1.0-x86_64-pc-windows-msvc.zip`.

- **Portable ZIP** — Extract the whole folder to a writable local drive and run `dittors.exe`. Keep `portable.flag` beside the executable to store history in `data\`.
- **MSI** — Install for the current user and launch DittoRS from Start. History lives in `%LOCALAPPDATA%\DittoRS`.
- **Settings** — Press `Ctrl+,` to set shortcuts, appearance, startup, paste rules and privacy or to import and back up history. Preferences are saved to [config.toml](docs/windows-config.example.toml) and applied immediately. If the shortcut is busy, open the tray menu.

Both programs accept `--data-dir`, which takes precedence over `DITTORS_DATA_DIR` and the defaults above. Use a local disk for SQLite. If Windows reports a missing `VCRUNTIME140.dll`, install the Microsoft Visual C++ x64 Redistributable.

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

### v0.1.0 · A 25 GB migration

One offline snapshot (25,434,718,208 bytes) yielded **38,088 clips and 90,234 formats** in 77 batches, with no skipped clips. The release CLI on WSL2/ext4 took **74.20 s** and peaked at **45.97 MiB RSS**. A second pass recognized all 38,088 clips. Source size and modification time stayed unchanged. The integrity check found 86,932 blobs and no orphans.

On Windows 11, `dittors-cli.exe` read the same snapshot over the WSL network share and wrote to local NTFS. Its completion report showed **27 min 2.85 s** and identical clip, format and payload totals. This timing includes the cost of reading across the WSL boundary.

BLAKE3 deduplication saved 0.37% of the 25,331,370,893 payload bytes. Zstd and lossless WebP saved 92.93% of the unique bytes. Stored payloads totaled **1,783,083,195 bytes**, a **92.96% reduction** excluding SQLite and filesystem overhead. Savings depend on the clips.

| Query | Plan | Median | p95 |
| --- | --- | ---: | ---: |
| `剪贴板` | FTS5 trigram | 0.138 ms | 0.160 ms |
| `中文` | LIKE | 3.962 ms | 4.156 ms |
| `type:img` | Format filter | 0.065 ms | 0.084 ms |

Search timings are from WSL2/ext4 with a warm cache and a 20-result limit. We discarded two warm-ups per query and timed 31 runs inside the CLI, excluding process startup, database opening and rendering. See [test procedure](docs/TESTING.md#measure-a-migration).

### Windows background use

With Argus running on Windows 11, we sampled the desktop process every five seconds for ten minutes. We used the 11-clip screenshot profile with OCR disabled and capture budgets set to zero. During the final 532 seconds of uninterrupted hidden time (107 samples), Windows reported a **12.47 MiB median working set** (13.10 MiB peak) and **97.78 MiB median private bytes**. Handles ranged from 641 to 649 and GDI objects stayed at 54. DittoRS trims its working set after hiding. This short observation covers a quiet desktop only.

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

## Build from WSL2

Use Rust 1.100.1 or newer, the MSVC x64 target, cargo-xwin, LLVM and the Windows SDK. The shader script calls `fxc.exe` through WSL Interop.

```bash
bash scripts/prepare-gpui-shaders.sh
source scripts/release-env.sh
cargo xwin build --locked --release --workspace --target x86_64-pc-windows-msvc
```

Find both binaries in `target/x86_64-pc-windows-msvc/release/`. The Rust workspace keeps the GPUI Kit interface and Win32 integration separate from the portable storage, search and migration code.

[Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
