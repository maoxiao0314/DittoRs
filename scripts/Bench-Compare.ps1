#Requires -Version 7.0
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [ValidateRange(1,100000)][int]$Count = 10000,
    [ValidateRange(1,3600)][int]$IdleSeconds = 5,
    [ValidateRange(1,99)][int]$Repetitions = 9,
    [string]$Report = "clipboard-benchmark.json",
    [string]$BaselineBinDir,
    [ValidateRange(1,20)][int]$PopupPairs = 4,
    [switch]$DisposableSandbox,
    [ValidateRange(10,5000)][int]$SpacingMs = 200
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows) { throw 'Run on Windows with PowerShell 7.' }
if ($DisposableSandbox -and [Environment]::UserName -ne 'WDAGUtilityAccount') {
    throw 'Assisted competitor trials require Windows Sandbox, with clipboard redirection off.'
}
. "$PSScriptRoot\Compare-ClipboardTools.ps1"
$Report = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
if (Test-Path -LiteralPath $Report) { throw 'Choose a new report file.' }
$bin = (Get-Item -LiteralPath $BinDir).FullName

if (!('ClipboardBench' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class ClipboardBench {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr prev, string cls, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int owner);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr h, int msg, IntPtr w, IntPtr l);
    public static IntPtr Find(int pid, bool listener) {
        var h = IntPtr.Zero;
        while ((h=FindWindowEx(listener ? new IntPtr(-3) : IntPtr.Zero,h,null,
                               listener ? "DittoRs" : "DittoRs QuickPaste")) != IntPtr.Zero)
            if (GetWindowThreadProcessId(h,out int owner) != 0 && owner == pid) return h;
        return IntPtr.Zero;
    }
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    public static void Open(int pid) {
        var h = Find(pid,true);
        // WM_HOTKEY for this benchmark's Ctrl+Shift+Alt+F22, sent only to the test listener.
        if (h == IntPtr.Zero || !PostMessage(h, 0x312, new IntPtr(1), new IntPtr(0x850007)))
            throw new InvalidOperationException("Missing benchmark listener.");
    }
    public static void Hide(int pid) {
        // Escape works even if the automation host still owns the foreground.
        var h = Find(pid,false);
        if (h == IntPtr.Zero || !PostMessage(h,0x100,new IntPtr(27),new IntPtr(0x10001)) ||
            !PostMessage(h,0x101,new IntPtr(27),new IntPtr(0xc0010001L)))
            throw new InvalidOperationException("Missing benchmark popup.");
    }
    public static void Close(int pid) {
        var h = Find(pid,true);
        if (h != IntPtr.Zero) PostMessage(h,0x10,IntPtr.Zero,IntPtr.Zero);
    }
}
'@
}

function Measure-Popup([Diagnostics.ProcessStartInfo]$Info, [string]$Build, [int]$Round) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($Info)
    try {
        do {
            if ($process.HasExited -or $timer.Elapsed.TotalSeconds -gt 30) { throw 'Hidden popup not found.' }
            $window = [ClipboardBench]::Find($process.Id, $false)
            if ($window -eq [IntPtr]::Zero) { [Threading.Thread]::Sleep(1) }
        } while ($window -eq [IntPtr]::Zero)
        $ready = $timer.Elapsed.TotalMilliseconds
        Start-Sleep -Milliseconds 1600
        $process.Refresh()
        $initial = $process.PrivateMemorySize64
        $opens = foreach ($trial in 1..2) {
            $timer.Restart()
            [ClipboardBench]::Open($process.Id)
            while (![ClipboardBench]::IsWindowVisible($window)) {
                if ($process.HasExited -or $timer.Elapsed.TotalSeconds -gt 5) { throw 'Popup did not open.' }
                [Threading.Thread]::Sleep(1)
            }
            [Math]::Round($timer.Elapsed.TotalMilliseconds,2)
            if ($trial -eq 1) {
                Start-Sleep -Milliseconds 600
                $timer.Restart()
                [ClipboardBench]::Hide($process.Id)
                while ([ClipboardBench]::IsWindowVisible($window)) {
                    if ($timer.Elapsed.TotalSeconds -gt 5) { throw 'Popup did not hide.' }
                    [Threading.Thread]::Sleep(1)
                }
                Start-Sleep -Seconds $IdleSeconds
                $process.Refresh()
                $ws, $private = $process.WorkingSet64, $process.PrivateMemorySize64
            }
        }
        [pscustomobject]@{
            build = $Build; pair = $Round; popup_created_ms = [Math]::Round($ready,2)
            first_ms = $opens[0]; reopen_ms = $opens[1]; initial_private_bytes = $initial
            working_set = $ws; private_bytes = $private
        }
    } finally { Stop-TestApp $process }
}

function Stop-TestApp([Diagnostics.Process]$Process) {
    try {
        if (!$Process.HasExited) {
            [ClipboardBench]::Close($Process.Id)
            if (!$Process.WaitForExit(10000)) {
                $Process.Kill()
                $Process.WaitForExit()
                throw 'Timed out closing the isolated test process.'
            }
        }
    } finally { $Process.Dispose() }
}

function Measure-DittoRs([string]$Work) {
    $data = New-Item -ItemType Directory "$Work\history"
    $app = "$Work\dittors.exe"
    $cli = "$Work\dittors-cli.exe"
    Copy-Item -LiteralPath "$bin\dittors.exe","$bin\dittors-cli.exe" -Destination $Work
    $files = @('dittors.exe','dittors-cli.exe','LICENSE','CHANGELOG.md','README.md','README_zh.md',
               'docs\windows-config.example.toml','assets\screenshots\demo.gif',
               'assets\screenshots\quick-paste-dark.png','assets\screenshots\quick-paste-light.png',
               'assets\screenshots\quick-paste-en-dark.png','assets\screenshots\quick-paste-en-light.png')
    $payload = Get-Item -LiteralPath ($files | ForEach-Object { Join-Path $bin $_ }) -ErrorAction Ignore
    $size = ($payload | Measure-Object -Sum Length).Sum
    @'
language = "en"
theme = "dark"
anchor = "center"
hide_on_blur = false
width = 660
height = 540
preview = false
ocr_enabled = false
max_format_bytes = 0
max_total_bytes = 0
[hotkeys]
history = "Ctrl+Shift+Alt+F22"
queue = "Ctrl+Shift+Alt+F23"
'@ | Set-Content -LiteralPath "$data\config.toml" -Encoding utf8NoBOM
    0..($Count-1) | ForEach-Object { '{{"text":"DittoRs sample {0:D5}"}}' -f $_ } |
        Set-Content "$Work\sample.jsonl" -Encoding utf8NoBOM
    $result = & $cli --data-dir "$data" import-jsonl "$Work\sample.jsonl" 2>$null
    if ($LASTEXITCODE -or $result -notmatch " imported=$Count ") { throw 'Incomplete synthetic import.' }
    $stats = & $cli --data-dir "$data" stats
    if ($stats -notmatch "^clips=$Count ") { throw 'Unexpected synthetic history count.' }
    $needle = '{0:D5}' -f ($Count-1)
    $info = [Diagnostics.ProcessStartInfo]::new($app)
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $Work
    $info.ArgumentList.Add('--data-dir')
    $info.ArgumentList.Add($data.FullName)
    $info.Environment['LOCALAPPDATA'] = "$Work\local"
    $info.Environment['APPDATA'] = "$Work\roaming"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($info)
    try {
        if (!$proc.WaitForInputIdle(30000)) { throw 'Missing GUI input idle signal.' }
        $start = $timer.Elapsed.TotalMilliseconds
        while ([ClipboardBench]::Find($proc.Id,$false) -eq [IntPtr]::Zero) {
            if ($proc.HasExited -or $timer.Elapsed.TotalSeconds -gt 30) { throw 'Hidden popup not found.' }
            [Threading.Thread]::Sleep(1)
        }
        $ready = $timer.Elapsed.TotalMilliseconds
        Start-Sleep -Seconds $IdleSeconds
        $proc.Refresh()
        if ($proc.HasExited) { throw 'Unexpected exit before sampling.' }
        $ws, $private = $proc.WorkingSet64, $proc.PrivateMemorySize64
        $gui = $null
        if ($DisposableSandbox) {
            $frames = Read-Host "Record the same GUI search for $needle via the tray. Input frame, result frame, FPS (blank to skip)"
            if ($frames) { $gui = Get-SearchFrameTime $frames }
        }
    } finally { Stop-TestApp $proc }
    $times = foreach ($i in 0..$Repetitions) {
        $output = (& $cli --data-dir "$data" search $needle --limit 20) -join ' '
        if ($output -notmatch 'returned=1 elapsed_ms=([0-9.]+)') { throw 'Unexpected search result.' }
        if ($i) { [double]::Parse($Matches[1],[cultureinfo]::InvariantCulture) }
    }
    $ordered = @($times | Sort-Object)
    $middle = [int][Math]::Floor($ordered.Count / 2)
    $median = ($ordered[$middle] + $ordered[$ordered.Count-1-$middle]) / 2
    $trials = if ($BaselineBinDir) {
        $old = "$Work\baseline.exe"
        Copy-Item -LiteralPath "$BaselineBinDir\dittors.exe" -Destination $old
        for ($i = 1; $i -le $PopupPairs; $i++) {
            $order = if ($i % 2) { 'before','after' } else { 'after','before' }
            foreach ($build in $order) {
                $info.FileName = if ($build -eq 'before') { $old } else { $app }
                Write-Host "Popup pair $i/$PopupPairs $build"
                Measure-Popup $info $build $i
            }
        }
    }
    [pscustomobject]@{
        name = 'DittoRs'; status = 'measured'; install_bytes = [long]$size
        startup_ms = [Math]::Round($start,2); popup_created_ms = [Math]::Round($ready,2)
        working_set = $ws; private_bytes = $private; data_bytes = Get-ToolFolderBytes $data.FullName
        popup_trials = if ($BaselineBinDir) { @($trials) } else { $null }
        search_ms = $gui; cli_ms = $median; cli_samples_ms = @($times)
        method = "WaitForInputIdle, main PID, $($payload.Count) distribution files, CLI internal median"
    }
}

$work = New-Item -ItemType Directory "$env:TEMP\DittoRs-Bench-$([guid]::NewGuid().ToString('N'))"
try {
    $ours = Measure-DittoRs $work.FullName
} finally {
    Remove-Item -Recurse -Force -LiteralPath $work.FullName
}
$rows = @($ours) + @(Measure-ClipboardTools -Count $Count -IdleSeconds $IdleSeconds -SpacingMs $SpacingMs -DisposableSandbox:$DisposableSandbox)
$record = [ordered]@{
    utc = [DateTime]::UtcNow.ToString('o'); windows = [Environment]::OSVersion.Version.ToString()
    cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name
    count = $Count; idle_seconds = $IdleSeconds; rows = $rows
}
$json = $record | ConvertTo-Json -Depth 5
$file = [IO.File]::Open($Report, [IO.FileMode]::CreateNew)
try { $file.Write([Text.Encoding]::UTF8.GetBytes($json)) } finally { $file.Dispose() }
$json
