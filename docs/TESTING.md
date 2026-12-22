# Testing DittoRS

Run the [automated checks](../CONTRIBUTING.md) first. Use a Windows 11 desktop for clipboard, tray and focus checks. Close other instances and save any clipboard contents you need. The tests share the real system clipboard even with an isolated history directory.

## Windows regression log

After building both release binaries, save your work and close Notepad. From a WSL2 terminal on an unlocked desktop, run `bash scripts/verify-windows.sh --with-paste`. This runs the MSVC workspace tests, then imports one synthetic JSON record into a temporary profile. **The paste check replaces the Windows clipboard.** If a new test window stays in the background, click its blank field within 20 seconds. Leave the keyboard and clipboard alone until the check finishes. Close any remaining synthetic Notepad tab without saving.

The script posts a hotkey message to the test listener and confirms the selected clip in the test popup. It checks the actual text and restored focus in WinForms and Notepad. Test the physical global shortcut separately. A skipped target or failed check returns a nonzero exit code. Omit `--with-paste` for workspace tests alone, or use `--paste-only` to retry the desktop checks.

Read the latest summary in WSL2 with the following commands. The same directory contains the individual logs and any captured warning from the test instance.

```bash
run=$(cat target/verification/phase-c/host-latest.txt)
cat "$run/status.txt"
cat "$run/run.log"
```

## Start with synthetic history

From the folder containing the two Windows binaries, run these commands in PowerShell.

```powershell
$sample = Join-Path $env:TEMP ("DittoRS-" + [guid]::NewGuid())
$profileDir = Join-Path $sample 'history'
$cli = (Resolve-Path .\dittors-cli.exe).Path
& $cli --data-dir $profileDir bench --count 10000
& $cli --data-dir $profileDir search '中文' --count-only
& $cli --data-dir $profileDir doctor
.\dittors.exe --data-dir $profileDir
```

The benchmark appends data. Expect FTS5 for `剪贴板` and LIKE for `中文`. Run `doctor` before launching the app so its registration probes do not conflict with the running instance. Check the WAL, references, blob integrity and installed OCR languages.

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

Use an offline snapshot on a trusted disk. Record its size and modification time before and after the run. Choose an empty local destination with enough space for the imported history. Treat that directory as sensitive and keep it out of version control.

```powershell
$snapshot = (Get-Item .\Ditto.db).FullName
$dest = Join-Path $sample 'migration'
Get-Item $snapshot | Select-Object Length, LastWriteTimeUtc
& $cli import-ditto $snapshot --out $dest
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
Get-Item $snapshot | Select-Object Length, LastWriteTimeUtc
```

The timing loop retains only the header of an ordered search. The v0.1.0 CLI also fetched an ordered page with `--count-only` and suppressed the previews. Newer builds use a separate count query that skips sorting and preview decoding. Use the tagged CLI for reproducing the original release measurements.

Save the first run's aggregate counts and timings. The repeat should only report existing clips for an unchanged, fully imported source. Compute total savings as `1 - stored_bytes / raw_bytes` from the first import. The `stats` command reports unique bytes, so its denominator differs. Measure the import process separately from the hidden desktop app. Keep private clips, paths and database files out of reports.

## Desktop checks

| Area | Exercise and expected outcome |
| --- | --- |
| First launch | In a separate portable folder, put the synthetic database beside the executable. Start with an empty profile. Check the hidden startup, then open history and confirm the detected path. Import and verify the two batch counts, byte totals and unchanged source hash. |
| Search and display | Try `合成 type:text group:Child pin:false`. Remove one chip at a time. Check the empty result and clear action with an unknown keyword. Repeat in both themes at 125% and 200% scaling. |
| Filters | Try `note:待复核 alias:bench` in synthetic history. Toggle **Only pinned** with Ctrl+Shift+P and verify the other terms survive. Protect one clip with Ctrl+D and search `keep:true`. Check that Alt+Q still searches for an exact alias. |
| Settings and focus | Press Ctrl+, and switch tabs with the arrow keys. Change the Windows theme while following system appearance. Try a busy shortcut and check that the draft and previous binding survive. Cancel each file picker and close the vault with Esc. Typing should return to the intended field. |
| Groups | Use Ctrl+G, Ctrl+F7 and F2 to navigate, create and rename. Ctrl+Shift+M must reject a move into a descendant. Ctrl+M moves clips. Deleting a group with Ctrl+Delete should move its contents up one level. |
| Pinning | Pin two clips with Ctrl+T. Ctrl+Shift+↑ or ↓ changes their order only in that group. Toggle retention with Ctrl+D and confirm it survives a restart. |
| Selections | Ctrl+click rows 3, 1 and 2. Enter pastes in that order. Ctrl+Shift+Enter reverses it. Change `separator` and repeat. Shift+select more than 96 rows to span pages. |
| Concurrent updates | While a range is selected, append a synthetic record to the same test profile with the CLI. Press Shift+Page Down or Ctrl+Shift+End. A stale range must be cancelled and the results refreshed before another paste or enqueue. Check Ctrl+Home and Ctrl+End after the refresh. |
| Plain text | With default plain text enabled, paste a rich clip using Enter, Shift+Enter, an item hotkey and the queue. Verify that Alt+Enter still pastes all original formats and Ctrl+Enter only writes the clipboard. |
| Transforms | Ctrl+Shift+V opens the transform menu. Try trimming, joining lines, changing case, URL round trips, JSON and Markdown. Malformed JSON should report an error and leave the clipboard intact. |
| Aliases and hotkeys | Set an alias using F4, find it with Alt+Q and test a duplicate. Bind an unused key with F6, then attempt a conflict. The old binding should still work. |
| Preview and pins | Use F3 with a color such as `#16a34a`, code, JSON and an image. Use Ctrl+0 for actual pixels and Ctrl+wheel to zoom. Switch rows quickly during decoding. Ctrl+I floats the image. Drag it, scroll to zoom and Ctrl+scroll to adjust opacity. Right-click copies the image, O copies OCR text. Close with Esc or double-click. Repeat with the same image and check that dedicated GPU memory and private bytes settle after closing. |
| Drag and drop | Drag text into an editor. Set `hide_on_blur = false` temporarily and drag two files from Explorer into history. Verify `file:` search and restore the setting. |
| OCR | Capture a unique phrase in a supported language. Search it normally and with `ocr:`. Time from copying to the first matching result. Disable `ocr_enabled`, capture a new phrase and use Ctrl+R. Without a language pack, verify that the image remains usable. |
| Queue | Select clips C, A, E, B, D, then press Ctrl+Q. Open Ctrl+Shift+Q, reorder with Ctrl+↑ or ↓ and restore the order. In a blank editor press Ctrl+Shift+G five times. Check `CAEBD`, progress and retained focus. Delete in the queue clears it. |
| Private text | Use invented data such as `pwd=synthetic-demo;` and vary the suffix. Check `skip`, then `ephemeral` with a five-second TTL. Initialize the vault with Ctrl+Shift+L, enable `vault` and repeat while locked. Check wrong passwords, manual lock, idle timeout and restart. No test secret should appear in ordinary search. |
| Settings | Switch between light, dark and system themes, then set a custom accent. Invalid configuration should leave the last valid theme in place. In a disposable Windows account, enable then disable sign-in startup, checking that only the DittoRS entry changes. |

For privacy markers and sample formats, run [the sample script](../scripts/Send-ClipboardSamples.ps1) in Windows PowerShell with `-STA` while `dittors-cli.exe watch-stdout` runs in another terminal. Follow the [Windows checks](WINDOWS_PITFALLS.md) for focus, DPI, sleep and Explorer recovery.

## Focus and idle resources

Open a blank Notepad file, an empty VS Code tab and a terminal at an idle prompt. Use a single line such as `DittoRS-paste-test`, with no trailing newline. In each application, open history and press Enter. Check the exact text and caret position. Clear the terminal line without executing it. Repeat with a configured delay and move focus to a different input during the delay. Neither input should receive an automatic paste after the switch.

For screenshots, use only a synthetic profile. Capture the application window in both themes and inspect the preview, search field and process labels for private details. Record the Windows build and display scale. Keep real clipboard history out of screenshots.

For a repeatable idle sample, quit other instances, start Argus and open the synthetic profile. Open and hide history twice, wait five seconds, then run the following in PowerShell. Leave the popup hidden for ten minutes.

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

Report the duration, sample count and working-set range separately from private bytes. The app trims its working set after hiding. Check CPU time and handle counts over the interval, then repeat after opening and closing several image pins. Inspect GDI and USER objects as well. A short stable sample cannot establish leak-free operation over days.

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
