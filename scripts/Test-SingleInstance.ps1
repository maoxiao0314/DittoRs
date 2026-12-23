#Requires -Version 7.0
# On an unlocked Windows desktop, -WithClipboard replaces the clipboard with synthetic markers.
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [switch]$WithClipboard
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or !$WithClipboard) { throw 'Run on Windows with -WithClipboard to allow synthetic clipboard writes.' }
if (Get-Process -Name dittors -ErrorAction SilentlyContinue) { throw 'Exit DittoRs first to keep test markers out of other profiles.' }
$exe = (Get-Item -LiteralPath "$BinDir\dittors.exe").FullName
$cli = (Get-Item -LiteralPath "$BinDir\dittors-cli.exe").FullName

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class DittoRsInstanceTest {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int owner);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    public static IntPtr Find(int id, bool listener) {
        var parent = listener ? new IntPtr(-3) : IntPtr.Zero;
        string title = listener ? "DittoRs" : "DittoRs QuickPaste";
        var h = IntPtr.Zero;
        while ((h = FindWindowEx(parent, h, null, title)) != IntPtr.Zero)
            if (GetWindowThreadProcessId(h, out int owner) != 0 && owner == id) return h;
        return IntPtr.Zero;
    }
    public static bool Post(int id, bool listener, int msg, int w, int l) {
        var h = Find(id, listener);
        return h != IntPtr.Zero && PostMessage(h, msg, new IntPtr(w), new IntPtr(l));
    }
}
'@

function Wait-Condition([scriptblock]$Condition, [string]$Failure) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!(& $Condition)) {
        if ($timer.Elapsed.TotalSeconds -gt 20) { throw $Failure }
        Start-Sleep -Milliseconds 100
    }
}

function Start-TestApp([string]$ProfileDir) {
    $info = [Diagnostics.ProcessStartInfo]::new("$work\dittors.exe")
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $work
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($ProfileDir)
    $info.Environment['LOCALAPPDATA'] = "$work\local"
    $info.Environment['APPDATA'] = "$work\roaming"
    $process = [Diagnostics.Process]::Start($info)
    $children.Add($process)
    return $process
}

function Test-Visible {
    if ($owner.HasExited) { throw 'The primary instance exited.' }
    return [DittoRsInstanceTest]::IsWindowVisible([DittoRsInstanceTest]::Find($owner.Id, $false))
}

function Test-Wake([string]$AliasPath) {
    # Escape is posted only to the synthetic popup, never to the global keyboard.
    if (![DittoRsInstanceTest]::Post($owner.Id, $false, 0x100, 0x1B, 0x10001) -or
        ![DittoRsInstanceTest]::Post($owner.Id, $false, 0x101, 0x1B, (0xC0000000 -bor 0x10001))) { throw 'Cannot close test popup.' }
    Wait-Condition { !(Test-Visible) } 'Popup did not hide.'
    $duplicate = Start-TestApp $AliasPath
    if (!$duplicate.WaitForExit(10000) -or $duplicate.ExitCode -ne 0) { throw "Duplicate failed for $AliasPath" }
    Wait-Condition { Test-Visible } "Owner did not wake for $AliasPath"
    Write-Host "alias=$AliasPath duplicate_exit=0 owner_visible=true"
}

function Switch-Monitoring {
    # WM_HOTKEY, third binding after History and Queue, Ctrl+Shift+Alt+F24.
    if (![DittoRsInstanceTest]::Post($owner.Id, $true, 0x312, 3, 0x870007)) { throw 'Cannot toggle monitoring.' }
    Start-Sleep -Milliseconds 600
}

function Test-Marker([string]$Marker) {
    $result = (& $cli --data-dir $data search $Marker --count-only) -join " "
    if (!$LASTEXITCODE -and $result -match '(?:^|\s)returned=([01])(?:\s|$)') { return $Matches[1] -eq '1' }
    throw 'Synthetic profile search failed.'
}

$work = Join-Path $env:TEMP ("DittoRs-Instance-" + [guid]::NewGuid())
$data = Join-Path $work 'History'
$children = [Collections.Generic.List[Diagnostics.Process]]::new()
$null = New-Item -ItemType Directory -Path $work
try {
    Copy-Item -LiteralPath $exe -Destination "$work\dittors.exe"
    $null = New-Item -ItemType Directory -Path $data, "$work\Other", "$work\local", "$work\roaming"
    $null = New-Item -ItemType Junction -Path "$work\Alias" -Target $data
    $config = @'
language = "en"
hide_on_blur = false
ocr_enabled = false
[hotkeys]
history = "Ctrl+Shift+Alt+F22"
queue = "Ctrl+Shift+Alt+F23"
pause = "Ctrl+Shift+Alt+F24"
'@
    [IO.File]::WriteAllText("$data\config.toml", $config)
    $otherConfig = $config.Replace('F22', 'F19').Replace('F23', 'F20').Replace('F24', 'F21')
    [IO.File]::WriteAllText("$work\Other\config.toml", $otherConfig)
    $first = Start-TestApp $data
    $second = Start-TestApp $data
    Wait-Condition { $first.HasExited -or $second.HasExited } 'Two instances survived on the same directory.'
    if ($first.HasExited) { $owner = $second; $loser = $first } else { $owner = $first; $loser = $second }
    if ($loser.ExitCode -ne 0) { throw "Concurrent duplicate exited with $($loser.ExitCode)." }
    Wait-Condition { Test-Visible } 'Queued wake did not open the primary popup.'
    Write-Host "concurrent_owner=$($owner.Id) duplicate_exit=0 owner_visible=true"

    $token = [guid]::NewGuid().ToString('N')
    Set-Clipboard -Value "before$token"
    Wait-Condition { Test-Marker "before$token" } 'Initial capture failed.'
    Switch-Monitoring
    Set-Clipboard -Value "paused$token"
    Test-Wake '.\hIsToRy'
    Test-Wake '.\Alias'
    Set-Clipboard -Value "woken$token"
    Start-Sleep -Milliseconds 1000
    Switch-Monitoring
    Set-Clipboard -Value "resumed$token"
    Wait-Condition { Test-Marker "resumed$token" } 'Capture did not resume.'
    if ((Test-Marker "paused$token") -or (Test-Marker "woken$token")) { throw 'Pause did not survive duplicate launches.' }
    Write-Host 'captures_before=1 paused=0 after_wake=0 resumed=1'

    $other = Start-TestApp '.\Other'
    Wait-Condition {
        if ($other.HasExited -or $owner.HasExited) { throw 'Independent profiles did not coexist.' }
        [DittoRsInstanceTest]::Find($other.Id, $true) -ne [IntPtr]::Zero -and
            [DittoRsInstanceTest]::Find($other.Id, $false) -ne [IntPtr]::Zero
    } 'Second profile failed to start.'
    Write-Host "independent_owner=$($other.Id) coexist=true"
} finally {
    foreach ($child in $children) {
        if (!$child.HasExited) {
            [void][DittoRsInstanceTest]::Post($child.Id, $true, 0x10, 0, 0)
            if (!$child.WaitForExit(5000)) { $child.Kill(); $child.WaitForExit() }
        }
        $child.Dispose()
    }
    Remove-Item -LiteralPath $work -Recurse -Force
}
