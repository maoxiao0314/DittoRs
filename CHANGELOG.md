# Changelog

## Unreleased

- Search by note, alias and retention, page through CLI results, and use the keyboard to jump to a page or either end of history.
- Reduce work for frequent searches, plain-text paste, large text previews and offline imports without a parent index. See the [benchmark procedure](docs/PERFORMANCE.md).
- Cancel stale range requests after a history change while preserving open menus and previously selected clips. Exclude unreferenced payloads awaiting garbage collection from backups.
- Check NUL-separated text and MIME formats with parameters for credentials. Discard superseded captures. Generate token-shaped test samples at runtime.
- Add Linux CI for the portable crates and [private reporting guidance](SECURITY.md).

## v0.1.0

### Windows 11 x64

The [dark](assets/screenshots/quick-paste-dark.png) and [light](assets/screenshots/quick-paste-light.png) screenshots show the Windows 11 release build at 150% scaling with a pinned JSON clip. The 11 clips and application labels are synthetic.

- Search local clipboard history by text, application, format, group, pin state, file path or offline OCR. Remove individual filters from the search bar.
- Organize clips into nested groups, transform text, bind shortcuts, paste a selection or advance through a queue. Open menus and selections survive a background refresh.
- Preview code, colors and images, pin images to the desktop and switch between light, dark and system themes.
- Skip sensitive captures, keep temporary entries in memory or save encrypted entries in a separate vault. Ordinary history and imported data remain unencrypted.
- Import offline Ditto snapshots, restore a backup to a new profile, check storage integrity and configure per-user startup.

### Reliability

- Fix duplicate hover styles on the read-only import and vault buttons that aborted the Windows debug build.
- Check the final clipboard sequence after closing it. A format added on close could leave the right text on the clipboard but prevent automatic paste into WinForms and Notepad.
- Stop automatic paste if the focused control or clipboard changes during the modifier wait or application delay. Fall back to manual paste when Windows cannot verify the target.
- Keep history available after a failed popup operation or a disconnected preview or OCR worker. Redact OCR warnings, limit consecutive repeats and rotate the log at 256 KiB.
- Encode UNC hosts in the SQLite path for read-only imports. Keep spaces and reserved characters escaped.
- Match the CLI version banner to `dittors-cli.exe`. Both Windows executables use the workspace version. Tagged builds produce a portable ZIP, an MSI and `SHA256SUMS.txt`.

### Migration measurements

A 25,434,718,208-byte offline database imported in 74.20 s on WSL2/ext4 with 45.97 MiB peak CLI RSS. All 38,088 clips and 90,234 formats were imported. A repeat found every clip already present. Deduplication saved 0.37%, then lossless compression saved 92.93% of the unique bytes. Payloads fell from 25,331,370,893 to 1,783,083,195 bytes (92.96% saved), excluding SQLite and filesystem overhead.

The Windows 11 CLI reported 27 min 2.85 s for the same snapshot read over the WSL share and imported to local NTFS. Its clip count, format count and payload sizes matched the WSL2 run.

On WSL2/ext4, warm-cache median / p95 search times were 0.138 / 0.160 ms for `剪贴板`, 3.962 / 4.156 ms for `中文` and 0.065 / 0.084 ms for `type:img`. Each query ran 31 times after two warm-ups with a 20-result limit. See the [measurement procedure](docs/TESTING.md#measure-a-migration).

### Windows desktop measurements

The ten-minute session used the synthetic screenshot profile with Argus running, OCR disabled and capture budgets at zero. The last 107 Windows process samples covered 532 consecutive seconds with the popup hidden. Working set was 12.47 MiB at the median and 13.10 MiB at peak. Private bytes were 97.78 MiB at the median. Handle counts stayed between 641 and 649, with 54 GDI objects and 42–44 USER objects.
