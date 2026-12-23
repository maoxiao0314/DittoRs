#Requires -Version 7.0
<#
Build with cargo build --locked --release --workspace and
cargo build --locked -p clip-store --example screenshot.
Run on an unlocked Windows desktop. No global input or clipboard writes.
#>
param(
    [switch]$IncludePanels,
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [string]$SampleExe = "$PSScriptRoot\..\target\debug\examples\screenshot.exe",
    [string]$OutputDir = "$PSScriptRoot\..\target\verification\screenshots-$([guid]::NewGuid())"
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Run on an unlocked Windows desktop.' }
$exe = (Get-Item -LiteralPath (Join-Path $BinDir 'dittors.exe')).FullName
$sample = (Get-Item -LiteralPath $SampleExe).FullName
$dest = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)).FullName
if (Get-ChildItem -LiteralPath $dest -Force) { throw 'Choose an empty screenshot directory.' }

Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class DittoRsCapture {
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, [Out] int[] rect);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, int flags);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int id);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);

    static bool Owns(IntPtr h, int id) {
        return GetWindowThreadProcessId(h, out int owner) != 0 && id == owner;
    }
    public static IntPtr Find(int id, string title, bool listener) {
        var parent = listener ? new IntPtr(-3) : IntPtr.Zero;
        var h = IntPtr.Zero;
        while ((h = FindWindowEx(parent, h, null, title)) != IntPtr.Zero)
            if (Owns(h, id)) return h;
        return IntPtr.Zero;
    }
    public static bool Post(IntPtr listener, int id, int msg, int w, int l) {
        return Owns(listener, id) && PostMessage(listener, msg, new IntPtr(w), new IntPtr(l));
    }
    public static void Capture(IntPtr h, int id, IntPtr dc) {
        // PW_CLIENTONLY | PW_RENDERFULLCONTENT. Never fall back to copying the desktop.
        if (!Owns(h, id) || !IsWindowVisible(h) || !PrintWindow(h, dc, 3) || !Owns(h, id))
            throw new Exception("Unable to capture the synthetic popup");
    }
}
'@

function Save-TestWindow([IntPtr]$Popup, [int]$Owner, [string]$Name) {
    $rect = [int[]]::new(4)
    if (![DittoRsCapture]::GetClientRect($Popup, $rect)) { throw 'Missing client bounds.' }
    $bitmap = [Drawing.Bitmap]::new($rect[2], $rect[3], [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try {
        # The compositor can return a blank frame just after a window opens.
        for ($attempt = 0; $attempt -lt 5; $attempt++) {
            if ($attempt) { Start-Sleep -Milliseconds 150 }
            $g = [Drawing.Graphics]::FromImage($bitmap)
            try {
                $dc = $g.GetHdc()
                try { [DittoRsCapture]::Capture($Popup, $Owner, $dc) }
                finally { $g.ReleaseHdc($dc) }
            } finally { $g.Dispose() }
            $colors = [Collections.Generic.HashSet[int]]::new()
            for ($x = 5; $x -lt $rect[2]; $x += 13) {
                for ($y = 5; $y -lt $rect[3]; $y += 11) {
                    [void]$colors.Add($bitmap.GetPixel($x, $y).ToArgb())
                }
            }
            if ($colors.Count -ge 5) { break }
        }
        if ($colors.Count -lt 5) { throw 'PrintWindow returned a blank frame.' }
        $file = [IO.File]::Open((Join-Path $dest $Name), [IO.FileMode]::CreateNew)
        try { $bitmap.Save($file, [Drawing.Imaging.ImageFormat]::Png) }
        finally { $file.Dispose() }
        Write-Host "$Name dpi=$([DittoRsCapture]::GetDpiForWindow($Popup)) size=$($rect[2])x$($rect[3])"
    } finally { $bitmap.Dispose() }
}

function Send-TestKey([int]$Key, [int]$ScanCode) {
    # Dispatch to the synthetic popup only. Never send global keyboard input.
    $flags = 1 -bor ($ScanCode -shl 16)
    if (![DittoRsCapture]::Post($popup, $app.Id, 0x100, $Key, $flags) -or
        ![DittoRsCapture]::Post($popup, $app.Id, 0x101, $Key, (0xC0000000 -bor $flags))) {
        throw 'Synthetic popup no longer available.'
    }
}

function Select-PinnedSample {
    1..8 | ForEach-Object { Send-TestKey 0x26 0x148 }
}

function Invoke-Capture([string]$Language, [string]$Theme) {
    $config = @"
language = "$Language"
theme = "$Theme"
preview = true
anchor = "center"
hide_on_blur = false
hotkey = "Ctrl+Shift+Alt+F22"
queue_hotkey = "Ctrl+Shift+Alt+F23"
ocr_enabled = false
max_format_bytes = 0
max_total_bytes = 0
[keymap]
settings = "F8"
"@
    [IO.File]::WriteAllText("$data\config.toml", $config)
    $title = if ($Language -eq 'en') { 'DittoRs QuickPaste' } else { 'DittoRs 快速粘贴' }
    $suffix = if ($Language -eq 'en') { '-en' } else { '' }
    $listener = [IntPtr]::Zero
    $app = [Diagnostics.Process]::Start($info)
    try {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            if ($app.HasExited -or $timer.ElapsedMilliseconds -gt 20000) { throw 'No test popup.' }
            Start-Sleep -Milliseconds 80
            $listener = [DittoRsCapture]::Find($app.Id, 'DittoRs', $true)
            $popup = [DittoRsCapture]::Find($app.Id, $title, $false)
        } while ($listener -eq [IntPtr]::Zero -or $popup -eq [IntPtr]::Zero)
        Start-Sleep -Milliseconds 600
        # WM_HOTKEY for Ctrl+Shift+Alt+F22 goes only to this instance's message window.
        if (![DittoRsCapture]::Post($listener, $app.Id, 0x312, 1, 0x850007)) { throw 'Cannot open test popup.' }
        $timer.Restart()
        while (![DittoRsCapture]::IsWindowVisible($popup)) {
            if ($app.HasExited -or $timer.ElapsedMilliseconds -gt 10000) { throw 'Test popup did not open.' }
            Start-Sleep -Milliseconds 80
        }
        Start-Sleep -Milliseconds 1100
        # Move back to the pinned row even if the pointer crossed a result on startup.
        Select-PinnedSample
        Start-Sleep -Milliseconds 700
        Save-TestWindow $popup $app.Id "quick-paste$suffix-$Theme.png"
        if ($IncludePanels) {
            # A hover during PrintWindow may have selected a non-editable image.
            Select-PinnedSample
            Send-TestKey 0x71 0x3C # F2
            Start-Sleep -Milliseconds 600
            Save-TestWindow $popup $app.Id "editor$suffix-$Theme.png"
            Send-TestKey 0x1B 1 # Escape
            Start-Sleep -Milliseconds 200
            Send-TestKey 0x77 0x42 # F8 in this profile
            foreach ($tab in 'general', 'shortcuts', 'paste', 'privacy', 'data') {
                if ($tab -ne 'general') { Send-TestKey 0x27 0x14D }
                Start-Sleep -Milliseconds 450
                Save-TestWindow $popup $app.Id "$tab$suffix-$Theme.png"
            }
        }
    } finally {
        if (!$app.HasExited) {
            [void][DittoRsCapture]::Post($listener, $app.Id, 0x10, 0, 0)
            if (!$app.WaitForExit(5000)) { $app.Kill(); $app.WaitForExit() }
        }
        $app.Dispose()
    }
}

$work = Join-Path $env:TEMP ("DittoRs-Capture-" + [guid]::NewGuid())
$data = Join-Path $work 'history'
$null = New-Item -ItemType Directory -Path $work
$prev = [DittoRsCapture]::SetThreadDpiAwarenessContext([IntPtr]::new(-4))
try {
    Write-Host "screenshots=$dest"
    & $sample $data
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath "$data\history.db")) { throw 'Synthetic profile creation failed.' }
    Copy-Item -LiteralPath $exe -Destination "$work\dittors.exe"
    $info = [Diagnostics.ProcessStartInfo]::new("$work\dittors.exe")
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $work
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($data)
    $null = New-Item -ItemType Directory -Path "$work\local", "$work\roaming"
    $info.Environment['LOCALAPPDATA'] = "$work\local"
    $info.Environment['APPDATA'] = "$work\roaming"
    foreach ($language in 'en', 'zh-CN') {
        foreach ($theme in 'light', 'dark') { Invoke-Capture $language $theme }
    }
} finally {
    if ($prev -ne [IntPtr]::Zero) { [void][DittoRsCapture]::SetThreadDpiAwarenessContext($prev) }
    Remove-Item -LiteralPath $work -Recurse -Force
}
