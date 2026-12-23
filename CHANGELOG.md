# Changelog

## Unreleased

- Switch between English and Simplified Chinese in Settings without restarting. Existing profiles follow the Windows display language by default.
- Give each history row a second line for its source, age and alias. Recognize links, colors and code at a glance, and keep the list width steady when opening the preview.
- Smooth mouse wheel scrolling and respect the Windows animation setting. Keep touch gestures and keyboard navigation immediate.
- Align shortcut columns, group settings into sections and dismiss toolbar tips when opening a different panel.
- Use DittoRs for the Windows app, installer and repository. Existing profiles, backups, vaults and command names stay compatible.

## v0.2.0 · First Windows release

**Windows 11 x64 · 中文界面** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.2.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.2.0/README_zh.md)

Install `DittoRS-0.2.0-windows-x64.msi` for the current user or extract the entire portable ZIP and run `dittors.exe`. The binaries are unsigned. Compare the download with `SHA256SUMS.txt`. The app starts in the notification area.

从开始菜单或便携目录启动后，按 **Ctrl + 反引号** 呼出历史，按 **Enter** 粘贴。用 **Ctrl+O** 选择已关闭的 Ditto 离线数据库，按 **Ctrl+,** 打开设置。普通历史和导入内容未加密。

### Highlights

- Search history by app, note, alias and retention. Search text in images using offline Windows OCR. Preview or pin an image on the desktop.
- Organize clips into groups, paste multiple selections in order or queue them for separate pastes. Use Ctrl+Shift+P for pinned clips and Shift with Page Up or Page Down to extend a selection.
- Import an offline Ditto database in read-only batches, preserving groups, aliases and original clipboard formats. Snapshots with pending writes are rejected.
- Skip detected credentials, hold them briefly in memory or use an encrypted vault. Ordinary history and imported clips remain unencrypted.

### Changes since the source snapshot

- Speed up frequent searches, bounded counts, text previews and imports without a usable parent index. Keep rare and newest-first search results in display order.
- Preserve selections and menus during background refreshes. Cancel stale ranges before pasting. Read plain text and previews independently of unrelated damaged payloads.
- Check text after embedded terminators and MIME parameters for credentials. Discard superseded captures and omit unreferenced blobs from backups.
- Build and test directly with Cargo on Windows. The installer and portable ZIP are built and checked on Windows before publication.

## v0.1.0 · Source snapshot

### Windows 11 x64

The [dark](assets/screenshots/quick-paste-dark.png) and [light](assets/screenshots/quick-paste-light.png) screenshots show the Windows 11 build at 150% scaling with a pinned JSON clip. The 11 clips and application labels are synthetic.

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

See the [Windows measurements](docs/PERFORMANCE.md#windows-11-reference-measurements) for the 25 GB migration and the idle session.
