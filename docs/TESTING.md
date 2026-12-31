# Testing DittoRs

Start with the [automated checks](../CONTRIBUTING.md#before-submitting). Normal workspace tests use generated data. Use a separate profile on an unlocked desktop for interactive checks. Close other instances that might hold the same shortcut.

For changes to public documentation, run the repository link and package checks from the project root. To check an extracted release, add `--tag v0.11.10 --package DIR` to the first command. Point each `--package` at the directory containing both READMEs.

```sh
python3 scripts/check_docs.py
python3 -m unittest discover -s scripts
```

## Isolated Linux desktop tests

Build on Linux with the workspace Rust toolchain, a C/C++ toolchain, pkg-config,
Fontconfig, Wayland, XCB and xkbcommon-x11 development libraries. For the X11
test install Xvfb, Openbox, xauth, xdotool, xwininfo, xprop, xev, xclip, Python 3,
dbus-run-session and a Vulkan driver. The script selects Mesa Lavapipe when installed.

```sh
cargo build --locked -p clip-app -p clip-cli
bash scripts/Test-Linux.sh
```

[Test-Linux.sh](../scripts/Test-Linux.sh) starts a private X server and session
bus with temporary XDG directories. It runs the opt-in selection, privacy, INCR,
hotkey, focus, paste and tray tests serially. It then starts the GUI, checks
`doctor`, toggles the same window via a relative symlink and searches for
synthetic Chinese text copied with xclip. It opens the popup via its default
hotkey and checks the receiving X client for focus, Ctrl+V and the original bytes.
It then starts Openbox, pins a synthetic PNG and verifies the window coordinates
as the pointer crosses the original bounds, reverses and moves after button release.
A separate server without XTest verifies the copy-only fallback. Pass `target/release` to check a
release build. Do not run these clipboard tests on a personal display.

Run `python3 scripts/check-ocr.py target/release/dittors-cli` with the matching release binary. On Windows use the path to `dittors-cli.exe`. It must read a generated HELLO image without language packs or a history profile. `DITTORS_TEST_OCR=1 bash scripts/Test-Linux.sh target/release` additionally requires one `ocr:HELLO` match from a synthetic PNG on the isolated X11 clipboard.

With a disposable profile, open **Privacy → Text recognition**, try **Download & use** and cancel. Check that the previous model remains active. Repeat to completion, disconnect the network and check a new capture and a manual retry. **Use built-in** should work offline. Use `dittors-cli ocr --model /absolute/path/to/model.onnx sample.png` to try a [compatible local recognizer](ARCHITECTURE.md#local-ocr-models) without saving a preference. Check a missing or mismatched dictionary and a truncated model.

For the optional Tesseract path, install Tesseract and set `DITTORS_TEST_OCR_MODEL` to an absolute trusted `eng.traineddata` path. The standalone test copies it to a temporary directory, recognizes a synthetic word and checks missing and corrupted copies.

```sh
cargo test --locked -p clip-platform --lib -- --ignored --exact ocr::local::tests::custom_model_reads_synthetic_text
```

For an independent Wayland check, install Sway with data-control support and wl-clipboard, then
run `bash scripts/Test-Linux.sh --wayland` as a non-root user. The script creates
a disposable headless compositor with Xwayland disabled and checks multiformat
transfer, secret exclusion and suppression of self-writes. It checks the protocol
in `doctor` and sends a sample from `wl-copy` to the metadata-only CLI listener.
Pass `--wayland target/release` for release binaries. No desktop key
bindings or system services are installed.

## Optional desktop process and search checks

On a disposable Windows desktop or a Linux host with Xvfb, test the owner and UI worker lifecycle. The probe uses a temporary profile, disables capture and starts only its own test processes. It wakes, hides and unloads the renderer, checks recovery after a worker exits and verifies that shutdown leaves no orphan. Never run it against your normal data directory.

```sh
# Linux
bash scripts/build-linux-release.sh
DITTORS_TEST_BINARY="$PWD/target/release/dittors" DITTORS_TEST_DAEMON=1 cargo test --locked -p clip-app --test daemon_mode -- --ignored --nocapture
python3 scripts/check-footprint.py linux target/release
```

```powershell
# Windows x64
cargo build --locked --release --workspace
$env:DITTORS_TEST_DAEMON = '1'
$env:DITTORS_TEST_BINARY = (Resolve-Path target/release/dittors.exe).Path
try { cargo test --locked -p clip-app --test daemon_mode -- --ignored --nocapture }
finally { Remove-Item Env:DITTORS_TEST_DAEMON, Env:DITTORS_TEST_BINARY }
python scripts/check-footprint.py windows target/release
```

Run the [release comparisons](benchmarks/v0.11.0.md#reproduce) to check result parity, import timings and restoration from the previous release. Keep the executable used to create an archive alongside that archive when investigating compatibility.

For local search checks on Linux, build the release binaries above. Use a fresh synthetic database and close the writer before opening any probes.

```sh
(
    set -e
    history=$(mktemp -d)
    target/release/dittors-cli --data-dir "$history" bench --count 100000
    export DITTORS_SEARCH_BENCH_DB="$history/history.db"
    cargo test --locked --release -p clip-store --test search_scale -- --ignored --nocapture
    cargo test --locked --release -p clip-app --bin dittors staged_delivery_latency -- --ignored --nocapture
    DITTORS_RELEASE_CLI="$PWD/target/release/dittors-cli" cargo test --locked -p clip-cli --test cold_short -- --ignored --nocapture
    printf 'Synthetic profile: %s\n' "$history"
)
```

`search_scale` checks counts and deep pages against an independent SQL query on a private copy. `staged_delivery_latency` measures delivery to the receiver, before drawing or presentation. `cold_short` starts separate CLI processes. Keep these numbers separate from the [desktop comparison](BENCHMARKS.md).

## Linux packages

Use Debian or Ubuntu on x86_64 with Python 3.11+, `dpkg-dev`, `binutils` and `desktop-file-utils`. Start from the [Linux build instructions](../README.md#build-on-linux), then run the package tests and inspect the actual binaries and archives.

```sh
python3 -m unittest discover -s scripts
python3 scripts/package_linux.py --tag v0.11.10 --bin-dir target/release --out target/dist
desktop-file-validate assets/dittors.desktop
for file in target/release/dittors target/release/dittors-cli; do
    ldd "$file"
    readelf --version-info "$file" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1
done
dpkg-deb --info target/dist/dittors_0.11.10_amd64.deb
dpkg-deb --contents target/dist/dittors_0.11.10_amd64.deb
tar -tzvf target/dist/dittors-v0.11.10-x86_64-unknown-linux-gnu.tar.gz
```

The highest required GLIBC symbol can differ between local and release builds. Check for unresolved libraries in `ldd`. The archive should contain one writable `DittoRs/` tree with executable binaries and `portable.flag`. The system package uses `/usr/bin` and must not include a portable flag. Install, run `dittors-cli doctor` and purge only on a disposable runner. The [release workflow](../.github/workflows/release.yml) performs this check before publishing.

## macOS packages

On an Apple Silicon or Intel Mac, install Xcode with the Metal toolchain and Python 3.11 or newer. Use a separate output directory for disk images.

```sh
export MACOSX_DEPLOYMENT_TARGET=13.0
case "$(uname -m)" in
  arm64) cross=x86_64-apple-darwin ;;
  x86_64) cross=aarch64-apple-darwin ;;
esac
rustup target add "$cross"
cargo test --locked --workspace
cargo build --locked --release --workspace
cargo build --locked --release --workspace --target "$cross"
python3 scripts/package_macos.py --tag v0.11.10 --dist target/mac-dist
python3 scripts/update_homebrew.py --dist target/mac-dist --candidate --output target/tap/Casks/dittors.rb
ruby -c target/tap/Casks/dittors.rb
brew style target/tap/Casks/dittors.rb
```

The [macOS job](../.github/workflows/macos-package.yml) renders the icon, signs the CLI and app ad hoc, mounts each compressed image read-only and verifies the app, CLI, plist, icon, architecture and Applications shortcut. It runs the mounted host CLI’s `doctor` against a temporary profile. The job summary identifies the native and cross-compiled targets. Pull requests start on Intel and pushes on Apple Silicon. A rerun can use the other runner pool.

For a keyboard check, copy the app to Applications on a test account. Launch it from Finder and verify that it starts in the menu bar without a Dock icon. With another app active, press Control + backtick and type immediately. The search box should receive the first character. Press Escape to return focus. Repeat from the menu bar on a second display. The agent bundle uses GPUI’s accessory activation policy, and the popup becomes the key window on show. Check manual paste before granting Accessibility and automatic paste afterwards.

## Installer upgrades

`python -m unittest discover -s scripts` checks the WiX upgrade identity, portable ZIP, Scoop manifest and checksums without installing anything. With WiX and PowerShell 7 it also generates WinGet manifests from a test MSI.

The [quick setup test](../scripts/Test-FastSetup.ps1) runs in a clean Windows Sandbox or on a disposable hosted runner. Start with no DittoRs installation or profile. It times a local silent install with desktop and startup enabled, a repeat install with no task flags and an uninstall. Verify a single app entry, both executables, shortcuts, startup arguments and the hashes of the retained synthetic profile. Test MSI and EXE in both orders. The second installer must refuse to overwrite the first.

For a timing comparison, use the same x64 binaries and account, copy both installers to the guest's local disk and time process launch through exit. Compare `/qn /norestart DESKTOPSHORTCUT=1 AUTOSTART=1` on MSI with `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /TASKS="desktopicon,autostart"` on EXE. Record policy checks in the verbose MSI log. Measure interactive time to the options page and from clicking Install separately. Do not count a partial download or an open wizard as a completed install.

The Scoop job on Windows installs the bucket's published ZIP over an existing persistent configuration. It checks that the CLI shim can read history stored under `persist\dittors\data` without a profile override.

On a disposable Windows runner, [CI](../.github/workflows/ci.yml) verifies the original v0.2.0 compatibility fixture against its pinned SHA-256, installs it and seeds a test profile. The [upgrade test](../scripts/Test-MsiUpgrade.ps1) installs the current binaries, checks for a single replacement entry in Installed Apps and verifies the original files and default history. It then uninstalls the app and checks that the profile remains.

The [rollback probe](../scripts/Test-MsiRollback.ps1) changes a disposable copy of the candidate MSI. It injects an error after the old product has been removed, requires the failure marker and exit code 1603, then verifies the original product code and hashes of all installed files. The test uses the unchanged candidate for the subsequent upgrade. The test also checks that the compiled MSI chooses the update route before running it.

To test rollback-file errors, use a standard user on a second NTFS volume inside a disposable Windows VM. Install v0.11.4 with a desktop shortcut and login startup, populate a synthetic profile, then open the new MSI and choose **Update**. Verify a single product, both EXE versions, shortcuts, startup and clip count. Keep the installer log. A 1926 entry during rollback-file cleanup can coexist with a successful install. Confirm the wizard finishes without prompting for each file. An administrator-only test may miss this case.

With the same test account, exit DittoRs and move the installed test CLI out of its directory. Open the same MSI, select **Repair** and check that the wizard exits with code 0 without asking for per-file acknowledgements or a final click. Verify the restored CLI against its original SHA-256 and confirm the clip count, shortcuts and login startup are unchanged. Test the optional launch checkbox separately on a clean installation.

The test MSI uses the workspace version. Packaging checks that version against the app's Windows file version and writes the test package to the runner's temporary directory.

For the interactive wizard, use PowerShell 7 on a Windows host with the Windows Sandbox CLI. Use the previous release as the upgrade source and the current build as the candidate and run the [isolated test](../scripts/Test-MsiSandbox.ps1) with a fresh report path.

```powershell
pwsh -NoProfile -File scripts/Test-MsiSandbox.ps1 -Previous .\DittoRs-0.11.4-windows-x64.msi -Candidate .\target\dist\DittoRs-0.11.10-windows-x64.msi -Portable .\target\dist\dittors-v0.11.10-x86_64-pc-windows-msvc.zip -Report .\target\msi-report
```

Check the log for a live upgrade, a custom path containing spaces, repair while running, desktop and Start menu shortcuts, login startup and a clean uninstall. Compare the synthetic profile after each removal. The optional `-Portable` check extracts a clean ZIP, renames the portable marker and checks that the CLI sees all 12 clips after uninstall. Compare the wizard and silent installation timers with [the policy check in the MSI log](SIGNING.md#offline-windows-installation). Never use your everyday account for installer tests.

## Optional paste test

**This test replaces the Windows clipboard with synthetic JSON.** Save anything you need and close Notepad. Use PowerShell 7 and Python 3.11 or newer from the repository root.

```powershell
cargo build --locked --release
pwsh -NoProfile -STA -File .\scripts\Test-QuickPaste.ps1 -WithPaste
```

The script starts a private test profile and checks the pasted text and restored focus in WinForms and Notepad. If needed, click inside the new blank test window within 20 seconds. Leave the keyboard and clipboard alone until the check finishes. Close any remaining synthetic tab without saving.

The WinForms target runs in PowerShell. Its default `pwsh.exe` rule uses Shift+Insert, so `winforms_ctrl_v=False winforms_shift_insert=True` is expected. Require exact text, restored focus and test clipboard ownership for both targets. The script sends a hotkey message directly to the test listener. Verify the physical shortcut separately. Look in `target\verification\quick-paste-<id>\run.log` for the result. Review logs and captured notices for personal details before sharing.

## Browser capture and demo recording

Use an unlocked Windows desktop. Exit DittoRs first. The Edge check, the instance test and the demo **replace the clipboard**. They use disposable profiles. Leave the test windows focused. The browser check uses a local page and Python to verify ten ordered copies, exclusion of a privacy-marked entry and merging of bitmap/PNG and text/HTML writes. If a copy is missing, check the data directory for `capture.log` before sharing diagnostics. It records reason codes without clipboard text.

```powershell
cargo build --locked --release --workspace
cargo build --locked -p clip-store --example screenshot
pwsh -NoProfile -STA -File .\scripts\Test-BrowserCapture.ps1 -WithClipboard
pwsh -NoProfile -STA -File .\scripts\Test-SingleInstance.ps1 -WithClipboard
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1 -NarrowData
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1 -Compact -IncludePanels -CheckDrag
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1 -IncludePanels -CheckDrag -CheckCorners
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1 -RecordDemo -WithPaste -DemoLanguage en
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1 -RecordDemo -WithPaste -DemoLanguage zh-CN
```

The instance test races two launches, wakes a paused owner through a mixed-case relative path and a junction, and checks that a different profile can run concurrently. On a 150% display the narrow capture checks a 780 × 540 physical frame (520 × 360 logical). Review all four Data captures for fully visible Undo and Save buttons above the footer. Drag all four edges and corners on history, settings, the text editor and vault. Verify the opposite edge stays put and the saved size survives reopening.

Both recording commands need FFmpeg on PATH. If Windows prevents activation, click inside the new blank test field when prompted. Review the seven sample frames and the looping GIF in the printed output directory. The recorder captures only the test popup and its temporary paste target. The still-image command leaves the clipboard alone.

## Start with synthetic history

From the folder containing the two Windows binaries, run these commands in PowerShell. For CLI-only tests, omit the last command.

```powershell
$sample = Join-Path $env:TEMP ("DittoRs-" + [guid]::NewGuid())
$profileDir = Join-Path $sample 'history'
$cli = (Resolve-Path .\dittors-cli.exe).Path
& $cli --data-dir $profileDir bench --count 10000
& $cli --data-dir $profileDir search '中文' --limit 10000 --count-only
& $cli --data-dir $profileDir doctor
.\dittors.exe --data-dir $profileDir
```

The benchmark appends data. A fresh run produces 2,500 matches for `中文`. Expect FTS5 for `剪贴板`. The short query reports LIKE even when the [short-term index](ARCHITECTURE.md#storage-and-search) serves it. Run `doctor` before launching the app so its registration probes do not conflict with the running instance. Check the WAL, references, blob integrity and installed OCR languages. Redact paths from CLI output before sharing it.

## Test a Ditto import

For a repeatable comparison of two versions, see [performance measurements](PERFORMANCE.md). Keep the same source path when testing resume.

To create a small offline database, run this in a new directory with Python 3. It uses exclusive file creation to protect existing data.

```python
import sqlite3
from pathlib import Path

path = Path("Ditto.db")
path.touch(exist_ok=False)
db = sqlite3.connect(path)
db.executescript("""
CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, bIsGroup INTEGER,
                  lParentID INTEGER, QuickPasteText TEXT);
CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
                  strClipBoardFormat TEXT, ooData BLOB);
INSERT INTO Main VALUES(1, 'Parent', 1, -1, NULL), (2, 'Child', 1, 1, NULL);
""")
for i in range(501):
    text = f"合成记录 {i:03}"
    db.execute("INSERT INTO Main VALUES(?,?,0,2,?)", (i+3, text, f"sample{i}"))
    db.execute("INSERT INTO Data VALUES(?,?,'CF_UNICODETEXT',?)",
               (i+1, i+3, (text + "\0").encode("utf-16le")))
db.commit()
db.close()
```

Record the source hash with `Get-FileHash .\Ditto.db`. Use Ctrl+O to import it. Expect two groups, 501 clips across two batches and no skipped clips. Search `合成` while the window remains responsive. Import the same file again, check that all 501 clips were recognized as existing and verify the original hash.

## Measure a migration

Use the synthetic snapshot above or another trusted offline test snapshot. Run from the folder containing the CLI and the sample `Ditto.db`. Record its size and modification time before and after the run. Choose an empty local destination with enough space for the imported history. Treat that directory as sensitive and keep it out of version control.

```powershell
$sample = Join-Path $env:TEMP ("DittoRs-" + [guid]::NewGuid())
$cli = (Resolve-Path .\dittors-cli.exe).Path
$snapshot = (Get-Item .\Ditto.db).FullName
$before = (Get-FileHash -LiteralPath $snapshot).Hash
$dest = Join-Path $sample 'migration'
Get-Item $snapshot | Select-Object Length, LastWriteTimeUtc
& $cli import-ditto $snapshot --out $dest
if ($LASTEXITCODE) { throw "Import failed" }
& $cli --data-dir $dest doctor
foreach ($term in '剪贴板', '中文', 'type:img') {
    $times = 1..33 | ForEach-Object {
        $line = @(& $cli --data-dir $dest search $term --limit 20)[0]
        if ($LASTEXITCODE -or $line -notmatch 'elapsed_ms=([0-9.]+)') { throw 'Search failed' }
        [double]$Matches[1]
    }
    $sorted = $times[2..32] | Sort-Object
    [pscustomobject]@{ Query = $term; MedianMs = $sorted[15]; P95Ms = $sorted[29] }
}
& $cli import-ditto $snapshot --out $dest
if ($LASTEXITCODE) { throw "Import failed" }
Get-Item $snapshot | Select-Object Length, LastWriteTimeUtc
if ((Get-FileHash -LiteralPath $snapshot).Hash -ne $before) { throw "Source changed" }
```

The loop drops two warm-ups and reports the median and nearest-rank p95 of 31 ordered searches. The CLI starts timing after opening the store. It includes parsing and fetching up to 20 results, excluding process launch and preview output. `--count-only` skips sorting and preview decoding but still honors `--offset` and `--limit` (default 20).

Save the first run's aggregate counts and timings. For a complete, unchanged input, the second run should report existing clips. Import `total_saved` uses `1 - stored_bytes / raw_bytes` when the denominator is positive. `compression_saved` measures unique blobs only, using `1 - (stored_bytes - inline_utf8_bytes) / (unique_bytes - inline_utf16_bytes)`. It reports zero if no new blobs were encoded. UTF-8 can use more bytes than UTF-16 for Chinese even though both refer to the same shared list summary. The profile-wide `stats` counts each external object once and includes each inline clip's original and stored text sizes. Neither number measures directory size. For disk usage count the database, journals, indexes and payload files after closing the profile. Keep private clips, paths and database files out of reports.

## Desktop checks

| Area | Exercise and expected outcome |
| --- | --- |
| First launch | In a disposable Windows account with no installed Ditto profile, put the synthetic database beside the portable executable. Start with an empty profile. Check the hidden startup, then open history and confirm the detected path. Import and verify the two batch counts, byte totals and unchanged source hash. |
| Search and display | Try `合成 type:text group:Child pin:false`. Remove one chip at a time. Check the empty result and clear action with an unknown keyword. Repeat in both themes at 125% and 200% scaling. |
| Pin visibility | Pin two clips, copy a third and hide pinned clips. Reopen Quick Paste and verify that the first numbered shortcut targets the new clip. Check `pin:true` and `pin:false` inside a group, clear the search, restart and verify that pins remain hidden. Show all clips and check the original pin order. |
| Filters | Try `note:待复核 alias:bench` in synthetic history. Toggle **Show pinned only** with Ctrl+Shift+P and verify the other terms survive. Protect one clip with Ctrl+D and search `keep:true`. Check that Alt+Q still searches for an exact alias. |
| Settings and focus | Press Ctrl+, and switch tabs with the arrow keys. Change the Windows theme while following system appearance. Try a busy shortcut and check that the draft and previous binding survive. Cancel each file picker and close the vault with Esc. Typing should return to the intended field. |
| Panel changes | Hover over each toolbar icon until its tip appears. Click to open Settings, the queue and the vault in turn. Check that the old tip disappears, then press Esc. Right-click a result and check that its menu highlight spans the row and shortcuts line up on the right. |
| Scrolling | With a long history and F3 preview open, rest the pointer on a result. Move with the arrow keys, then scroll in both directions. Check that the pointer does not change selection while stationary. A wheel reversal should stop the previous motion. Spin the wheel across several pages, reverse direction and stop. The list should stop immediately and load only the resting viewport’s thumbnails. Check pixel scrolling on a touchpad. Turn off Windows animation effects, reopen history and repeat. |
| Input and selection | Compose Chinese text with an IME. Confirm that Enter commits marked text without pasting. Type another query while a page loads, then navigate and paste in a blank test window. Only an item from the final query may arrive. |
| Groups | Use Ctrl+G, Ctrl+F7 and Shift+F2 to navigate, create and rename. Ctrl+Shift+M must reject a move into a descendant. Ctrl+M moves clips. Deleting a group with Ctrl+Delete should move its contents up one level. |
| Pinning | Pin two clips with Ctrl+T. Ctrl+Shift+↑ or ↓ changes their order only in that group. Toggle retention with Ctrl+D and confirm it survives a restart. |
| Selections | Ctrl+click rows 3, 1 and 2. Enter pastes in that order. Ctrl+Shift+Enter reverses it. Change `separator` and repeat. Shift+select more than 96 rows to span pages. |
| Concurrent updates | While a range is selected, append a synthetic record to the same test profile with the CLI. Press Shift+Page Down or Ctrl+Shift+End. A stale range must be cancelled and the results refreshed before another paste or enqueue. Check Ctrl+Home and Ctrl+End after the refresh. |
| Plain text | With default plain text enabled, paste a rich clip using Enter, Shift+Enter, an item hotkey and the queue. Verify that Alt+Enter still pastes all original formats and Ctrl+Enter only writes the clipboard. |
| Transforms | Ctrl+Shift+V opens the transform menu. Try trimming, joining lines, changing case, URL round trips, JSON and Markdown. Malformed JSON should report an error and leave the clipboard intact. |
| Aliases and hotkeys | Set an alias using F4, find it with Alt+Q and test a duplicate. Bind an unused key with F6, then attempt a conflict. The old binding should still work. |
| Preview and pins | Use F3 with a color such as `#16a34a`, code, JSON and an image. Use Ctrl+0 for actual pixels and Ctrl+wheel to zoom. Switch rows quickly during decoding. Ctrl+I floats the image. Drag it, scroll to zoom and Ctrl+scroll to adjust opacity. Right-click copies the image, O copies OCR text. Close with Esc or double-click. Repeat with the same image and check that dedicated GPU memory and private bytes settle after closing. |
| Resume and float | Enable session resume. Close the fixed preview, click an image, verify that focus stays in search, hide, then reopen after inserting a new row. Check selected identity and scroll offset. Locking the session must discard the bookmark. |
| Resize | At 150% DPI start at 336 logical pixels, drag the left edge quickly to the left and release. The right edge must stay fixed and reopening must restore the final width. |
| Single-column preview | Turn off the fixed pane. Hover over a short note, JSON, a color, a portrait and a landscape in turn. Check the card follows the row without covering history or switching sides. Cross into the card to scroll a long note or zoom an image. With search empty, press Space and check the selected row and paste target stay unchanged. Repeat at both screen edges and on a secondary monitor. |
| Desktop capsule | Enable hiding on focus loss and the separate capsule switch. Switch apps, click the capsule and paste into the new target. Check × dismisses it and Escape on the main window leaves no capsule. |
| History on disk | Compare Data with `stats --disk` on a quiet synthetic profile. Reopen Data after import. Stop and restart recompression and verify the figure refreshes. |
| Online recompression | Use a temporary profile with shared objects. Keep pasting and capturing during the scan, stop partway through, rerun and check hashes with doctor. Compare payload bytes and verify that a second run does not inflate any object. |
| Drag and drop | Use a disposable Windows target that only accepts file drops. Drag a synthetic screenshot from its row and from the floating preview with a different row selected. Read the dropped PNG a second later and compare pixels. Cancel one Windows drag with Esc. Drag text twice into another app and verify that the clipboard sequence stays unchanged. Set `hide_on_blur = false` temporarily and drag two files from Explorer into history. Verify `file:` search and restore the setting. |
| OCR | Capture a unique phrase in a supported language. Search it normally and with `ocr:`. Time from copying to the first matching result. Disable `ocr_enabled`, capture a new phrase and use Ctrl+R. Try small text, dark backgrounds and white text on transparency. Scroll inside a long OCR result and at both ends without moving the surrounding preview. Without a language pack, verify that the image remains usable. |
| Queue | Select clips C, A, E, B, D, then press Ctrl+Q. Open Ctrl+Shift+Q, reorder with Ctrl+↑ or ↓ and restore the order. In a blank editor press Ctrl+Shift+G five times. Check `CAEBD`, progress and retained focus. Delete in the queue clears it. |
| First use | Open a new empty profile, skip the introductory card and reopen. Check that an existing profile never shows the card. Pause and resume from the tray and check the icon both times. |
| Privacy rules | Try a synthetic keyword, an invalid expression, a zero-width exception and a matching exception. Compare the tester with a real synthetic copy. The skip notice must show only the category. Check that the tester input is absent from history, logs and configuration. |
| Updates | Keep automatic checks off and verify idle operation needs no network. Check manually from About and the tray. Test offline feedback, opt-in and the daily limit. In Sandbox check that a tampered MSI, a mismatched Quick setup EXE or a cancelled handoff cannot start installation. Upgrade a running installation with a custom path and check the shortcut, startup setting, retained data and relaunch. In the copied diagnostics, check for paths, personal names and clipboard content. |
| Private text | Use invented data such as `pwd=synthetic-demo;` and vary the suffix. Check `skip`, then `ephemeral` with a five-second TTL. Initialize the vault with Ctrl+Shift+L, enable `vault` and repeat while locked. Check wrong passwords, manual lock, idle timeout and restart. No test secret should appear in ordinary search. |
| Settings | Switch between light, dark and system themes, then set a custom accent. Invalid configuration should leave the last valid theme in place. In a disposable Windows account, enable then disable sign-in startup, checking that only the DittoRs entry changes. |

For privacy markers and sample formats, run [the sample script](../scripts/Send-ClipboardSamples.ps1) in Windows PowerShell with `-STA` while `dittors-cli.exe watch-stdout` runs in another terminal. Follow the [Windows checks](WINDOWS_PITFALLS.md) for focus, DPI, sleep and Explorer recovery.

## Bilingual screenshots

Run the following on an unlocked Windows desktop with PowerShell 7. Keep the pointer outside the popup. The script creates a capture-disabled synthetic profile, targets only its own window, prints the output directory and removes the temporary profile. The default run produces four PNGs. Add `-IncludePanels` to include F2 and the six settings tabs. At 150% scale add `-CheckCorners -CheckDrag` to capture each composited corner over light and dark backdrops and check native hit tests. Magnify pixels without interpolation. Compare against the [reference crops](../assets/screenshots/corners-150.png). Review the pinned JSON selection, thumbnail, swatch, shortcuts and metadata before replacing the files in `assets/screenshots/`.

```powershell
cargo build --locked --release --workspace
cargo build --locked -p clip-store --example screenshot
pwsh -NoProfile -STA -File .\scripts\Capture-QuickPaste.ps1
```

The corner pass briefly raises the synthetic popup and verifies that every tile belongs to the popup or the solid test backdrop before and after capture. Discard a run if another window obscures it. For a demo recording, verify both the copy result and the exact text in the blank target. Inspect the frames for filtering, image preview, color selection and focus return.

The still screenshot mode leaves the clipboard alone. Use the [paste test](#optional-paste-test) separately. To explore the profile interactively, use the manual procedure below.

From the repository root in Windows PowerShell, create a new profile with eight synthetic clips. The example refuses an existing directory and sets both clipboard capture limits to zero. Quit other instances first to avoid hotkey conflicts.

```powershell
cargo build --locked --release -p clip-app
$demo = Join-Path $env:TEMP ("DittoRs-" + [guid]::NewGuid())
cargo run --locked -p clip-store --example screenshot -- $demo
.\target\release\dittors.exe --data-dir $demo
```

Open history with Ctrl+Alt+F8. Keep the pinned JSON clip selected and the preview open. Press Ctrl+, and choose **General → Language** or **常规 → 语言**. Select English or 简体中文, switch themes, then press Esc to return. Wait for notifications to fade before capturing the window.

Use `-Compact -IncludePanels -CheckDrag` for the 336 × 256 minimum (504 × 384 at 150%). Check four whole history rows, the gap beside search for dragging, all six settings tabs and the editor buttons. Toggle F3 twice and confirm the list keeps its original width. Use `-NarrowData` for the 520 × 360 transition. Check the [English](../assets/screenshots/data-en-light.png) and [Chinese](../assets/screenshots/data-dark.png) action rows above the footer at 150% scale.

Check both densities with F3 at 100%, 125% and 150%. Try `type:link` and `type:code`, then switch to All and verify the remaining conditions. Type rapidly and press Down and Enter before the results arrive. Check that only the intended second result is pasted into an empty test field. Check the narrow layout, shortcut recording, long process names and F2 in each language. Search for `type:text app:Code pin:true`, remove one chip and add a long unmatched `group:` filter. Check that the clear action, settings shortcuts and tray labels stay readable. Return to Auto, then verify that editing `language` in the test profile updates an open view without deleting search text or changing selection.

## Focus and idle resources

Open a blank Notepad file, an empty VS Code tab and a terminal at an idle prompt. Use a single line such as `DittoRs-paste-test`, with no trailing newline. In each application, open history and press Enter. Check the exact text and caret position. Clear the terminal line without executing it. Repeat with a configured delay and move focus to a different input during the delay. Neither input should receive an automatic paste after the switch.

For screenshots, use only a synthetic profile. Capture the application window in both themes and inspect the preview, search field and process labels for private details. Record the Windows build and display scale. Keep real clipboard history out of screenshots.

To sample a single resident process, quit other instances and open the synthetic profile with `idle_unload_ui_secs = 0`, without `--daemon`. Leave the vault locked. Open and hide history twice, wait five seconds, then run the following in PowerShell. Leave the popup hidden for ten minutes.

```powershell
$app = @(Get-Process -Name dittors)
if ($app.Count -ne 1) { throw 'Expected one test instance' }
$timer = [Diagnostics.Stopwatch]::StartNew()
$samples = do {
    $app[0].Refresh()
    if ($app[0].HasExited) { throw 'Test instance exited' }
    $app[0] | Select-Object @{n='Seconds';e={$timer.Elapsed.TotalSeconds}},
        WorkingSet64, PrivateMemorySize64, HandleCount, CPU
    Start-Sleep -Seconds 5
} while ($timer.Elapsed.TotalSeconds -le 600)
$samples | Export-Csv (Join-Path $sample 'idle.csv') -NoTypeInformation
```

On Windows, the [hidden-window probe](../crates/clip-app/src/quick_paste/window_test/resource_test.rs) measures the test process at several stages. Prepare the [10,000-clip profile](#start-with-synthetic-history), close it and use the repository root as the working directory.

```powershell
$env:DITTORS_HIDDEN_DB = (Resolve-Path (Join-Path $profileDir 'history.db')).Path
try { cargo test --locked --release -p clip-app --bin dittors hidden_resource_probe -- --ignored --nocapture }
finally { Remove-Item Env:DITTORS_HIDDEN_DB }
```

For daemon mode, use the [whole-process measurements](BENCHMARKS.md) instead. Include the owner, any UI worker and any vault broker. Record whether the UI is resident or unloaded.

Report the duration, sample count and working-set range separately from private bytes. The app requests cache release after four seconds hidden and a working-set trim after eight seconds. It skips each step if another window is open. Compare reopening after five seconds, ten seconds and two minutes. Check CPU time and handle counts over the interval, then repeat after opening and closing several image pins. Inspect GDI and USER objects as well. A short stable sample cannot establish leak-free operation over days.

## Verify recovery

With the app still running, export to a new file. Quit the app from the tray before probing registrations.

```powershell
$archive = Join-Path $sample 'snapshot.tar'
$restored = Join-Path $sample 'restored'
& $cli --data-dir $profileDir backup $archive
& $cli --data-dir $restored restore $archive
# Exit the tray app before the next command.
& $cli --data-dir $restored doctor
& $cli --data-dir $restored stats
```

Check original formats and vault unlock using only the test passphrase. Restoring again into the nonempty directory must fail. Try a truncated copy with a fresh destination and check that no partial profile becomes active. For GUI restore, use Ctrl+, and verify that the restart selects the restored data while the previous directory remains intact. Exit all test instances before deleting the temporary profile.
