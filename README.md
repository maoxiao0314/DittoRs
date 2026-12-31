# DittoRs

[![CI](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/maoxiao0314/DittoRs/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/maoxiao0314/DittoRs?label=release)](https://github.com/maoxiao0314/DittoRs/releases/latest)
[![License](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows_10_%26_11-x64_%7C_ARM64-0078D4)
![Linux x86_64](https://img.shields.io/badge/Linux_x86__64-X11_%7C_Wayland-555555)
![macOS 13+](https://img.shields.io/badge/macOS_13%2B-Apple_Silicon_%7C_Intel-333333)

[English](README.md) · [简体中文](README_zh.md) · [Releases](https://github.com/maoxiao0314/DittoRs/releases) · [Contribute](CONTRIBUTING.md)

**Windows 10 22H2 / 11 (x64 and ARM64) · Linux (x86_64, X11 and Wayland) · macOS 13+ (Apple Silicon and Intel)**

DittoRs is a native clipboard manager built with Rust and GPUI Kit. Import your [Ditto](https://github.com/sabrogden/Ditto) groups, pins and aliases, search history, paste a selection or queue clips in order. The interface follows the system language or your choice of English or Simplified Chinese.

**v0.11.10** improves Windows OCR for long screenshots and tables, reclaims unused space in history files and shows release notes inside the app. [Recover from a failed MSI update](docs/SIGNING.md#windows-upgrade-recovery) · [Compact popup](assets/screenshots/compact-en-light.png) · [Release notes](CHANGELOG.md) · [Performance tests](docs/benchmarks/v0.11.0.md) · [Compare five tools](#clipboard-tools-compared)

[Back up your profile](docs/MIGRATION.md#upgrading-dittors) before upgrading. The first writable open updates the indexes. Keep the original backup for rollback.

**Windows** · [**x64 setup EXE**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-x64-setup.exe) · [**ARM64 setup EXE**](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-arm64-setup.exe) · [x64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-x86_64-pc-windows-msvc.zip) · [ARM64 ZIP](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-aarch64-pc-windows-msvc.zip) · [x64 MSI](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-x64.msi) · [ARM64 MSI](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-windows-arm64.msi) · [Scoop](#scoop)

**Linux** · [Debian / Ubuntu .deb](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors_0.11.10_amd64.deb) · [Portable .tar.gz](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/dittors-v0.11.10-x86_64-unknown-linux-gnu.tar.gz) · [Installation and shortcuts](#linux)

**macOS** · [Apple Silicon DMG](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-macos-arm64.dmg) · [Intel DMG](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/DittoRs-0.11.10-macos-x86_64.dmg) · [Homebrew](#macos)

[SHA-256](https://github.com/maoxiao0314/DittoRs/releases/download/v0.11.10/SHA256SUMS.txt) · [Verify build provenance](docs/SIGNING.md)

![Search for ditto, filter code, preview an image and paste a color into a blank field](assets/screenshots/demo.gif)

*Windows 11 at 150% scale. The demo uses a disposable history. It ends by copying and pasting `#D97757` into a test window.*

<details>
<summary>English screenshots · Quick Paste, image preview and settings</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/quick-paste-en-dark.png">
  <img src="assets/screenshots/quick-paste-en-light.png" alt="Quick Paste with a pinned JSON clip, its alias and a syntax-highlighted preview">
</picture>

*The pinned JSON clip has the alias `lookup`. [Light](assets/screenshots/quick-paste-en-light.png) · [Dark](assets/screenshots/quick-paste-en-dark.png)*

[Floating image preview](assets/screenshots/floating-en-light.png) · [Side preview](assets/screenshots/image-en-dark.png) · [Shortcuts](assets/screenshots/shortcuts-en-dark.png) · [Privacy](assets/screenshots/privacy-en-light.png) · [Narrow Data tab](assets/screenshots/data-en-light.png) · [Window corners at 150%](assets/screenshots/corners-150.png). The demo profile uses dedicated test shortcuts.

</details>

## Get started

### Windows

1. Use the quick setup EXE, [Scoop](#scoop) or MSI and launch **DittoRs** from Start. For a portable copy, extract the entire ZIP to a writable folder and run `dittors.exe`. The source archives on GitHub contain code only.
2. Copy a line of text. Return to your editor, press **Ctrl + backtick** to open history, type a few words and press **Enter**. You can also click the tray icon to show or hide history. Right-click for the menu.
3. Press **Ctrl+,** for settings or **Ctrl+O** to [import from Ditto](#import-from-ditto). If the shortcut is already taken, right-click the tray icon and choose **Settings**. **Open Logs Folder** takes you to the current profile and its `capture.log`.

Choose **Settings → General → Language** to switch immediately. In `config.toml`, `language = "auto"` selects Simplified Chinese for Chinese Windows display languages and English otherwise. Use `"en"` or `"zh-CN"` to override it.

| Edition | Configuration and history |
| --- | --- |
| Installer | `%LOCALAPPDATA%\DittoRS` |
| Portable | `data` beside `dittors.exe` when `portable.flag` is present |
| Scoop | `%USERPROFILE%\scoop\persist\dittors\data` by default |

Both programs accept `--data-dir`, which overrides `DITTORS_DATA_DIR` and the defaults. Use a local disk for the history. [Configuration example](docs/windows-config.example.toml)

**Quick setup EXE.** Choose `DittoRs-0.11.10-windows-x64-setup.exe` or its `DittoRs-0.11.10-windows-arm64-setup.exe` counterpart. Confirm the options and click **Install**. The program lives in `%LOCALAPPDATA%\Programs\DittoRs-Quick`. For an older copy without **Update and restart**, quit and run the newer Quick setup EXE once. MSI users can stay on MSI. To switch, quit from the tray and uninstall the old package in **Installed apps** first. Both installers keep history, settings and the vault in the same Windows profile.

**MSI setup.** Review the license, choose an install folder (default `%LOCALAPPDATA%\Programs\DittoRS`) and optionally add a desktop shortcut or start at sign-in. Select **Launch DittoRs after setup** to start it automatically. The installer uses Windows Restart Manager to close the installed copy during updates. Save unfinished edits first. For unattended installs use `msiexec /i DittoRs-0.11.10-windows-x64.msi /qn /norestart`. Set `INSTALLDIR="D:\Apps\DittoRs"`, `DESKTOPSHORTCUT=1` or `AUTOSTART=1` as needed.

**Files in use or error 1926?** Save edits and exit DittoRs from the tray. If the failed upgrade removed DittoRs from **Installed apps**, reinstall to the default folder under the same account. Leave `Config.Msi` permissions intact. [Recovery steps](docs/SIGNING.md#windows-upgrade-recovery)

**Setup looks stuck?** Windows Installer can spend about two minutes checking system policy. If a v0.11.6 completion window is off-screen, bring it back with Alt+Space → Move and click **Finish**. Let setup finish before starting another install. To use your installed profile without MSI, quit DittoRs, extract a **fresh ZIP** into its own folder and rename `portable.flag` to `portable.flag.off` before launching `dittors.exe`. Keep the flag for existing portable profiles with a `data` folder. [Check the install log and profile path](docs/SIGNING.md#offline-windows-installation)

Use **Installed apps** or **Uninstall DittoRs** in Start to remove the program, shortcuts and its startup entry. The history, settings and vault stay in the profile above. For a portable upgrade exit the app and keep the existing `data` folder beside the new executables.

Both x64 and ARM64 builds link the Visual C++ runtime statically. The minimum target is Windows 10 22H2 (build 19045). Desktop tests run on Windows 11 x64. Windows 10 has [compatibility and simulated fallback tests](docs/WINDOWS_PITFALLS.md). ARM64 has cross-build, PE and installer checks. Device testing on Windows 10 and ARM64 is still pending.

Windows installers and executables have no Authenticode signature. [Verify checksums and build provenance](docs/SIGNING.md) before running them.

### Scoop

With [Scoop](https://scoop.sh/) and Git installed, add the project's bucket and install the portable build in PowerShell.

```powershell
scoop bucket add dittors https://github.com/maoxiao0314/DittoRs
scoop install dittors/dittors
```

Open **DittoRs** from Start. Exit the tray app before running `scoop update dittors`. Scoop keeps the entire `data` folder, including history, settings and the vault. The MSI and Scoop editions use separate profiles. Back up before switching.

### Linux

The release packages are built on Ubuntu 22.04 (glibc 2.35). The GUI needs a working graphics driver. The isolated desktop tests use Mesa Lavapipe. Download one of the Linux packages above and run the matching commands from your downloads folder.

**Debian / Ubuntu** installs a DittoRs entry in the applications menu.

```sh
sudo apt install ./dittors_0.11.10_amd64.deb
dittors-cli doctor
dittors --show
```

**Portable** builds need a writable folder. Keep `portable.flag` and preserve the adjacent `data/` directory when updating.

```sh
tar -xzf dittors-v0.11.10-x86_64-unknown-linux-gnu.tar.gz
./DittoRs/dittors-cli doctor
./DittoRs/dittors --show
```

The installed build uses `$XDG_DATA_HOME/dittors` or `~/.local/share/dittors` by default. The tray needs a StatusNotifierWatcher. Use `dittors --show` to open history without a tray. Waking an existing window leaves paused capture paused.

| [Desktop](docs/ARCHITECTURE.md#linux-desktop-preview) | Open history and paste |
| --- | --- |
| X11 | Press **Ctrl + backtick** to open history. **Enter** restores the target and pastes via XTest. Without XTest, paste manually. |
| Wayland | Bind `dittors --toggle` in the compositor. **Enter** copies the selection for manual paste. Capture and clipboard writes require `ext-data-control-v1` or `zwlr-data-control-v1`. Without either protocol, you can still browse history. |

**Wayland shortcuts.** Choose a free key combination, for example Super+V. For a portable build, replace `dittors` with the absolute path to the binary.

- Add `bindsym Mod4+v exec dittors --toggle` to your [Sway configuration](https://man.archlinux.org/man/sway.5.en).
- In [Hyprland’s Lua configuration](https://wiki.hypr.land/configuring/core/binds/), use `hl.bind("SUPER + V", hl.dsp.exec_cmd("dittors --toggle"))`.
- In KDE Plasma, add a custom shortcut for `dittors --toggle` in System Settings.

**Offline OCR on Linux (source builds after v0.11.10).** On Debian or Ubuntu, install the languages you use and restart DittoRs. For English and Simplified Chinese, run `sudo apt install tesseract-ocr tesseract-ocr-eng tesseract-ocr-chi-sim`. Traditional Chinese uses `tesseract-ocr-chi-tra`. Check `ocr_available` and `ocr_languages` in `dittors-cli doctor`. Both X11 and Wayland work without Tesseract for normal clipboard use.

Wayland lacks desktop image pins and per-app paste rules. Run `dittors-cli doctor` to check the session, clipboard protocol and tray. For GNOME or KDE display problems, [open an issue](https://github.com/maoxiao0314/DittoRs/issues) with the desktop version, session type and scaling. Use synthetic clips in screenshots.

### macOS

**DMG** · Download the image for your Mac, open it and drag **DittoRs.app** to **Applications**. Eject the image and launch DittoRs from Applications. The bundled CLI is at `/Applications/DittoRs.app/Contents/MacOS/dittors-cli`.

**Homebrew** · Use the project's [tap](https://docs.brew.sh/Taps) to install the app and add `dittors-cli` to your path.

```sh
brew tap maoxiao0314/dittors https://github.com/maoxiao0314/DittoRs.git
brew install --cask maoxiao0314/dittors/dittors
```

**First launch** · DittoRs carries an ad hoc signature and has not been notarized by Apple. If Gatekeeper cannot verify the developer, [check the download and build provenance](docs/SIGNING.md) first. If you trust the app, choose [System Settings → Privacy & Security → Open Anyway](https://support.apple.com/en-us/102445) and confirm.

Click the menu bar icon or press **Control + backtick** to open history. Right-click the icon for settings, pause and quit. For automatic paste, enable **DittoRs** under [System Settings → Privacy & Security → Accessibility](https://support.apple.com/guide/mac-help/allow-accessibility-apps-to-access-your-mac-mh43185/mac). Use **+** to add the app if needed. Without this permission, **Return** copies the selection. Press **⌘V** in the destination app to paste.

The default profile is `~/Library/Application Support/DittoRs`. Homebrew’s `--zap` also removes the default configuration file and login LaunchAgent. Back up settings before using it.

CI runs [native tests on the build Mac and verifies both disk images](docs/ARCHITECTURE.md#macos-backend). We welcome [reports from Mac users](https://github.com/maoxiao0314/DittoRs/issues) about the menu bar, multiple displays and pasting between apps. Include your macOS version and chip, and use synthetic examples.

### First run and updates

A fresh, empty profile shows the history shortcut and offers imports from Ditto, CopyQ, EcoPaste and ClipboardX. Choose **Skip** to start empty. When monitoring is paused the tray or menu bar shows a pause symbol.

On Windows, opening DittoRs again wakes the existing window. If you paused capture, it stays paused across relaunch, lock and unlock.

**Settings → About** shows the build and backend. Use **Copy diagnostics** for a short summary without paths or history. **Check for updates** is also in the tray menu. A check uses system `curl` to read the latest GitHub release. Automatic checks are off by default. Set `check_for_updates = true` for at most one automatic request per day. Use **What’s new** to read the changes before updating. The current release notes are also available offline in About. On Windows and macOS you can copy an upgrade command and run it yourself.

On a registered Windows installation, choose **Update and restart** when a newer stable version is available. Quick setup downloads the matching EXE and runs it silently. MSI installations use Windows Installer. DittoRs verifies the package before it closes, then starts again with the same profile. Save edits, finish transfers, close pinned images and empty the paste queue first. Quick setup through v0.11.8 and MSI before v0.11.5 require a manual upgrade first. For portable or package-managed copies, use the release page or the original package manager.

## Find and paste

One desktop instance handles capture for each data directory. Starting DittoRs again opens the existing window and leaves paused capture paused.

For a smaller popup, close the preview with **F3** and drag an edge or corner. The list fits down to **336 × 256** logical pixels and remembers its size by default. The **…** menu keeps the queue, vault and paste actions within reach.

On Windows, X11 and macOS, **Settings → General** has two independent switches.

- **Floating preview in single-column mode** is on by default. Close the side pane with **F3**. Pause over a row or press Space with an empty search. The preview follows the row and fits the content. Move into it to scroll text or zoom an image. Hovering leaves the paste selection unchanged.
- **Show desktop capsule on blur** is off by default. With **Hide when focus leaves the window** enabled, switching apps leaves a small button at the screen edge. Click it to reopen history or × to dismiss it. The capsule shows no clipboard content.

**Resume browsing history** restores the group, selection, scroll offset and ordinary search when you reopen Quick Paste. It defaults to off and keeps the position in memory until you lock the session or exit.

Search covers the first **131,072 Unicode characters** of each ordinary text clip. List summaries use at most 2,000 characters. The original paste payload stays intact. New Ditto imports also match a distinct short title and body. Search also accepts one or two Chinese characters. It uses a field-aware short-term index when possible and falls back to a database query when needed.

Choose **Links** or **Code** to add `type:link` or `type:code` to your query. **All** clears the type while keeping other filters. Hover over a result to pin, copy, edit, float an image or delete the clip. Select a color to copy its HEX, RGB or HSL value from the preview.

Click the pin next to the search field and choose **Hide pinned**. The button changes to a crossed-out eye. Numbered shortcuts now start with the most recent unpinned clip. This setting (`hide_pinned = true`) persists across restarts and is also in **Settings → General**. Choose **Show all clips** to restore the original pin order, or use `pin:true` or `pin:false` for a single search.

Try `app:code pin:true` for pinned clips from a matching application, `type:img ocr:invoice` for screenshots, or `file:.rs` for copied file paths. Click a filter chip to remove just that condition. File clips refer to the original files. Moving or deleting those files can break a later paste.

For screenshots, **Source** identifies the app that put the image on the clipboard. The capture tool can differ from the app in the picture. Wayland and some screenshot tools provide no source. The preview distinguishes missing capture information from imports that supplied no app name. Neither label is stored as an app or matched by `app:`.

Use `note:"release notes"` for a phrase in notes, `alias:sig` for part of an alias or `keep:true` for clips protected from automatic deletion. Combine filters with spaces. Quote the whole expression, such as `"keep:true"`, to search for the literal text.

The table shows Windows and Linux defaults. Global shortcuts and desktop image pins work on Windows, X11 and macOS. Offline recognition uses Windows OCR, Apple Vision or optional local Tesseract on Linux.

On [macOS](docs/macos-config.example.toml), use **⌘Return** to copy only, **⌘1–9** for numbered paste, **⌘E** to edit and **⌘,** for settings. Use Option for Alt. The global history and queue shortcuts still use Control.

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

The queue remembers the version you selected. If that version changes or disappears, DittoRs removes its queued copies and tells you. Press Ctrl+Shift+G again for the next clip. A temporary read error keeps the clip at the front.

Drag the title or empty space in the header to move the window. Settings, the editor, forms and menus stay open when you switch apps. The vault locks on focus loss.

Click once to select and double-click to paste. Settings lets you enable single-click paste, choose a middle-click action and adjust row density. Drag any edge or corner to resize history, settings, the editor or the vault. Enable size memory in General to keep the dimensions. Plain-text mode leaves images and files intact.

On Windows, drag a row or an image in the floating preview into a drop target. Press Esc to cancel. DittoRs keeps the system clipboard intact and offers a [temporary PNG](PRIVACY.md#what-stays-on-disk) for ordinary screenshots. A terminal may insert only the path. Attach or copy the file before it expires. When a very wide strip would shrink below one line, the floating preview shows its readable OCR text. Open the side pane with F3 to see the original.

Under **Settings → Shortcuts**, click a binding and press the new keys. Esc cancels recording. Backspace clears either optional global shortcut, for pasting the latest clip as text or pausing capture. Numbered paste accepts Ctrl, Alt or Command (macOS only), or you can turn it off. [Example configuration](docs/windows-config.example.toml)

Hiding the window keeps your text draft in memory until you exit DittoRs. Press Esc twice to discard changes. In the editor, Ctrl+S replaces the clip with plain text and Ctrl+Shift+S saves a new clip. On macOS, ⌘S and ⇧⌘S also work. Use **Save image as…** in the menu or preview for full-resolution PNG or WebP.

Windows supports 38 configurable in-window actions and four global actions. Global shortcuts use `RegisterHotKey` without a low-level keyboard hook.

In **Settings → Privacy**, select automatic recognition or an installed language. Screenshots share the same contrast, transparency and long-image handling across platforms. Windows can combine English and Chinese by line. macOS uses Vision’s language detection. On Linux, automatic mode selects Simplified or Traditional Chinese when available and adds English if installed. An unavailable explicit language never silently falls back to another model.

**Use your own OCR model (source builds after v0.11.10).** Install [Tesseract 5](https://github.com/tesseract-ocr/tesseract/releases) in its standard location on Windows, use `brew install tesseract` on Apple Silicon or a local Tesseract installation under `/usr/local/bin` or `/opt/local/bin` on Intel Macs or install `tesseract-ocr` on Debian or Ubuntu. Restart DittoRs. Under **Settings → Privacy → Text recognition → Choose model…**, select one trusted [`.traineddata` file](https://github.com/tesseract-ocr/tessdata_fast), such as `chi_sim.traineddata`. The app tests the file locally before saving. **Use default** restores the previous language and platform engine.

You can also set `ocr_model` at the top of `config.toml` to an absolute file path, for example `ocr_model = 'C:\OCR\eng.traineddata'`. An empty string restores the default. Keep the file in place. DittoRs saves only the path and never downloads models. Check `dittors-cli doctor` for `ocr_available=true` and `ocr_model=custom`. Changing models leaves existing OCR text untouched until you rerun recognition.

Press **Ctrl+R** on an image to rerun OCR. In the preview, you can scroll through the text independently and correct mistakes without changing the image. A blank retry keeps existing corrections. Check small type, punctuation and numbers against the original.

### Unload the popup while idle

To release the renderer when the popup is hidden, set `idle_unload_ui_secs = 60` at the top level of `config.toml` and restart DittoRs. The native owner keeps listening for copies and shortcuts. The next wake rebuilds the UI and can take noticeably longer. [Compare memory and wake time](docs/benchmarks/v0.11.0.md#desktop-and-binary-sizes). Editor drafts, pins and queued pastes keep the UI alive.

The default value of `0` keeps the popup preloaded. You can also start `dittors --daemon` for one split-mode session. It uses a 60-second timeout if the configured value is zero.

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

Choose **Settings → Data → Migrate history** to import a CopyQ export, an offline EcoPaste or ClipboardX database, or a JSONL file. The [migration guide](docs/MIGRATION.md) lists supported versions and examples. Keep the original asset folders alongside the database.

Short text can live directly in SQLite. Larger payloads are deduplicated and stored in packs. For a complete profile, use a [backup](#privacy-and-recovery). Copying only `history.db` can leave images and other payloads behind.

For the portable build, start DittoRs once to initialize `data`, then run `.\dittors-cli.exe export-jsonl history.jsonl` in PowerShell from the extracted directory. Keep the JSONL and its `.assets` folder together. Both are unencrypted. The vault is excluded.

CopyQ, EcoPaste, ClipboardX and JSONL imports use the destination privacy rules. JSONL export uses the source rules. Ditto import preserves all history. Rapid writes can overwrite the clipboard before a reader sees it. Use [file import](docs/MIGRATION.md) for batches.

## Privacy and recovery

Open **Settings → Data → Lossless recompression** to see **History on disk**. It refreshes after import or recompression. `dittors-cli stats --disk` reports the byte count. It includes the database, journals, search index and stored clips, excluding the vault and backups.

Use **Settings → Data → Recompress history** or `dittors-cli recompress` to compare lossless encodings and recover gaps left by deleted clips. Already compressed images may shrink very little. You can still copy and paste, and stopping preserves completed batches. See [space requirements and results](docs/MIGRATION.md#recompressing-history).

[Privacy policy](PRIVACY.md)

**Ordinary history, screenshots and their backups are unencrypted.** The default policy skips detected credentials in live text. You can switch to `ephemeral` for temporary memory storage or initialize the vault and select `vault`. Detection can miss secrets. Existing clips and imports stay in ordinary history.

**Settings → Privacy** explains each detector. Use **Test saved rules** with a synthetic sample. Add a case-sensitive keyword, a Rust regular expression or a narrow exception. An exception allows the entire matching text. Keep system privacy markers on to protect password manager copies. Optional skip notifications name the category only. See the example for [Windows](docs/windows-config.example.toml), [Linux](docs/linux-config.example.toml) or [macOS](docs/macos-config.example.toml).

Edit limits directly in **Settings → Data**. Press Enter to save or click Undo. Count and age limits apply to ordinary history, including imports. Both default to unlimited. Pinned clips and clips marked Keep are exempt. Capture size limits apply to new copies. **Privacy** lets you ignore specific executables and, optionally, unknown sources. If a copy is missing, check `capture.log` in the profile directory. It records skip reasons without clipboard contents.

Settings can export a snapshot or restore a trusted archive into a new profile. Restoring restarts the app and retains the previous profile. Backups include configuration, a consistent database snapshot, referenced blobs and the encrypted vault if present. Keep your vault passphrase safe. A backup cannot recover it.

The CLI accepts a new archive name and restores only to a new or empty directory. You can run `doctor` while DittoRs is open. It checks storage and desktop services but skips shortcut registration for the running profile. Quit DittoRs to test the shortcuts independently.

```powershell
.\dittors-cli.exe backup .\history.tar
.\dittors-cli.exe --data-dir .\restored restore .\history.tar
.\dittors-cli.exe --data-dir .\restored doctor
```

For a suspected privacy issue, see [private reporting](SECURITY.md). The [performance guide](docs/PERFORMANCE.md) explains how to compare versions using synthetic data.

## Clipboard tools compared

Windows 11 x64, 26 December 2026. We ran all five applications in order in two fresh offline Windows Sandboxes. Each had 9,000 bilingual strings and 1,000 synthetic PNGs. File sizes matched across runs (MiB). Times show **first run / repeat** in ms.

| Product | Download | Extracted | 10k history | First start | Restart with 10k | Open history |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| DittoRs v0.11.0 | 6.89 | 14.77 | 4.40 | 211.64 / 187.90 | 30.31 / 29.81 | 19.31 / 21.37 |
| Ditto 3.25.113.0 | 4.88 | 12.95 | 4.43 | 109.40 / 95.40 | 33.91 / 15.77 | 119.95 / 104.01 |
| CopyQ v17.0.0 | 23.97 | 64.10 | 0.78 | 1923.80 / 1554.48 | 1130.40 / 960.01 | 153.06 / 136.10 |
| EcoPaste v2.3.0 | 14.10 | 26.37 | 4.76 | 1214.07 / 782.96 | 568.42 / 429.01 | 24.92 / 17.72 |
| ClipboardX v0.8.24 | 15.97 | 42.47 | 7.11 | 626.76 / 608.59 | 44.67 / 39.74 | 2.91 / 3.49 |

Startup ends at input idle. Open history measures a settled, populated app until its window becomes visible. CopyQ includes a CLI round trip. The others use hotkeys. In both v0.11.0 runs, history needed a second launch on an empty desktop. Since v0.11.1 the shortcut can open history even when Windows reports no foreground window. [Activation tests, process trees and raw results](docs/BENCHMARKS.md)

DittoRs used **48.85 / 48.75 MiB** of private memory at idle and **50.75 / 50.59 MiB** after searching and hiding. Median CLI queries took **0.385 / 0.426 ms** for `09999` and **0.198 / 0.186 ms** for `剪贴`. Each run used one warm-up and nine timed searches, excluding process startup and drawing.

In a separate Linux test on one million clips, all 33 results matched between v0.10.0 and v0.11.0. Counting every `ocr:编译` match fell from 72.702 ms to 1.748 ms. Fetching the first page of `中文` rose from 0.280 ms to 0.291 ms. [Version comparison and reproduction steps](docs/benchmarks/v0.11.0.md)

## Build on Linux

Install [rustup](https://rustup.rs/) and run the following at the repository root. The package names are for Debian and Ubuntu.

```sh
sudo apt install build-essential pkg-config libfontconfig1-dev libwayland-dev libxcb1-dev libxkbcommon-x11-dev
bash scripts/build-linux-release.sh
./target/release/dittors --show
```

Both binaries are in `target/release/`. See the [isolated Xvfb and Sway tests](docs/TESTING.md#isolated-linux-desktop-tests).

## Build on macOS

Use Xcode with the Metal toolchain and stable Rust. Native tests use a private pasteboard. For desktop checks, use a test account.

```sh
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo test --locked --workspace
cargo build --locked --release --workspace
./target/release/dittors --data-dir target/mac-profile --show
```

## Build on Windows

Install [Rust with rustup](https://rustup.rs/) and Visual Studio Build Tools with **Desktop development with C++**, MSVC x64 and the Windows 11 SDK. Open PowerShell at the repository root.

```powershell
cargo run --locked -p clip-app -- --data-dir .\target\dev-profile
cargo test --locked --workspace
cargo build --locked --release
```

Exit the test instance from the tray before running the next command. Both executables are in `target\release`. The [contributor guide](CONTRIBUTING.md) maps common changes to crates, tests and Windows tools.

[Architecture](docs/ARCHITECTURE.md) · [Testing](docs/TESTING.md) · [Changelog](CHANGELOG.md) · [GPL-3.0-only](LICENSE)
