# Windows integration checks

- During logon or desktop activation, a missing foreground window must still allow the history shortcut to open the popup. Keep the target detached and suppress automatic paste until a valid target is available.
- A `clipboard_sequence_bursts` increment means a jump of at least 32 sequence numbers. It is a diagnostic signal only. For bulk data, use [file import](MIGRATION.md).
- **Screenshot owners.** Close the publisher's temporary window before the worker reads its image. Only reuse the process handle for the same sequence and listener generation. Repeat with a different app between notifications, pause/resume and a blocked publisher. Check a delayed DIB-to-PNG write without carrying forward unrelated titles or HTML.

Use a disposable profile and synthetic data as described in [Testing](TESTING.md). Keep these checks when changing the message pump, clipboard worker or popup.

## Windows 10 22H2 and Windows 11

Windows 10 22H2 (build 19045) is the compatibility target. The Windows 10 paths have source and simulated API checks. Hosted CI uses `windows-latest`. A physical Windows 10 session is still needed to verify graphics drivers, taskbar behavior and installed OCR packs.

- **Frames and themes.** [DWM corner and dark mode preferences](https://learn.microsoft.com/windows/win32/api/dwmapi/ne-dwmapi-dwmwindowattribute) are optional. A rejected corner preference must leave the popup and HUD usable with square corners. The app tries dark mode attribute 20, then legacy 19 only on an unsupported argument. GPUI reads the system foreground color through WinRT UISettings and defaults its appearance if that query fails. Switch system colors with both a fixed and an automatic app theme.
- **Taskbar.** Exercise `Shell_TrayWnd`, `Shell_SecondaryTrayWnd`, the Windows 10 overflow window `NotifyIconOverflowWindow` and the Windows 11 `TopLevelWindowForOverflowXamlIsland`. Verify that switching to an ordinary Explorer window clears the dismissal state.
- **Display and OCR.** Check PerMonitorV2 at 100%, 125% and 150% with the same logical popup size. Run `dittors-cli.exe doctor` and check `ocr_available`. Without an installed WinRT recognizer, copying and searching ordinary text must still work. Automatic OCR failures go to `ocr.log`.

## Capture

- **Burst identity.** Recopy A as plain text after B and check that A has no stale HTML. Match consecutive writes by source and normalized content, keeping the combined payload within the byte limit. Test the same image with two different captions.
- **Excel Online and browsers.** Copy several cells in rapid succession. Read each available change immediately. Retry an empty clipboard after the configured delay (40 ms by default) only if the sequence is unchanged. Check the sequence under the lock even when the browser has no visible owner. Repeat with `ignore_unknown_source` enabled and disabled. Verify ten distinct writes and a staged text/HTML update.
- **Clipboard contention.** Use the pump’s hidden window when opening the clipboard on the worker. If [format enumeration](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumclipboardformats) loses the open clipboard (error 1418), drop the RAII guard, reopen and recheck every privacy marker before fetching payloads. Try up to ten times with exponential delays. Reads start at 1 ms and cap at 16 ms. Writes start at 10 ms and cap at 200 ms. Brief contention should recover. Sustained contention must leave hotkeys and system messages responsive.
- **Privacy markers.** Enumerate before fetching content. Skip `ExcludeClipboardContentFromMonitorProcessing` and `Clipboard Viewer Ignore`. Reject `CanIncludeInClipboardHistory` when zero or unreadable. With `privacy.system_markers = true` (the default), test a marker placed after the text format and a matching text exception. The marker must still win. Private replay must set the markers before writing any content.
- **Delayed rendering.** Request only approved formats, in priority order. Enforce the per-format and total budgets, each 25 MiB by default. Test a large private payload alongside a small text representation.
- **Self-writes.** Record the sequence under the lock and check again after closing. Windows can add formats on close. Only accept a new nonzero sequence if it stays stable across a check of the exact owner window. Use that value for both replay suppression and paste. Any later change must cancel automatic input.

## Paste and placement

- **Formats.** Plain-text mode keeps original image and file formats. Copy-only must never send a keystroke. Test Office private formats with the receiving application.
- **Focus and elevation.** Snapshot the target before showing the popup. Write, hide, restore focus, then wait up to 400 ms for modifier release. A stale target, changed focus or elevated destination must prevent automatic input. Switch targets during the paste delay and verify neither receives input. Check manual paste after a successful write and verify per-app rules in a terminal and Remote Desktop.
- **Visibility.** A left click on the tray icon toggles the popup once, including when the mouse press already dismissed it. Try a click after one second and again in a new overflow session after three seconds. Both should leave the popup hidden. The Shell grace period ends on a switch to an ordinary application or after ten seconds. Check **Settings**, **Check for updates** and **Open Logs Folder** in the context menu. Pause and resume capture to verify both icons. Switch apps from Settings, the editor, vault, forms, context menu and file pickers. These should stay visible. Check **Keep window open** (Ctrl+Shift+K) and `hide_on_blur` independently.
- **Hotkeys.** Use `RegisterHotKey`. Windows 11 24H2 may reserve Win+V. Force a failed replacement for global and per-clip hotkeys. Verify conflict feedback, tray access and that the previous key still triggers its original action. Never intercept global keyboard input.
- **Mixed DPI.** Use PerMonitorV2 and physical pixels. Clamp to the selected monitor’s `rcWork`, including on negative coordinates, portrait displays and top or left taskbars. Test all four anchors with preview open and closed. Check mouse placement when the caret is unavailable.
- **Frame.** Check `WM_NCHITTEST` on all eight boundaries at 100%, 125% and 150%. Inspect the DWM outline against both light and dark backdrops. Check the scrollbar and the first and last toolbar buttons near the edges.

## Lifecycle

- **Installer shutdown.** Exercise Restart Manager with the popup hidden and visible. Shutdown must release the application and the profile lock. Verify that uninstall removes the installed shortcuts and its own startup command. Check that a different startup command and the test history survive. Run this in [Windows Sandbox](TESTING.md#installer-upgrades).

- **Instance ownership.** Race two launches against the same data directory and try a directory junction. The second launcher must wake the owner without registering or unpausing. Repeat with `--daemon` and the UI worker unloaded.
- **Lock and suspend.** Run `cargo test -p clip-win32 instance_wake` on Windows. A lock must invalidate capture once, even if the notification repeats. After unlocking or resuming, launch the same profile again and check that history opens and the pause state is unchanged. The outer pump must consume forwarded notifications even when no repair is needed. Dispatching them back to the window procedure queues them again and starves the wake event.
- **Recovery.** The message-only listener receives clipboard events. A hidden top-level window receives broadcasts. Restart Explorer, resume from sleep and unlock the session. `TaskbarCreated` should restore the tray icon. Wake and session events should reattach the listener without accumulating registrations. Exit and verify that a new instance can claim the configured hotkeys.

Measure the first and subsequent opens separately. Check that startup leaves the foreground application focused. Window visibility alone does not establish when the first frame was presented.
