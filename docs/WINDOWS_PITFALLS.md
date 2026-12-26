# Windows integration checks

Use a disposable profile and synthetic data as described in [Testing](TESTING.md). Keep these checks when changing the message pump, clipboard worker or popup.

## Windows 10 22H2 and Windows 11

Windows 10 22H2 (build 19045) is the compatibility target. The Windows 10 paths have source and simulated API checks. Hosted CI uses `windows-latest`. A physical Windows 10 session is still needed to verify graphics drivers, taskbar behavior and installed OCR packs.

- **Frames and themes.** [DWM corner and dark mode preferences](https://learn.microsoft.com/windows/win32/api/dwmapi/ne-dwmapi-dwmwindowattribute) are optional. A rejected corner preference must leave the popup and HUD usable with square corners. The app tries dark mode attribute 20, then legacy 19 only on an unsupported argument. GPUI reads the system foreground color through WinRT UISettings and defaults its appearance if that query fails. Switch system colors with both a fixed and an automatic app theme.
- **Taskbar.** Exercise `Shell_TrayWnd`, `Shell_SecondaryTrayWnd`, the Windows 10 overflow window `NotifyIconOverflowWindow` and the Windows 11 `TopLevelWindowForOverflowXamlIsland`. Verify that switching to an ordinary Explorer window clears the dismissal state.
- **Display and OCR.** Check PerMonitorV2 at 100%, 125% and 150% with the same logical popup size. Run `dittors-cli.exe doctor` and check `ocr_available`. Without an installed WinRT recognizer, copying and searching ordinary text must still work. Automatic OCR failures go to `ocr.log`.

## Capture

- **Burst identity.** Recopy A as plain text after B and check that A has no stale HTML. Match consecutive writes by source and normalized content, keeping the combined payload within the byte limit. Test the same image with two different captions.
- **Excel Online and browsers.** Copy several cells in rapid succession. Read each available change immediately. Retry an empty clipboard after the configured delay (40 ms by default). Check the sequence under the lock even when the browser has no visible owner. Verify ten distinct writes and a staged text/HTML update.
- **Clipboard contention.** Use the pump’s hidden window when opening the clipboard on the worker. If [format enumeration](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumclipboardformats) loses the open clipboard (error 1418), drop the RAII guard, reopen and recheck every privacy marker before fetching payloads. Try up to ten times with exponential delays. Reads start at 1 ms and cap at 16 ms. Writes start at 10 ms and cap at 200 ms. Brief contention should recover. Sustained contention must leave hotkeys and system messages responsive.
- **Privacy markers.** Enumerate before fetching content. Skip `ExcludeClipboardContentFromMonitorProcessing` and `Clipboard Viewer Ignore`. Reject `CanIncludeInClipboardHistory` when zero or unreadable. Test a marker placed after the text format.
- **Delayed rendering.** Request only approved formats, in priority order. Enforce the per-format and total budgets, each 25 MiB by default. Test a large private payload alongside a small text representation.
- **Self-writes.** Record the sequence under the lock and check again after closing. Windows can add formats on close. Only accept a new nonzero sequence if it stays stable across a check of the exact owner window. Use that value for both replay suppression and paste. Any later change must cancel automatic input.

## Paste and placement

- **Target changes.** Switch foreground applications between opening and confirming a paste. A stale target must never send input to the newly focused application. Test an elevated target separately. A copy-only outcome must leave the clipboard usable.
- **Registration failure.** Force a failed replacement of a per-clip hotkey. Check that the old action is restored, without a placeholder binding to item zero. Retrying an empty clipboard must be scoped to the same sequence.

- **Formats.** Plain-text mode keeps original image and file formats. Copy-only must never send a keystroke. Test Office private formats with the receiving application.
- **Focus and elevation.** Snapshot the target before showing the popup. Write, hide, restore focus, then wait up to 400 ms for modifier release. A stale target, changed focus or elevated destination must prevent automatic input. Check manual paste after a successful write and verify per-app rules in a terminal and Remote Desktop.
- **Visibility.** A left click on the tray icon toggles the popup once, including when the mouse press already dismissed it. Open the notification overflow area and click the icon after one second. Switching to another app ends this grace period. A right click offers Settings, Check for updates and Open logs folder. Pause and resume capture to verify both icons. Switch apps from Settings, the editor, vault, forms, context menu and file pickers. These should stay visible. Check Keep Open and the hide-on-blur preference independently.
- **Hotkeys.** Use `RegisterHotKey`. Windows 11 24H2 may reserve Win+V. Verify conflict feedback, tray access and rollback of failed shortcut changes. Never intercept global keyboard input.
- **Mixed DPI.** Use PerMonitorV2 and physical pixels. Clamp to the selected monitor’s `rcWork`, including on negative coordinates, portrait displays and top or left taskbars. Test all four anchors with preview open and closed. Check mouse placement when the caret is unavailable.

- **Frame.** Check `WM_NCHITTEST` on all eight boundaries at 100%, 125% and 150%. Inspect the DWM outline against both light and dark backdrops. Check the scrollbar and the first and last toolbar buttons near the edges.

## Lifecycle

- **Installer shutdown.** Exercise Restart Manager with the popup hidden and visible. Shutdown must release the application and the profile lock. Check that uninstall removes login startup and shortcuts while preserving history. Run this in [Windows Sandbox](TESTING.md#installer-upgrades).

Race two launches against the same data directory and try a directory junction. The second launcher must wake the owner without registering or unpausing. The message-only listener receives clipboard events. A hidden top-level window receives broadcasts. Restart Explorer, resume from sleep and unlock the session. `TaskbarCreated` should restore the tray icon. Wake and session events should reattach the listener without accumulating registrations. Exit and verify that a new instance can claim both hotkeys.

Measure the first and subsequent opens separately. Check that startup leaves the foreground application focused. Window visibility alone does not establish when the first frame was presented.
