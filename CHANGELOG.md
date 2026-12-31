# Changelog

## Unreleased

- Recognize screenshots offline with PP-OCRv6 Tiny built into the Windows, Linux and macOS packages. In Settings → Privacy, download and switch to PP-OCRv6 Small after verification, choose a compatible local CTC model (`.onnx` or `.rten`) or use a `.traineddata` file with Tesseract. Switch back to Tiny without changing earlier OCR results.
- Windows、Linux 和 macOS 均内置 PP-OCRv6 Tiny，可直接离线识别截图。在「设置 → 隐私」可一键下载 PP-OCRv6 Small 并在校验通过后启用，选择兼容的本地 CTC 模型（`.onnx` 或 `.rten`），或配合 Tesseract 使用 `.traineddata` 文件。切回内置模型也会保留已有识别结果。
- Keep screenshot sources when a temporary Windows clipboard window disappears or a matching image arrives in another format. Resolve X11 client leaders and macOS pasteboard source declarations. Explain missing sources in the preview.
- 修复 Windows 临时窗口消失和截图分阶段写入时的来源丢失，补充 X11 与 macOS 的来源识别。预览会区分采集和导入时缺少来源的情况。

## v0.11.10 · Screenshot OCR, lossless recompression and in-app release notes

### English

- Windows OCR reads long screenshots in sections, improves faint text and keeps separate columns in tables. An empty retry preserves earlier corrections. Select an image and press Ctrl+R to try it again.
- Settings → Data → Recompress history now reclaims gaps left by deleted clips, compares lossless encodings and reports the net space saved in history files. You can keep copying and pasting while it runs.
- Read what changed in Settings → About. A new version’s notes appear with the update check. The installed version’s notes are available offline.

### 简体中文

- Windows OCR 改进了长截图、浅色文字和表格分栏识别。选中图片按 Ctrl+R 可重新识别，结果为空时保留原有校正。
- 在「设置 → 数据」中重压缩历史，可回收删除记录留下的空隙，比较无损编码并查看实际节省的文件空间。期间仍可复制粘贴。
- 在「设置 → 关于」中可以离线查看当前版本的更新日志。检查到新版后，可先阅读改动，再决定是否更新。

### Verification

[English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.10/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.10/README_zh.md) · [Verify SHA-256 and GitHub build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.10/docs/SIGNING.md)

## v0.11.9 · Windows wake, screenshot drops and Quick setup updates

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.9/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.9/README_zh.md)

**Upgrading from Quick setup v0.11.8 or earlier** · Quit from the tray and run the new `-setup.exe` once. Subsequent stable releases will offer **Update and restart**. Keep your profile in place. MSI users can stay on MSI.

**快速安装版用户** · 从 v0.11.8 或更早版本升级时，请先从托盘退出，再运行一次新版快速安装 EXE。此后有新稳定版时可在应用内点**更新并重启**。无需卸载或移动历史目录。

- Windows screenshot drags now also offer a temporary PNG to file-only targets. Start from a history row or the floating picture without changing the clipboard.
- Very wide images with OCR use a scrollable text preview and a recognizable row icon. The original image remains available in the side pane.
- Registered Windows Quick setup installations can download, verify, install and restart from the update banner. MSI installations keep their own upgrade path.
- Fixed a Windows message loop that could keep hiding history and consuming CPU and memory after a screen lock, sleep or power change. Unlocking preserves the previous monitoring state.
- Linux now uses patched upstream D-Bus libraries for both desktop integration paths. Release builds shorten machine-specific diagnostic paths.

[Verify SHA-256 and GitHub build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.9/docs/SIGNING.md)

## v0.11.8 · Floating previews that fit each clip

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.8/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.8/README_zh.md)

On Windows, X11 and macOS, press **F3** to close the side pane. Hover over a row, or press **Space** with an empty search to preview the selected clip.

- Short notes fit in a small card. Code keeps its indentation and highlighting. Move into the card to scroll longer text or zoom a photo. Color samples show HEX, RGB and HSL together.
- The preview follows the row and stays on the same side as you browse. Moving between rows reuses the window and leaves the keyboard selection and paste target unchanged.
- Fixed a first-hover dismissal near the top left of X11 screens and clipped preview edges on Windows at high DPI.

[Photo preview](https://github.com/maoxiao0314/DittoRs/blob/v0.11.8/assets/screenshots/floating-en-light.png) · [Code preview](https://github.com/maoxiao0314/DittoRs/blob/v0.11.8/assets/screenshots/floating-dark.png)

**Windows updates** — Exit DittoRs and use the installer that matches your current installation (quick setup EXE or MSI). Portable users can replace the program files and keep the data directory. This update keeps the existing storage format and settings.

[Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.8/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.7 · Quick setup for Windows and floating previews

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.7/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.7/README_zh.md)

- **Windows quick setup** for [x64](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.7/DittoRs-0.11.7-windows-x64-setup.exe) and [ARM64](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.7/DittoRs-0.11.7-windows-arm64-setup.exe) installs for the current user without running Windows Installer. If you already use MSI, upgrade with the matching MSI. To switch, exit DittoRs and uninstall the old package first. Both installers keep your history, settings and vault.
- MSI setup closes automatically on success. Interactive repairs on secondary drives use one progress window and log rollback-file warnings.
- Press **F3** to hide the side panel, then hover over a row or press **Space** with an empty search to preview it. A separate option leaves a desktop button when the window hides on focus loss.
- **Settings → Data → Lossless recompression** shows history size on disk and refreshes after imports and recompression. Run `dittors-cli stats --disk` for the byte count.

[Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.7/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.6 · Windows upgrade recovery

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.6/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.6/README_zh.md)

- On non-system drives, the Windows update wizard now uses progress mode for in-place upgrades. Windows can record rollback-file permission warnings in the installer log without interrupting the upgrade for each file.
- Windows Installer now removes the previous version inside the upgrade transaction so a failed install can restore the program files and registration. An installation test deliberately fails after removal and verifies the restored files.
- Save edits and exit DittoRs from the tray before updating. If an earlier MSI failed with error 1926 and DittoRs no longer appears in **Installed apps**, run the new MSI under the same account and accept the default program folder. [Recovery steps and ZIP fallback](https://github.com/maoxiao0314/DittoRs/blob/v0.11.6/docs/SIGNING.md#windows-upgrade-recovery)
- Scoop and Homebrew updates now go through a tracked pull request. Automatic merging is limited to the verified release manifests.

[Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.6/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.5 · Recent clips, live recompression and Windows updates

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.5/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.5/README_zh.md)

- Hide pinned clips to put recent copies first without changing pin order. Quick Paste remembers this preference. Use `pin:true` or `pin:false` to override it for one search.
- Turn on **Resume browsing history** to return to the last group, search and selection in this session. With the fixed pane closed, Windows, X11 and macOS can show a floating preview. Scrolling over OCR text stays inside that field.
- Choose **Settings → Data → Recompress history** or run `dittors-cli recompress` while using history. Each batch verifies the original content and keeps only smaller encodings. New payloads stay uncompressed when that saves space.
- On Windows, drag clips into other apps without replacing the clipboard. OCR handles small and transparent screenshots and can combine Chinese and English results. Fast left-edge resizing keeps the opposite edge in place.
- On Linux, D-Bus messages with unknown header fields no longer interrupt the tray or desktop integration. The tray uses zbus 6.9 and the GPUI dependency includes the corresponding fix for zbus 5.
- Install the Windows MSI once to move from an older release to v0.11.5. For subsequent releases, **Update and restart** checks the MSI size and SHA-256 before updating in place. Portable and package-managed copies keep their existing update paths.

[Migration guide](https://github.com/maoxiao0314/DittoRs/blob/v0.11.5/docs/MIGRATION.md) · [Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.5/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.4 · Smaller Quick Paste window and faster Ditto imports

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.4/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.4/README_zh.md)

- Press **F3** to close the preview, then drag an edge or corner. [Quick Paste](https://github.com/maoxiao0314/DittoRs/blob/v0.11.4/assets/screenshots/compact-en-light.png) now fits four full rows at 336 × 256 logical pixels. The shorter layout keeps search, filters and settings accessible. Use **…** for the queue, vault and paste options.
- Large Ditto imports commit fewer batches and prepare the next batch while writing the previous one. Screenshots can use Zstd, lossless WebP or their original bytes. Existing history stays in place and resuming an import skips completed clips.
- Updated the Linux tray for zbus 6 and upgraded x11rb to 0.14.

In a single Windows 11 x64 comparison on NTFS, a 20.76 GB synthetic Ditto database with 36,864 clips and 4,608 bitmaps took 209 s to import before these changes and 100 s after. The new profile used 1.01 GB instead of 1.59 GB. Results depend on the source, especially the proportion of uncompressed screenshots.

[Migration guide](https://github.com/maoxiao0314/DittoRs/blob/v0.11.4/docs/MIGRATION.md) · [Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.4/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.3 · X11 pin dragging and private group trees

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.3/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.3/README_zh.md)

- On X11, drag a pinned image with the left mouse button. The image follows the pointer even when it moves outside the original window bounds and stops when you release the button.
- JSONL import now skips the same private groups and descendants as export, even when a child appears before its parent. Each excluded group counts once in `skipped_groups`. Ordinary clips from those groups stay ungrouped, including new clips added on a resumed import.

[Migration guide](https://github.com/maoxiao0314/DittoRs/blob/v0.11.3/docs/MIGRATION.md) · [Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.3/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.2 · Credential detection and reliable JSONL recovery

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.2/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.2/README_zh.md)

### Privacy and migration

- Capture, the saved-rule tester and privacy-filtered imports and exports recognize compound password labels such as `登录密码`, `Wi-Fi密码` and `login_password`. Both full-width and ASCII equals signs and colons work.
- JSONL import counts missing assets, damaged assets and private clips separately. If assets fail validation and no clips import, the CLI exits with status 1. You can restore the assets and retry without leaving a duplicate group tree.
- Text and asset records use the same defaults for missing timestamps and preserve explicit zeroes. Exports count filtered groups and their descendants separately and keep their ordinary clips ungrouped.

### Desktop and diagnostics

- On Windows, the [ZIP route](https://github.com/maoxiao0314/DittoRs/blob/v0.11.2/docs/SIGNING.md#offline-windows-installation) can reuse an installed profile without invoking Windows Installer. Setup now explains the possible policy delay, and the Sandbox test times each stage and checks the retained profile.
- About confirms which upgrade command was copied in the footer, keeping adjacent buttons clickable. Zooming a pinned image back to its original size restores its position at the screen edge. Dragging it sets a new anchor.
- `dittors-cli doctor` checks the profile lock before testing shortcuts. With the app running, it skips hotkey registration and continues the other checks. Configuration errors identify the selected `--config` file.

[Migration guide](https://github.com/maoxiao0314/DittoRs/blob/v0.11.2/docs/MIGRATION.md) · [Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.2/docs/SIGNING.md). Windows packages are unsigned. macOS apps use ad hoc signatures and are not notarized.

## v0.11.1 · Safer capture, reliable first launch and import fixes

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.1/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.1/README_zh.md)

[Back up the profile before upgrading](https://github.com/maoxiao0314/DittoRs/blob/v0.11.1/docs/MIGRATION.md#upgrading-dittors). The first writable open updates derived search flags for existing imports. Portable users should quit the app, keep `data/` and replace the program files.

### Capture and privacy

- Windows can open history even when the foreground window is temporarily unavailable. A missing paste target never receives simulated keys.
- The Windows vault detaches the input method while the passphrase field is focused and restores it on blur. Passphrase controls reject composition text.
- Credential detection covers Chinese and English assignments, including full-width colons. A Windows copy over the Unicode limit is skipped with a warning instead of recording a lossy ANSI substitute.
- Burst diagnostics count large sequence jumps without logging clipboard data. Use a file import for high-rate batches.

### Migration and search

- CopyQ, EcoPaste, ClipboardX and JSONL imports and JSONL exports respect profile privacy rules. Use `--config` to select a different rules file. Ditto import continues to preserve the full archive.
- Resuming a sampled CopyQ import preserves order. Link and code filters use the pasteable text even when a Ditto item has a custom title.
- JSONL preserves explicit zero timestamps and ignores source clip IDs. Invalid versions report the line number. Missing assets that leave no usable records cause a clear failure.

### Desktop and installer

- Select an installed Windows OCR language, rerun recognition or correct the indexed text. The preview wraps at narrow widths. Pin hints reflect OCR availability. File rows show counts and the preview lists paths.
- Group pickers offer creation and accept the assigned shortcut. Tray feedback stays clear of the icon. Failed update checks offer retry. About includes portable upgrade instructions and simplified diagnostics.
- The GUI supports `--help` and `--version` and reports invalid arguments with a nonzero exit. Windows setup has branded artwork and bilingual instructions.
- [Verify SHA-256 and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.1/docs/SIGNING.md). Windows artifacts have no Authenticode signature. macOS apps are ad hoc signed and unnotarized.

## v0.11.0 · Faster batch imports and precise OCR search

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.11.0/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.11.0/README_zh.md)

**Before upgrading**, [back up your profile](https://github.com/maoxiao0314/DittoRs/blob/v0.11.0/docs/MIGRATION.md#upgrading-dittors) with the previous version. The first writable open adds indexes. Allow space for a one-time short-term index rebuild. Keep the old backup for rollback.

### History and search

- Link, code and combined filters can read the first page in display order. Long texts spanning index segments, Unicode case folding and short aliases have regression coverage.
- Eligible short Unicode captures, edits and batch writes share the inline representation already used for imports. A digest index avoids a full history scan on a capture miss.
- Batch inserts and imports update the full-text index once per transaction. Short OCR counts use field-specific postings when the index fits in memory. [Paired tests and limitations](https://github.com/maoxiao0314/DittoRs/blob/v0.11.0/docs/benchmarks/v0.11.0.md).

### Migration, privacy and desktop reliability

- Preserve long Ditto titles, group notes, repeated JSONL format names and epoch timestamps. Validate assets before repairing an incomplete import. Handle malformed CopyQ streams, ClipboardX file URLs and existing HTML envelopes.
- Keep short authorization tokens private, reject stale paste targets, and revoke in-flight thumbnails when privacy rules change. The background owner carries protected image IDs across popup restarts.
- Coordinate pack cleanup with writers and readers. Serialize upgrades and keep retries, backup snapshots and vault changes consistent.
- Fix Windows hotkey rollback and input recovery, Linux selection and portal handling, and overlapping sleep, lock and session changes on macOS. Improve IME selection tracking and scrollbar hit testing.

[Verify downloads and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.11.0/docs/SIGNING.md). macOS apps are ad-hoc signed and not notarized.

## v0.10.0 · Short searches, packed history and an optional background mode

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English](https://github.com/maoxiao0314/DittoRs/blob/v0.10.0/README.md) · [简体中文](https://github.com/maoxiao0314/DittoRs/blob/v0.10.0/README_zh.md)

**Before upgrading**, [make a profile backup](https://github.com/maoxiao0314/DittoRs/blob/v0.10.0/docs/MIGRATION.md#upgrading-dittors) with your current version. The first writable open upgrades the database. Keep that backup if you might return to an older release.

### History and migration

- A persistent index speeds up rare one- and two-character Chinese searches and full counts. Common terms can still be faster on the older path. [View all 33 comparisons and the test method](https://github.com/maoxiao0314/DittoRs/blob/v0.10.0/docs/PRINCIPAL_REVIEW.md).
- New attachments share pack files. Existing loose files remain readable, including in older backups. A test import of 1,000 images used one payload file. Extra metadata increased total logical profile size by 3.5% on that workload.
- Import preparation can run in parallel with bounded memory and ordered writes. The importer rejects source files that alias a destination index or existing pack, including hard links. CopyQ and image readers check sizes before allocating.

### Desktop

- Keep the preloaded popup by default, or set `idle_unload_ui_secs` and restart to release the hidden renderer after an idle period. Try `dittors --daemon` for one session. The next popup takes longer to open while the native process keeps listening.
- Smaller GPUI controls share text editing, scrolling, shortcut and selection behavior. Escape respects IME composition. Hiding a cleared search no longer leaves the query in its undo stack.
- Desktop backends share capture, retry and paste decisions. Windows retries a lost clipboard handle during format enumeration and checks privacy markers again. Wayland checks conflicting MIME offers and macOS stops polling during screen lock and sleep.
- On macOS, restoring focus without a known target now returns immediately, even when no AppKit event loop is running.

### Privacy and reliability

- A separate Vault process handles each unlock session. New encrypted entries authenticate their identity and expiry. A stale copy confirmation cannot outlive its session.
- Privacy rules cover additional native formats, including Windows UTF-16 URLs and filenames. Pending clipboard writes and deferred keystrokes are revoked across lock and unlock.
- Fixed dropped paste acknowledgements under load, inconsistent history reads during edits, and cleanup after interrupted imports and failed restores.

[Verify the downloads and build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.10.0/docs/SIGNING.md). Windows executables have no Authenticode signature. macOS apps are signed ad hoc and have no Apple notarization.

## v0.9.0 · Desktop controls, privacy rules and Windows setup

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.9.0/README.md) · [中文说明](https://github.com/maoxiao0314/DittoRs/blob/v0.9.0/README_zh.md)

### Desktop

- Resize any popup view from all four edges and corners. Windows uses native hit testing and one DWM outline. Wayland delegates resizing to the compositor.
- A focused search field, quieter dividers, clearer selection and more space around previews improve both themes. The tray or menu bar now shows when monitoring is paused.
- On a new profile, review the history shortcut or import from Ditto, CopyQ, EcoPaste or ClipboardX. Shortcut conflicts link to the editor. Short notices confirm settings, copies and plain-text pastes.

### Privacy and updates

- Review and toggle individual detectors, add keywords, regular expressions and exceptions, and test samples in memory. Optional skip notices show only a category. Existing profiles keep their default protections.
- Open **Settings → About** to copy a redacted diagnostic summary or check GitHub for a release. Automatic checks are opt-in, at most once a day. No automatic downloads or installs.

### Windows installer

- Choose an installation directory, desktop shortcut and sign-in startup. Launch from the finish page, repair from Windows, or use silent installation.
- Restart Manager can close the installed instance for maintenance. Uninstall removes the installed files, shortcuts and startup entry while preserving the profile, including the vault.

## v0.8.0 · macOS desktop support

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.8.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.8.0/README_zh.md)

### macOS

- Install the Apple Silicon or Intel DMG, or use the [project’s Homebrew tap](https://github.com/maoxiao0314/DittoRs/blob/v0.8.0/README.md#macos). Both disk images contain DittoRs.app and the CLI. The app carries an ad hoc signature and has not been notarized by Apple.
- Open history from the menu bar or press **Control + backtick**. Carbon registers global shortcuts and keeps the previous bindings on conflict. Use **⌘Return** to copy, **⌘E** to edit, **⌘1–9** for numbered paste and **⌘,** for settings.
- The new `clip-macos` backend reads text, HTML, PNG, TIFF and file URLs from NSPasteboard. It skips concealed, transient, auto-generated and 1Password-marked items. Vault copies carry both concealed and transient markers.
- Grant Accessibility permission for automatic paste into the previous app. Without permission, DittoRs copies the selection and prompts you to paste manually.
- Apple Vision recognizes English and Chinese text locally. Search recognized text with `ocr:invoice` or a regular query.

### Verification

CI runs native pasteboard, hotkey, profile, LaunchAgent and Vision tests on Apple Silicon and cross-compiles the Intel binaries. The [release checksums and build attestations](https://github.com/maoxiao0314/DittoRs/blob/v0.8.0/docs/SIGNING.md) cover all eight Windows, Linux and macOS packages. We welcome reports about menu bar interaction, multiple displays and cross-app paste on physical Macs.

## v0.7.0 · Linux desktop support

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64)** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.7.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.7.0/README_zh.md)

### Linux

- Install the Debian/Ubuntu `.deb` for an applications menu entry, or extract the portable `.tar.gz` to a writable directory. The portable build keeps history in the adjacent `data/` directory.
- On X11, open history with **Ctrl + backtick**. XFixes tracks clipboard changes and XTest pastes into the previous window. If XTest is unavailable, paste manually.
- On Wayland, bind `dittors --toggle` in the compositor. Select a clip and paste it manually in the target app. Capture and clipboard writes require `ext-data-control-v1` or `zwlr-data-control-v1`. Run `dittors-cli doctor` to check support.
- Both backends handle UTF-8 text, HTML, PNG and file URIs. They skip selections marked secret by the KDE password manager hint and mark private writes. Offline OCR remains Windows-only.
- Each profile has a separate lock and local socket. Use `--show` or `--toggle` to control the running window without resuming paused capture. Linux also supports XDG autostart and a tray on desktops with a StatusNotifierWatcher.

### Build and verification

- The GUI and CLI now use shared configuration, shortcuts and desktop contracts in `clip-platform`. The selected backend, `clip-win32` or `clip-linux`, reports which controls are available.
- CI runs isolated clipboard and window tests on Xvfb and clipboard tests on headless Sway. The release workflow installs the Debian package, runs diagnostics and purges the package on a disposable runner.
- [Verify the release](https://github.com/maoxiao0314/DittoRs/blob/v0.7.0/docs/SIGNING.md) with the combined `SHA256SUMS.txt` and GitHub build attestations for all six packages and the checksum list.

## v0.6.1 · Smaller profiles, faster filtered search and safer paste

**Windows 10 22H2 and Windows 11 · x64 and ARM64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.6.1/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.6.1/README_zh.md)

Exit DittoRs from the tray before upgrading. Back up your profile before opening it with the new version. Existing attachments remain readable. The largest storage savings apply to new imports.

### Performance

- In [Windows Sandbox measurements](https://github.com/maoxiao0314/DittoRs/blob/v0.6.1/docs/BENCHMARKS.md), the x64 candidate unpacked to 28.58 MiB, down from 43.81 MiB. The same 10,000 imported clips used 3.28 MiB, down from 10.30 MiB. Short Unicode text can now stay in SQLite when the original format can be reconstructed exactly.
- The clipboard listener and database start alongside graphics initialization. Median time to Windows input idle fell from 2,247 to 496 ms. The hidden window was ready at 1,220 ms. Opening during startup can still take longer than opening after idle.
- History shows the first results while it counts the remaining matches. On 100,000 clips, three selected app, type and alias queries ran 4–24× faster than the first optimization snapshot. In a separate CLI test, importing 10,000 Ditto text clips took 0.69 s instead of 1.75 s.
- Preview skips cancelled work, bounds JSON formatting and uses lighter syntax highlighting. History remains readable during attachment cleanup. Per-app delay rules can again inherit the global setting.

### Fixes

- The latest-text shortcut waits for accepted captures and refuses to paste an older clip if the new read or write fails.
- Revoking a capture cleans up new files without removing shared attachments.
- Retrying a Ditto import repairs missing or truncated Unicode attachments from older profiles. The importer also handles legacy tables with a column named `rowid`.
- Releasing a drag before loading finishes cancels that drag without interrupting an unrelated shortcut.
- The paste queue drops obsolete versions with a notice and keeps the current entry on temporary errors. After a jump to the end of a search, paste and queue actions wait for the intended selection.
- Preview and paste reject conflicting inline and file-backed contents. Backup and export check payload sizes before accepting a profile.

### Download verification

The [privacy guide](https://github.com/maoxiao0314/DittoRs/blob/v0.6.1/PRIVACY.md) and [verification instructions](https://github.com/maoxiao0314/DittoRs/blob/v0.6.1/docs/SIGNING.md) clarify what stays local and how to check downloads. The installers and executables are unsigned. Verify the SHA-256 hashes and GitHub build attestations for both installers, both ZIPs and `SHA256SUMS.txt`.

## v0.6.0 · Windows ARM64, portable history and smaller builds

**Windows 10 22H2 and Windows 11 · x64 and ARM64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.6.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.6.0/README_zh.md)

- Both architectures have a per-user MSI and a portable ZIP. The app and CLI link the Visual C++ runtime statically. Choose the package for your processor and exit the tray app before upgrading.
- Windows 10 uses the available title bar color attribute and skips unsupported corner styling. The desktop tests ran on Windows 11 x64. Windows 10 fallback tests and ARM64 cross-build and installer checks cover the other targets pending device tests.
- The x64 app shrank by about 25% in [paired local builds](https://github.com/maoxiao0314/DittoRs/blob/v0.6.0/docs/BENCHMARKS.md#size-and-memory-investigation). A bounded SQL highlighter replaces large grammar tables. Hidden history pages and unused SQLite caches are released after use.
- Import offline CopyQ, EcoPaste and ClipboardX histories from Settings or the CLI. JSONL exchange preserves ordinary clips and their formats in a companion asset directory. Vault entries stay out of the export.
- A [Windows Sandbox benchmark](https://github.com/maoxiao0314/DittoRs/blob/v0.6.0/docs/BENCHMARKS.md) measures five tools on the same synthetic history and reports complete process trees before and after opening history.
- CI checks Rust 1.100.0, the target architecture and runtime imports. GitHub [build provenance](https://github.com/maoxiao0314/DittoRs/blob/v0.6.0/docs/SIGNING.md) covers both installers, both ZIPs and `SHA256SUMS.txt`. These downloads do not carry an Authenticode signature.

## v0.5.2 · Credential detection and tray clicks

**Windows 11 x64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.5.2/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.5.2/README_zh.md)

- Credential detection now recognizes tokens next to Chinese text and after a list hyphen, including Slack tokens. Ordinary shell paths and hyphenated identifiers still pass through. The fix applies to new captures and leaves existing history unchanged.
- After the taskbar overflow panel dismisses history, clicking the tray icon a few seconds later keeps history closed. Switching to another app ends that interaction immediately.

## v0.5.1 · Capture, window sizing and draft fixes

**Windows 11 x64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.5.1/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.5.1/README_zh.md)

### History and privacy

- Opening the same data directory twice now wakes the existing window, even during startup. Paused capture stays paused. Separate profiles can still run side by side.
- Recopying plain text after another clip no longer brings back an old hyperlink or rich formatting. Only consecutive writes from the same source can supplement a clip during a short burst. The combined formats respect the capture size limit.
- Screenshots with different captions remain separate while sharing identical image data. Shell paths containing words such as `task-` no longer match an embedded credential prefix.
- Search covers the first 131,072 Unicode characters of ordinary text clips. List summaries stay at 2,000 characters. The first launch after upgrading rebuilds the index from local data.

### Windows and editing

- Resize from the lower-right corner in history, settings, the text editor and the vault. Small drags use the outer window size at the current DPI. Group and queue panels block the grip. Reversing the mouse wheel restores a floating image to its previous size.
- Hiding the window keeps an unsaved F2 draft in memory. Esc asks before discarding changes. Cancelling a restore keeps the four pending retention and capture limits. Undo and Save remain visible in the smallest Data view.
- Clicking the tray icon through Windows' overflow panel no longer reopens a just-dismissed window. The tray menu now includes Settings and Open logs folder.

### Distribution

- Packaged guides link to the matching release when a file is available only on GitHub. The MSI supplies the DittoRs icon for Installed apps and retains its upgrade identity.

## v0.5.0 · Clipboard capture and Quick Paste

**Windows 11 x64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.5.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.5.0/README_zh.md)

### Capture and privacy

- Read each available clipboard update immediately and retry empty or busy reads. In a Windows 11 test, all ten commands copied from an Edge page at 20 ms intervals arrived in order. Windows cannot recover a copy overwritten before the first read.
- Merge matching formats received within two seconds. A screenshot published as DIB, DIBV5 and PNG can now occupy one row. Text matching normalizes line endings, and file matching ignores list order. Recopying later brings the existing capture forward with fresh formats. Imported rows remain separate.
- Fixed credential false positives for common shell commands. Check `capture.log` for skip reasons without clipboard text. You can now ignore unidentified sources under Privacy.
- Fixed stale vault reveals after locking, revoked pending copies on failed reauthentication and tightened privacy checks on clipboard writes.

### Quick Paste and settings

- Click the tray icon to toggle history. Drag the title or an empty part of the header to move the window. Ctrl+Shift+K keeps it open across apps. Switching apps leaves settings, forms, menus and the editor open and locks the vault.
- Record or reset 42 shortcuts, configure per-app rules, choose mouse actions, density and paste mode, and set retention and capture limits inline. Pinned and protected clips are exempt from cleanup. Active backups retain their payloads.
- Press F2 to edit a text clip or save a new copy. Export images as PNG or WebP. Copy colors as HEX, RGB or HSL. Filter by link or code, see highlighted matches and use actions on hover. Deleting a queued clip no longer disrupts an active paste.
- Keep results visible while typing and refresh the open list after capture. Rapid scrolling follows the wheel without accumulating extra travel. The 24 MiB thumbnail cache clears on hide or vault lock. Transitions follow Windows animation settings.
- Updated GPUI Kit to 1.1.0 and added dependency, license and package integrity checks.

### Upgrade

Exit DittoRs from the tray. Run the new MSI, use `scoop update dittors` or preserve the existing `data` directory when replacing portable files. The downloads are unsigned. Verify them against `SHA256SUMS.txt`.

### 中文说明

- 复制后立即读取，遇到空内容或占用时重试。Windows 11 上用 Edge 页面间隔 20 ms 连续复制 10 条命令，全部按序入库。若首次读取前内容已被覆盖，Windows 无法找回。
- 两秒内收到同一内容的补充格式时原地合并。截图按像素和尺寸识别，文本统一换行，文件列表忽略顺序。稍后再次复制会更新原条目的格式和排序，导入记录独立保留。
- 修复常见命令被误判为凭据的问题。可在隐私页忽略未知来源，在 `capture.log` 中查看跳过原因，日志不含剪贴板正文。修复保险库锁定后旧请求仍可能显示明文的问题，重新验证失败时撤销待处理的复制。
- 单击托盘图标切换窗口，拖动标题或顶栏空白处移动窗口，Ctrl+Shift+K 固定窗口。切换应用时设置、表单、菜单和编辑器保持打开，保险库会锁定。
- 支持录制和重置 42 项快捷键，按应用设置规则，调整鼠标动作、列表密度和默认粘贴模式。保留策略与捕获限制可直接填写。清理时保护置顶、永不清理条目及备份正在使用的载荷。
- F2 编辑文本或另存为新条目，图片可导出 PNG 或 WebP，色卡可复制 HEX、RGB 或 HSL。新增链接与代码筛选、命中高亮、缩略图和悬停操作。删除队列项不再打断当前粘贴。
- 输入时保留原列表，捕获后刷新当前窗口。快速滚动不再累积延迟位移。隐藏窗口或锁定保险库会清空 24 MiB 缩略图缓存，动效遵循系统设置。升级到 GPUI Kit 1.1.0，补充依赖、许可证和安装包完整性检查。

升级前请从托盘退出。安装版运行新版 MSI，Scoop 用户执行 `scoop update dittors`，便携版保留原有 `data` 目录。下载文件未签名，请核对 `SHA256SUMS.txt`。

## v0.4.0 · Windows distribution

**Windows 11 x64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.4.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.4.0/README_zh.md)

### Install and update

Scoop users can install the portable edition from the project's bucket.

```powershell
scoop bucket add dittors https://github.com/maoxiao0314/DittoRs
scoop install dittors/dittors
```

Exit DittoRs from the tray before running `scoop update dittors`. Scoop keeps history, settings and the vault in its persistent `data` folder. The MSI uses a separate profile. Back up before switching editions.

For an existing MSI installation, run `DittoRs-0.4.0-windows-x64.msi`. For a manual ZIP upgrade, retain the old `data` folder beside `dittors.exe`. The downloads are unsigned. Compare their hashes with `SHA256SUMS.txt`.

### Changes since v0.3.0

- Added a Scoop manifest with GitHub release detection and checksum updates. Windows CI checks the published package against an existing profile.
- Added a WinGet manifest generator that verifies the published MSI and reads its actual product code. Submission to the WinGet catalog is a separate step.
- Added isolated packaging output, ZIP layout and checksum checks, and release checks for both package managers.
- Updated both guides with installation steps, migration measurements and new English and Chinese screenshots in both themes. The screenshot example uses the workspace version.

### 中文说明

本版新增 Scoop 安装与更新支持。更新前请从托盘退出。Scoop 会保留历史、设置和保险库，和 MSI 安装版使用不同的数据目录，切换前请先备份。安装版可直接运行新版 MSI，手动升级便携版时请保留原有的 `data` 目录。

新增 WinGet 清单生成脚本和打包校验，更新了双语说明、迁移实测摘要及两套主题截图。WinGet 社区仓库收录需另行提交审核。

## v0.3.0 · English and Simplified Chinese

**Windows 11 x64** · [English guide](https://github.com/maoxiao0314/DittoRs/blob/v0.3.0/README.md) · [中文使用说明](https://github.com/maoxiao0314/DittoRs/blob/v0.3.0/README_zh.md)

DittoRs opens in Simplified Chinese on Chinese-language Windows systems and in English elsewhere. Press **Ctrl+,** and choose **General → Language** to switch immediately.

### Quick Paste

- Each row shows the source, age and alias on a second line. Links, colors and code have distinct icons. Opening a preview keeps the list width steady.
- Smooth wheel scrolling follows the Windows animation setting. Touch gestures and keyboard navigation still respond immediately.
- Settings are grouped by task. Shortcut labels line up, and toolbar tips close when you switch panels.

### Installation and upgrades

Exit DittoRs from the tray before upgrading. Run `DittoRs-0.3.0-windows-x64.msi` for a per-user install, or extract the complete portable ZIP and keep your existing `data` folder beside `dittors.exe`. Existing profiles, backups and vaults stay compatible. The binaries are unsigned. Check the download against `SHA256SUMS.txt`.

### 中文说明

按 **Ctrl+,** 打开 **设置 → 常规 → 语言**，可即时切换简体中文和英文。历史列表新增来源、时间和别名副行，打开预览时列表宽度保持稳定。滚轮平滑滚动遵循 Windows 动画设置，键盘选条即时响应。

升级前请从托盘退出 DittoRs。安装版可直接运行新版 MSI，便携版请完整解压并保留原有的 `data` 目录。安装包未签名，下载后请核对 `SHA256SUMS.txt`。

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

The original Windows 11 screenshots at 150% scaling used 11 synthetic clips and application labels, including a pinned JSON clip.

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

See the [archived Windows measurements](https://github.com/maoxiao0314/DittoRs/blob/v0.2.0/docs/PERFORMANCE.md#windows-11-reference-measurements) for the original migration and idle session.
