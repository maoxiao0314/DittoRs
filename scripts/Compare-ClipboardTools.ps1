#Requires -Version 7.0
# Dot-sourced by Bench-Compare.ps1. Discovery never opens an application profile.
function Find-ClipboardExecutable([string]$Name) {
    $exe = "$Name.exe"
    $override = [Environment]::GetEnvironmentVariable("DITTORS_BENCH_$($Name.ToUpperInvariant())_EXE")
    if ($override) { return Get-Item -LiteralPath $override -ErrorAction Stop }
    $command = Get-Command $exe -CommandType Application -ErrorAction Ignore | Select-Object -First 1
    if ($command) { return Get-Item -LiteralPath $command.Source }
    foreach ($hive in 'HKCU:', 'HKLM:') {
        $entry = Get-Item "$hive\Software\Microsoft\Windows\CurrentVersion\App Paths\$exe" -ErrorAction Ignore
        if ($entry) {
            $file = Get-Item -LiteralPath $entry.GetValue('').Trim('"') -ErrorAction Ignore
            if ($file) { return $file }
        }
    }
    foreach ($parent in $env:ProgramFiles, ${env:ProgramFiles(x86)}, "$env:LOCALAPPDATA\Programs",
                        $env:LOCALAPPDATA, "$HOME\scoop\apps\$Name\current") {
        foreach ($relative in "$Name\$exe", "$Name\bin\$exe", $exe) {
            $file = Get-Item -LiteralPath "$parent\$relative" -ErrorAction Ignore
            if ($file) { return $file }
        }
    }
}

function Get-ToolFolderBytes([string]$Path) {
    # Never follow junctions into other profiles or count shared folders recursively.
    $bytes = [long]0
    foreach ($entry in Get-ChildItem -Force -LiteralPath $Path -ErrorAction Stop) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { continue }
        if ($entry.PSIsContainer) { $bytes += Get-ToolFolderBytes $entry.FullName }
        else { $bytes += $entry.Length }
    }
    return $bytes
}

function Get-SearchFrameTime([string]$Frames) {
    if ($Frames -notmatch '^(\d+) +(\d+) +(\d+)$') { throw 'Expected input frame, result frame and FPS.' }
    $start, $end, $fps = [int]$Matches[1], [int]$Matches[2], [int]$Matches[3]
    if ($fps -lt 1 -or $end -le $start) { throw 'Invalid frame range or FPS.' }
    return [Math]::Round(1000 * ($end - $start) / $fps, 3)
}

function Invoke-ClipboardToolTrial($File, $Row, $Count, $IdleSeconds, $SpacingMs) {
    if ([Environment]::UserName -ne 'WDAGUtilityAccount') { throw 'Windows Sandbox required.' }
    if (Get-Process Ditto, CopyQ, EcoPaste, ClipboardX, DittoRs -ErrorAction Ignore) {
        throw 'Exit all clipboard managers first.'
    }
    $name = $Row.name
    if ((Read-Host "$name, clean sandbox, clipboard redirection OFF, empty history, retention >= $Count. Type START") -cne 'START') {
        $Row.status = 'skipped'
        return
    }
    $proc = Start-Process -FilePath $File.FullName -WorkingDirectory $File.DirectoryName -PassThru
    try {
        if (!$proc.WaitForInputIdle(30000) -or $proc.HasExited) { throw 'No GUI input idle signal.' }
        $null = Read-Host "Enable monitoring in $name, dismiss setup and press Enter to seed $Count rows"
        for ($i = 0; $i -lt $Count; $i++) {
            if ($proc.HasExited) { throw 'Application exited while seeding.' }
            Set-Clipboard -Value ('DittoRs sample {0:D5}' -f $i) -ErrorAction Stop
            Start-Sleep -Milliseconds $SpacingMs
        }
        $actual = Read-Host 'Verified history count (blank if unknown)'
        $null = Read-Host "Quit $name completely, then press Enter to measure startup with that history"
        if (!$proc.WaitForExit(10000)) { throw 'Application still running.' }
        if ($actual -ne [string]$Count) {
            $Row.status = 'count not verified'
            return
        }
        $proc.Dispose()
        $info = [Diagnostics.ProcessStartInfo]::new($File.FullName)
        $info.UseShellExecute = $false
        $info.WorkingDirectory = $File.DirectoryName
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $proc = [Diagnostics.Process]::Start($info)
        if (!$proc.WaitForInputIdle(30000) -or $proc.HasExited) { throw 'No GUI input idle signal.' }
        $Row.startup_ms = [Math]::Round($timer.Elapsed.TotalMilliseconds, 2)
        Start-Sleep -Seconds $IdleSeconds
        $proc.Refresh()
        if ($proc.HasExited) { throw 'Application exited before sampling.' }
        $Row.working_set = $proc.WorkingSet64
        $Row.private_bytes = $proc.PrivateMemorySize64
        $Row.method = "WaitForInputIdle, main PID, synthetic writes every $SpacingMs ms"
        $needle = '{0:D5}' -f ($Count - 1)
        $frames = Read-Host "Confirm $Count rows after restart. Record a search for $needle. Input frame, first correct result frame, FPS (blank to skip)"
        if ($frames) {
            $Row.search_ms = Get-SearchFrameTime $frames
            $Row.method += ", GUI frames $frames"
        }
        $null = Read-Host "Quit $name completely, then press Enter"
        if (!$proc.WaitForExit(10000)) { throw 'Application still running.' }
        $profilePath = Read-Host 'Absolute synthetic profile folder in sandbox AppData (blank to skip)'
        if ($profilePath) {
            $dir = Get-Item -LiteralPath $profilePath -ErrorAction Stop
            $allowed = @($env:LOCALAPPDATA, $env:APPDATA)
            if (!$dir.PSIsContainer) { throw 'Expected profile directory.' }
            while ($dir -and $dir.FullName -notin $allowed) {
                if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Profile link rejected.' }
                $dir = $dir.Parent
            }
            if (!$dir -or $dir.FullName -eq (Get-Item -LiteralPath $profilePath).FullName) {
                throw 'Expected an application folder under AppData.'
            }
            $Row.data_bytes = Get-ToolFolderBytes $profilePath
        }
        $Row.status = if ($null -ne $Row.search_ms -and $null -ne $Row.data_bytes) { 'measured' } else { 'partial' }
    } finally { $proc.Dispose() }
}

function Measure-ClipboardTools {
    param(
        [ValidateRange(1,100000)][int]$Count = 10000,
        [ValidateRange(1,3600)][int]$IdleSeconds = 5,
        [switch]$DisposableSandbox,
        [ValidateRange(10,5000)][int]$SpacingMs = 200
    )
    if ($DisposableSandbox -and [Environment]::UserName -ne 'WDAGUtilityAccount') {
        throw 'Run assisted trials only in Windows Sandbox with clipboard redirection disabled.'
    }
    foreach ($name in 'Ditto', 'CopyQ', 'EcoPaste', 'ClipboardX') {
        $row = [pscustomobject]@{
            name = $name; status = 'not installed'; install_bytes = $null; startup_ms = $null
            working_set = $null; private_bytes = $null; search_ms = $null; data_bytes = $null; method = ''
        }
        try {
            $file = Find-ClipboardExecutable $name
            if ($file) {
                $row.status = 'installed, sandbox required'
                $folder = $file.Directory
                if ($folder.Name -eq 'bin') { $folder = $folder.Parent }
                # A portable folder can contain personal history. Only count a dedicated
                # program directory in normal mode, never a portable profile or a shim.
                $installed = $folder.Name -eq $name -and $folder.Parent.FullName -in @(
                    $env:ProgramFiles, ${env:ProgramFiles(x86)}, "$env:LOCALAPPDATA\Programs"
                )
                if ($installed -or ($DisposableSandbox -and $folder.Name -eq $name)) {
                    $row.install_bytes = Get-ToolFolderBytes $folder.FullName
                }
                if ($DisposableSandbox) { Invoke-ClipboardToolTrial $file $row $Count $IdleSeconds $SpacingMs }
            }
        } catch {
            $row.status = 'failed'
            Write-Warning "$name trial failed: $($_.Exception.Message)"
        }
        $row
    }
}
