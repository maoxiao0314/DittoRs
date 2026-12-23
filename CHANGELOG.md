# Changelog

## Unreleased

- Quick Paste keeps the previous results visible while typing. Search, results, preview and hints redraw independently. Keyboard navigation during a search applies to the new results.
- Rapid wheel scrolling now follows the wheel immediately. Reversing direction cancels the remaining travel. New thumbnails load when scrolling stops.
- Filter by links or code, see matched text and image thumbnails in history, and use per-row actions. Deleting a clip requires confirmation and removes its shortcut and queue entries.
- Copy colors as HEX, RGB or HSL. Image previews reuse reduced pixels within a 24 MiB budget that clears on hide or vault lock.
- Settings and the editor wrap long labels. Short transitions follow Windows animation preferences.

### 中文说明

快速粘贴在连续输入时保留上一页，按区域更新列表和预览。快滚时列表跟随滚轮移动，反向立即取消原有惯性，停下后再加载可见行的缩略图。

新增链接与代码筛选、命中高亮、行内图片缩略图和悬停操作。删除单条记录需确认，并同步移除对应热键和队列项。色卡支持复制 HEX、RGB 与 HSL。隐藏窗口或锁定保险库会清空缩略图缓存。设置和编辑器适配长文案，动效遵循系统偏好。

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

See the [Windows measurements](docs/PERFORMANCE.md#windows-11-reference-measurements) for the 25 GB migration and the idle session.
