#Requires -Version 7.0
# Use an unlocked desktop and leave the isolated Edge window focused during writes.
param(
    [switch]$WithClipboard,
    [switch]$WinFormsOnly,
    [string]$BinDir = "$PSScriptRoot\..\target\release"
)
$ErrorActionPreference = 'Stop'
if (!$WithClipboard) { throw 'This replaces the clipboard. Pass -WithClipboard to opt in.' }
if (!$IsWindows -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Run on Windows with pwsh -STA.'
}
if (Get-Process dittors -ErrorAction SilentlyContinue) { throw 'Exit the running DittoRs instance first.' }
$null = Get-Command python -CommandType Application
$exe = (Get-Item -LiteralPath "$BinDir\dittors.exe").FullName
if (!$WinFormsOnly) {
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
    $edge = @(${env:ProgramFiles(x86)}, $env:ProgramFiles, $env:LOCALAPPDATA) |
        ForEach-Object { Join-Path $_ 'Microsoft\Edge\Application\msedge.exe' } |
        Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (!$edge) { throw 'No Edge installation found. Use -WinFormsOnly to test native captures separately.' }
}

Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class BrowserCapture {
    [DllImport("user32.dll",CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int id);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int m, IntPtr w, IntPtr l);
    public static bool Listener(int id, bool close) {
        var h = IntPtr.Zero;
        while ((h=FindWindowEx(new IntPtr(-3),h,null,"DittoRs"))!=IntPtr.Zero) {
            if (GetWindowThreadProcessId(h,out int owner)!=0 && owner==id)
                return !close || PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);
        }
        return false;
    }
}
'@

$samples = @(
    'EXE="$(wslpath -w "$PWD/target/x86_64-pc-windows-msvc/release/dittors.exe")"'
    'powershell.exe -NoProfile -Command "$d = Join-Path $env:TEMP ''sample''; New-Item $d"'
    'export PATH="$HOME/bin:$PATH"'
    'KEY=value'
    ('EXE=task-' + ('a' * 20) + '.exe')
    ('export PATH=/opt/task-' + ('a' * 20) + '/bin:$PATH')
    7..10 | ForEach-Object { "echo synthetic-browser-copy-$_" }
)
$work = Join-Path $env:TEMP ("DittoRs-Capture-" + [guid]::NewGuid())
$dir = Join-Path $work 'data'
$null = New-Item -ItemType Directory -Path $dir
$app = $browser = $null
try {
    Write-Host 'Replacing the clipboard with synthetic samples.'
    Copy-Item -LiteralPath $exe -Destination $work
    [IO.File]::WriteAllText("$dir\config.toml", @'
hotkey = "Ctrl+Shift+Alt+F22"
queue_hotkey = "Ctrl+Shift+Alt+F23"
ocr_enabled = false
sensitive_policy = "skip"
'@)
    $info = [Diagnostics.ProcessStartInfo]::new("$work\dittors.exe")
    $info.WorkingDirectory = $work
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($dir)
    $info.Environment['LOCALAPPDATA'] = $work
    $info.Environment['APPDATA'] = $work
    $app = [Diagnostics.Process]::Start($info)
    $wait = [Diagnostics.Stopwatch]::StartNew()
    while (![BrowserCapture]::Listener($app.Id, $false) -or !(Test-Path "$dir\history.db")) {
        if ($app.HasExited -or $wait.Elapsed.TotalSeconds -gt 20) { throw 'Test listener unavailable.' }
        Start-Sleep -Milliseconds 50
    }
    Start-Sleep -Milliseconds 400

    $json = ConvertTo-Json -InputObject $samples -Compress
    [IO.File]::WriteAllText("$work\expected.json", $json)
    if ($WinFormsOnly) {
        foreach ($text in $samples) {
            [Windows.Forms.Clipboard]::SetText($text)
            Start-Sleep -Milliseconds 20
        }
        Write-Host 'writer=WinForms requested_interval_ms=20'
    } else {
        $page = "$work\copy.html"
        [IO.File]::WriteAllText($page, @"
<!doctype html><meta charset="utf-8"><title>DittoRs capture test</title>
<button id="copy">Copy ten synthetic commands</button>
<script>
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
const button = document.getElementById('copy');
button.onclick = async () => {
    button.disabled = true;
    let written = 0;
    try {
        const start = performance.now();
        for (const text of $json) {
            await navigator.clipboard.writeText(text);
            written++;
            await wait(20);
        }
        document.title = 'CaptureDone ' + Math.round(performance.now() - start);
    } catch (e) {
        document.title = 'CaptureError ' + e.name + '_' + written;
    }
};
async function start() {
    while (!document.hasFocus()) await wait(50);
    await wait(250);
    button.focus();
    document.title = 'CaptureReady';
}
start();
</script>
"@)
        $info = [Diagnostics.ProcessStartInfo]::new($edge)
        foreach ($arg in @("--user-data-dir=$work\edge", '--no-first-run', '--no-default-browser-check',
                '--disable-background-networking', '--disable-sync', '--disable-background-mode',
                '--proxy-server=127.0.0.1:9', '--host-resolver-rules=MAP * ~NOTFOUND',
                "--app=$([uri]::new($page).AbsoluteUri)")) {
            $info.ArgumentList.Add($arg)
        }
        $browser = [Diagnostics.Process]::Start($info)
        $sent = $false
        $wait.Restart()
        do {
            if ($browser.HasExited -or $wait.Elapsed.TotalSeconds -gt 25) { throw "Edge test page timed out (invoked=$sent)." }
            Start-Sleep -Milliseconds 100
            $browser.Refresh()
            $title = $browser.MainWindowTitle
            if (!$sent -and $title -match 'CaptureReady') {
                $window = [Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
                if ($window.Current.ProcessId -ne $browser.Id) { throw 'Unexpected browser window.' }
                $condition = [Windows.Automation.PropertyCondition]::new(
                    [Windows.Automation.AutomationElement]::NameProperty, 'Copy ten synthetic commands')
                $button = $window.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
                if ($button) {
                    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
                    $sent = $true
                }
            }
            if ($title -match 'CaptureError (\w+)') { throw "writeText failed: $($Matches[1])" }
        } until ($title -match 'CaptureDone (\d+)')
        Write-Host "writer=Edge.writeText requested_interval_ms=20 elapsed_ms=$($Matches[1])"
    }

    $private = [Windows.Forms.DataObject]::new()
    $private.SetText('synthetic excluded sample')
    $private.SetData('ExcludeClipboardContentFromMonitorProcessing', $false, '1')
    [Windows.Forms.Clipboard]::SetDataObject($private, $true, 10, 30)
    @'
import json, sqlite3, sys, time
from pathlib import Path
root = Path(sys.argv[1])
expected = json.loads((root / 'expected.json').read_text(encoding='utf-8'))
db = sqlite3.connect((root / 'data/history.db').as_uri() + '?mode=ro', uri=True)
log = root / 'data/capture.log'
for _ in range(80):
    rows = [r[0] for r in db.execute("SELECT preview_text FROM clips ORDER BY id")]
    reasons = log.read_text(encoding='utf-8') if log.exists() else ''
    if rows == expected and 'privacy_marker' in reasons:
        break
    time.sleep(0.1)
db.close()
ok = len(expected) == 10 and rows == expected
private = 'privacy_marker' in reasons and 'synthetic excluded sample' not in reasons
print(f'captured={len(rows)} exact_order={ok} privacy_marker={private}')
if not ok:
    print("matched_sample_numbers=", [expected.index(row) + 1 for row in rows if row in expected])
    codes = ("privacy_marker", "capture_backpressure", "empty_or_unavailable",
             "unsupported_format", "size_limit", "unknown_source", "blocked_app",
             "api_keys", "high_entropy", "detector_unavailable")
    print("skip_events=", {code: reasons.count(code) for code in codes if code in reasons})
sys.exit(0 if ok and private else 1)
'@ | python -I - $work
    if ($LASTEXITCODE) { throw 'Capture or privacy assertion failed.' }

    # Let Windows synthesize its own DIB and DIBV5 layouts, then offer the same pixels as PNG.
    $bitmap = [Drawing.Bitmap]::new(160, 90)
    $png = [IO.MemoryStream]::new()
    try {
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.Clear([Drawing.Color]::RoyalBlue)
            $graphics.FillRectangle([Drawing.Brushes]::Gold, 10, 15, 30, 40)
        } finally { $graphics.Dispose() }
        $bitmap.Save($png, [Drawing.Imaging.ImageFormat]::Png)
        $png.Position = 0
        [Windows.Forms.Clipboard]::SetImage($bitmap)
        Start-Sleep -Milliseconds 350
        $data = [Windows.Forms.DataObject]::new()
        $data.SetData('PNG', $false, $png)
        [Windows.Forms.Clipboard]::SetDataObject($data, $true, 10, 30)
    } finally {
        $bitmap.Dispose()
        $png.Dispose()
    }
    Start-Sleep -Milliseconds 350
    $text = 'Synthetic browser two-phase text'
    [Windows.Forms.Clipboard]::SetText($text)
    Start-Sleep -Milliseconds 350
    $data = [Windows.Forms.DataObject]::new()
    $data.SetText($text)
    $data.SetData('HTML Format', $false, "<b>$text</b>")
    [Windows.Forms.Clipboard]::SetDataObject($data, $true, 10, 30)
    @'
import sqlite3, sys, time
from pathlib import Path
db = sqlite3.connect((Path(sys.argv[1]) / 'history.db').as_uri() + '?mode=ro', uri=True)
for _ in range(80):
    entries = [set(r[0].split(',')) for r in db.execute(
        "SELECT group_concat(format_name) FROM clip_formats GROUP BY clip_id ORDER BY clip_id")]
    if len(entries) >= 12 and 'HTML Format' in entries[-1]:
        break
    time.sleep(0.1)
db.close()
image = len(entries) == 12 and 'PNG' in entries[-2] and bool({'CF_DIB', 'CF_DIBV5'} & entries[-2])
text = len(entries) == 12 and {'CF_UNICODETEXT', 'HTML Format'} <= entries[-1]
print(f'total={len(entries)} staged_image_merge={image} staged_text_merge={text}')
sys.exit(0 if image and text else 1)
'@ | python -I - $dir
    if ($LASTEXITCODE) { throw 'Staged clipboard formats did not merge.' }
} finally {
    if ($browser -and !$browser.HasExited) {
        $browser.Kill($true)
        $browser.WaitForExit()
    }
    if ($app -and !$app.HasExited) {
        [void][BrowserCapture]::Listener($app.Id, $true)
        if (!$app.WaitForExit(8000)) { $app.Kill(); $app.WaitForExit() }
    }
    Remove-Item -LiteralPath $work -Recurse -Force
}
