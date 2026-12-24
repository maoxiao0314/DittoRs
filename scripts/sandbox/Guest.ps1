#Requires -Version 5.1
$ErrorActionPreference = 'Stop'
if ($env:USERNAME -ne 'WDAGUtilityAccount' -or $PSScriptRoot -ne 'C:\Kit') {
    throw 'Run only via Run-SandboxBench.ps1 in a disposable Windows Sandbox.'
}
. "$PSScriptRoot\Interactions.ps1"
$plan = Get-Content C:\Kit\plan.json -Raw -Encoding UTF8 | ConvertFrom-Json
$report = [ordered]@{date=[datetime]::UtcNow.ToString('o'); build=[Environment]::OSVersion.Version.ToString()
    processors=[Environment]::ProcessorCount; idle=$plan.idle; cpu=$plan.cpu; rows=@()}
$python = 'C:\Python\python.exe'
$corpus = 'C:\Kit\Corpus.py'
$base = 'C:\Corpus'

function Write-Status($Text) { $Text | Add-Content C:\Report\status.txt -Encoding UTF8 }
function Get-Bytes($Dir) {
    [long](Get-ChildItem -LiteralPath $Dir -Recurse -File -Force | Measure-Object -Property Length -Sum).Sum
}
function Invoke-Tool($File, [string[]]$Parameters) {
    $ErrorActionPreference = 'Continue'
    Push-Location (Split-Path $File)
    try { $output = & $File @Parameters 2> C:\tool-error.txt | Out-String }
    finally { Pop-Location }
    $ErrorActionPreference = 'Stop'
    if ($LASTEXITCODE) { throw "$(Split-Path $File -Leaf) $LASTEXITCODE $(Get-Content C:\tool-error.txt -First 6)" }
    ([string]$output).Trim()
}
function Start-Tool($File, $First, $InteractionTrace) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $File
    $info.WorkingDirectory = Split-Path $File
    $info.UseShellExecute = $false
    if ($InteractionTrace) {
        $info.EnvironmentVariables['DITTORS_INTERACTION_TRACE'] = $InteractionTrace
    } elseif ($plan.profile -and $First) {
        $info.EnvironmentVariables['DITTORS_STARTUP_TRACE'] = 'C:\startup.txt'
        $First.launch_unix_us = ([datetime]::UtcNow.Ticks - 621355968000000000L) / 10
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $p = [Diagnostics.Process]::Start($info)
    try {
        if (!$p.WaitForInputIdle(30000)) { throw 'GUI input queue timeout' }
        if ($First) { $First.cold_ms = [Math]::Round($clock.Elapsed.TotalMilliseconds,2) }
        $p
    } catch {
        if ($p.HasExited) { throw "GUI startup exit $($p.ExitCode)" }
        $p.Kill()
        throw
    }
}
function Stop-Tool($Process) {
    if (!$Process -or $Process.HasExited) { return }
    # Every PID here belongs to a synthetic guest process we launched.
    if ($Process.ProcessName -eq 'copyq') {
        & $Process.Path exit | Out-Null
        if ($Process.WaitForExit(6000)) { return }
    }
    $ids = [Desktop]::Tree($Process.Id)
    $Process.Kill()
    $Process.WaitForExit()
    foreach ($child in $ids) {
        if ($child -ne $Process.Id) { Stop-Process -Id $child -Force -ErrorAction SilentlyContinue }
    }
}
function Read-Tree($Process) {
    if ($Process.HasExited) { throw "Process exited $($Process.ExitCode)" }
    $list = @(Get-Process -Id ([Desktop]::Tree($Process.Id)) -ErrorAction SilentlyContinue)
    $cpu = @{}
    foreach ($p in $list) { $cpu[$p.Id] = $p.TotalProcessorTime.TotalMilliseconds }
    [ordered]@{
        processes=$list.Count; names=@($list.ProcessName)
        ws=[long]($list | Measure-Object WorkingSet64 -Sum).Sum
        private_bytes=[long]($list | Measure-Object PrivateMemorySize64 -Sum).Sum
        handles=[int]($list | Measure-Object HandleCount -Sum).Sum; usage=$cpu
    }
}
function Measure-Idle($Process) {
    Start-Sleep -Seconds $plan.idle
    $a = Read-Tree $Process
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $plan.cpu
    $b = Read-Tree $Process
    $ms = $timer.Elapsed.TotalMilliseconds
    $cost = 0
    foreach ($key in $b.usage.Keys) {
        $cost += [Math]::Max(0.0, $b.usage[$key] - $a.usage[$key])
    }
    $b.Remove('usage')
    if ($plan.profile) {
        # Preserve both endpoints so a resident-set trim cannot mask committed memory.
        $b.settled_ws = $a.ws
        $b.settled_private_bytes = $a.private_bytes
    }
    $b.cpu_percent = [Math]::Round(100 * $cost / $ms / $report.processors, 4)
    $b.visible = [Desktop]::Visible($Process.Id)
    $b
}
function Show-History($Name, $Process) {
    switch ($Name) {
        'CopyQ' { Invoke-Tool $Process.Path @('show','Benchmark') | Out-Null }
        'ClipboardX' { [Desktop]::Press(86,18) }
        'EcoPaste' { [Desktop]::Press(67,18) }
        default { [Desktop]::Press(192,17) }
    }
}
function Test-History($Name, $Process) {
    if (![Desktop]::Visible($Process.Id)) { Show-History $Name $Process }
    for ($i=0; $i -lt 40 -and ![Desktop]::Active($Process.Id); $i++) { Start-Sleep -Milliseconds 100 }
    if (![Desktop]::Active($Process.Id)) {
        [Desktop]::Focus($Process.Id)
        Start-Sleep -Milliseconds 400
    }
    if (![Desktop]::Active($Process.Id) -or ![Desktop]::Visible($Process.Id)) { return 'activation failed' }
    Start-Sleep -Milliseconds 300
    foreach ($k in '09999'.ToCharArray()) {
        if (![Desktop]::Active($Process.Id)) { return 'lost focus' }
        [Desktop]::Press([byte]$k,0)
    }
    Start-Sleep 1
    for ($i=0; $i -lt 3 -and [Desktop]::Active($Process.Id); $i++) {
        [Desktop]::Press(27,0)
        Start-Sleep -Milliseconds 300
    }
    if ([Desktop]::Visible($Process.Id)) { return 'still visible' }
    'typed and hidden'
}
function New-ProfileTarget($test) {
    # The shell after guest logon may have no foreground window to paste into.
    $command = @'
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.add_Shown({$form.Activate()})
[Windows.Forms.Application]::Run($form)
'@
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    $target = Start-Process powershell.exe -ArgumentList "-NoProfile -STA -EncodedCommand $encoded" -WindowStyle Hidden -PassThru
    for ($i=0; $i -lt 100 -and ![Desktop]::Visible($target.Id); $i++) { Start-Sleep -Milliseconds 80 }
    # Guest logon can briefly take focus back. Finish setup before timing any key.
    for ($i=0; $i -lt 8 -and !$target.HasExited; $i++) {
        [Desktop]::Focus($target.Id)
        Start-Sleep -Milliseconds 250
        if ([Desktop]::Active($target.Id)) { break }
    }
    $test.target_active = [Desktop]::Active($target.Id)
    if (!$test.target_active) {
        Stop-Tool $target
        throw 'Missing foreground test window'
    }
    $target
}
function Test-Blank($File, $Cli) {
    $test = [ordered]@{system_crt=@(Get-ChildItem "$env:windir\System32\vcruntime140*.dll" | ForEach-Object Name)}
    $report.blank = $test
    $p = $null
    $target = $null
    try {
        # Measure the startup race separately, without changing the normal seven-second sample.
        if ($plan.early) { $target = New-ProfileTarget $test }
        $p = Start-Tool $File $test
        if ($plan.early) {
            $test.immediate_hotkey_ms = [Desktop]::OpenHistory($p.Id)
            if ($test.immediate_hotkey_ms -lt 0) { throw 'Input-idle hotkey timeout' }
        }
        Start-Sleep 7
        if ($p.HasExited) { throw "Blank launch exit $($p.ExitCode)" }
        if ($plan.profile) {
            if (Test-Path C:\startup.txt) {
                $test.trace_us = Get-Content C:\startup.txt -Raw | ConvertFrom-StringData
                if (!$test.trace_us.ready) { throw 'Incomplete startup trace' }
                $test.entry_ms = [Math]::Round(([double]$test.trace_us.entry_unix_us - $test.launch_unix_us) / 1000, 3)
                $test.hidden_ready_ms = $test.entry_ms + [double]$test.trace_us.ready / 1000
            }
            if (!$plan.early) {
                $target = New-ProfileTarget $test
                $test.first_hotkey_ms = [Desktop]::OpenHistory($p.Id)
                if ($test.first_hotkey_ms -lt 0) { throw 'Cold hotkey timeout' }
            }
        }
        $test.loaded_crt = @($p.Modules.ModuleName | Where-Object { $_ -like 'vcruntime140*.dll' })
        for ($i=0; $i -lt 3 -and ![Desktop]::Visible($p.Id); $i++) {
            Show-History DittoRs $p
            Start-Sleep 2
        }
        if (![Desktop]::Visible($p.Id)) {
            $second = Start-Process -FilePath $File -PassThru
            if (!$second.WaitForExit(15000) -or $second.ExitCode) { throw 'Wake did not exit cleanly' }
            $test.wake = 'second launch'
            Start-Sleep 2
        }
        $test.popup_visible = [Desktop]::Visible($p.Id)
        $test.title = (Get-Process -Id $p.Id).MainWindowTitle
    } finally { Stop-Tool $p; Stop-Tool $target }
    $test.doctor = (Invoke-Tool $Cli @('doctor')) -split '\r?\n'
    $test.doctor_exit = 0
    if (!$test.popup_visible -or $test.loaded_crt.Count -or
        ($test.system_crt -match '^vcruntime140(_1)?\.dll$') -or !($test.doctor -match 'sqlite=ok')) { throw 'Unexpected runtime or database state' }
}
function New-Corpus($Cli) {
    [IO.Compression.ZipFile]::ExtractToDirectory('C:\Kit\python-3.13.12-embed-amd64.zip','C:\Python')
    New-Item -ItemType Directory $base | Out-Null
    Invoke-Tool $python @($corpus,'CopyQ',"$base\sample.cpq",'--mode','seed') | Out-Null
    $imports = Invoke-Tool $Cli @('--data-dir',"$base\scratch",'import-copyq',"$base\sample.cpq")
    if ($imports -notmatch ' imported=10000 ') { throw 'Incomplete CPQ conversion' }
    Invoke-Tool $Cli @('--data-dir',"$base\scratch",'export-jsonl',"$base\history.jsonl") | Out-Null
}
function Test-Product($Product, $Row) {
    $name = $Product.name
    $path = "C:\Tools\$name"
    $file = Get-Item -LiteralPath "C:\Kit\$($Product.file)"
    $row.package_bytes = $file.Length
    Write-Status "$name unpack"
    if ($name -eq 'EcoPaste') {
        # The upstream installer contains a standard self-extracting ZIP payload.
        Invoke-Tool $python @('-m','zipfile','-e',$file.FullName,$path) | Out-Null
    } else {
        [IO.Compression.ZipFile]::ExtractToDirectory($file.FullName,$path)
    }
    $row.install_bytes = Get-Bytes $path
    $exe = (Get-ChildItem -LiteralPath $path -Filter "$name.exe" -File -Recurse | Select-Object -First 1).FullName
    if (!$exe) { throw "Missing $name.exe" }
    $dir = Split-Path $exe
    $data = "C:\Profiles\$name"
    $db = "$data\history.db"
    if ($name -eq 'DittoRs') {
        $cli = "$dir\dittors-cli.exe"
        Write-Status 'DittoRs clean launch + doctor'
        $env:DITTORS_DATA_DIR = 'C:\Clean'
        try { Test-Blank $exe $cli }
        catch { $report.blank.error = "$($_.Exception.Message) line $($_.InvocationInfo.ScriptLineNumber)" }
        $row.cold_ms = $report.blank.cold_ms
        Write-Status 'Generating synthetic history'
        New-Corpus $cli
        $env:DITTORS_DATA_DIR = $data
    }
    if ($name -eq 'EcoPaste') { $env:ECOPASTE_HOME = $data }
    if ($name -eq 'ClipboardX') { $env:CLIPBOARDX_DATA_DIR = $data }
    if ($name -eq 'CopyQ') {
        $data = "$dir\config"
        $before = Get-Bytes $data
        # A fresh remote desktop otherwise blocks CopyQ on its one-time warning.
        New-Item -ItemType Directory "$data\copyq" -Force | Out-Null
        Set-Content -Path "$data\copyq\copyq.ini" -Encoding Ascii -Value '[Options]','screen_capture_warning_acknowledged=true'
    }
    Write-Status "$name initialize"
    $p = $null
    try {
        if ($name -eq 'DittoRs') {
            $import = Invoke-Tool $cli @('--data-dir',$data,'import-jsonl',"$base\history.jsonl")
            if ($import -notmatch ' imported=10000 ') { throw 'Incomplete JSONL import' }
        } else {
            $p = Start-Tool $exe $row
            Start-Sleep 5
            if ($p.HasExited) { throw "Initialization exit $($p.ExitCode)" }
            if ($name -eq 'CopyQ') {
                Invoke-Tool $exe @('config','maxitems','15000') | Out-Null
                Invoke-Tool $exe @('importData','C:/Corpus/sample.cpq') | Out-Null
                $row.imported = Invoke-Tool $exe @('tab','Benchmark','size')
                if ($row.imported -ne '10000') { throw "Imported $($row.imported) CopyQ items" }
                Invoke-Tool $exe @('hide') | Out-Null
            }
            Stop-Tool $p
            if ($name -eq 'Ditto') { $data = $dir }
            if ($name -ne 'CopyQ') {
                $db = (Get-ChildItem -LiteralPath $data -Recurse -File -Filter '*.db' |
                    Where-Object Name -in 'Ditto.db','clipboard.db','history.db' | Select-Object -First 1).FullName
                if (!$db) { throw "Database missing in $data" }
                Invoke-Tool $python @($corpus,$name,$db,'--mode','seed','--assets',"$base\history.jsonl.assets") | Out-Null
            }
        }
        Write-Status "$name sample tree"
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $p = Start-Tool $exe
        $row.ready_ms = [Math]::Round($clock.Elapsed.TotalMilliseconds,2)
        if ($name -eq 'CopyQ') { Invoke-Tool $exe @('hide') | Out-Null }
        if ($name -eq 'ClipboardX') {
            # This release can open its panel on startup. Establish a hidden baseline.
            Start-Sleep 5
            if ([Desktop]::Visible($p.Id)) {
                Show-History $name $p
                Start-Sleep 1
            }
        }
        $row.idle = Measure-Idle $p
        if ($plan.profile) {
            $row.first_hotkey_ms = [Desktop]::OpenHistory($p.Id)
            if ($row.first_hotkey_ms -lt 0) { throw 'Populated hotkey timeout' }
        }
        $row.action = Test-History $name $p
        Write-Status "$name $($row.action)"
        if ($row.action -eq 'still visible') {
            Show-History $name $p
            Start-Sleep 1
            if (![Desktop]::Visible($p.Id)) { $row.action = 'typed and hidden' }
        }
        $row.after = Measure-Idle $p
        if ($plan.profile) {
            Start-Sleep 10
            $row.cooled = Read-Tree $p
            $row.cooled.Remove('usage')
            $row.cooled.visible = [Desktop]::Visible($p.Id)
            $row.reopen_ms = [Desktop]::OpenHistory($p.Id)
            if ($row.reopen_ms -lt 0) { throw 'Reopen timeout' }
            Start-Sleep -Milliseconds 300
            [Desktop]::Press(27,0)
            Start-Sleep 1
            if ([Desktop]::Visible($p.Id)) { throw 'Popup remained open after Esc' }
        }
        if ($name -eq 'CopyQ') {
            $row.retained = Invoke-Tool $exe @('tab','Benchmark','size')
            if ($row.retained -ne '10000') { throw "Retained $($row.retained) CopyQ items" }
            $js = @'
tab('Benchmark')
var times = []
for (var k=0; k<10; k++) {
    var start = Date.now()
    var found = ItemSelection().select(/09999/).length
    var ms = Date.now() - start
    if (found != 1) throw Error(found)
    if (k) times.push(ms)
}
var images = ItemSelection().select(/.*/, 'image/png').length
print(JSON.stringify({images:images, samples_ms:times}))
'@
            $row.copyq = Invoke-Tool $exe @('eval',($js -replace '\r?\n', ';')) | ConvertFrom-Json
            if ($row.copyq.images -ne 1000 -or $row.copyq.samples_ms.Count -ne 9) { throw 'Invalid CopyQ scan' }
        }
        if ($plan.profile) {
            $row.files = @{}
            Get-ChildItem -LiteralPath $data -File -Force | ForEach-Object { $row.files[$_.Name] = $_.Length }
            $blobs = Get-ChildItem -LiteralPath "$data\blobs" -Recurse -File |
                Where-Object Length -gt 0 | Measure-Object Length -Sum
            $row.blobs = @{count=$blobs.Count; bytes=$blobs.Sum}
        }
        Stop-Tool $p
        if ($name -eq 'Ditto') { $row.data_bytes = (Get-Bytes $dir) - $row.install_bytes }
        elseif ($name -eq 'CopyQ') { $row.data_bytes = (Get-Bytes $data) - $before }
        else { $row.data_bytes = Get-Bytes $data }
        if ($name -eq 'DittoRs') {
            $row.cli_ms = @(1..10 | ForEach-Object {
                $result = Invoke-Tool $cli @('--data-dir',$data,'search','09999')
                if ($result -notmatch 'returned=1 elapsed_ms=([0-9.]+)') { throw "Unexpected search result $result" }
                if ($_ -gt 1) { [double]$Matches[1] }
            })
        }
        if ($plan.profile) {
            $short = -join [char[]](0x526a,0x8d34)
            $row.like_ms = @(1..10 | ForEach-Object {
                $result = Invoke-Tool $cli @('--data-dir',$data,'search',$short)
                if ($result -notmatch 'returned=[1-9][0-9]* elapsed_ms=([0-9.]+)') { throw 'Missing short matches' }
                if ($_ -gt 1) { [double]$Matches[1] }
            })
        }
        if ($name -ne 'CopyQ') {
            $row.scan = Invoke-Tool $python @($corpus,$name,$db,'--mode','query') | ConvertFrom-Json
        }
        if ($name -eq 'DittoRs' -and $plan.trials) {
            $report.interactions = Measure-InteractionTrials $exe $cli $plan.trials
        }
    } finally { Stop-Tool $p }
}
try {
    Write-Status 'Guest ready'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    Add-Type -Path 'C:\Kit\Desktop.cs'
    $null = [Desktop]::SetErrorMode(32771)
    foreach ($product in $plan.products) {
        $row = [ordered]@{name=$product.name; version=$product.version; digest=$product.digest}
        $report.rows += $row
        try { Test-Product $product $row }
        catch {
            $row.error = "$($_.Exception.Message) line $($_.InvocationInfo.ScriptLineNumber)"
            Write-Status "$($row.name) $($row.error)"
        }
        $report | ConvertTo-Json -Depth 8 | Set-Content C:\Report\result.json -Encoding UTF8
    }
} catch { $report.error = "$($_.Exception.Message) line $($_.InvocationInfo.ScriptLineNumber)" }
finally {
    try { $report | ConvertTo-Json -Depth 8 | Set-Content C:\Report\result.json -Encoding UTF8 }
    finally { Set-Content C:\Report\done 'finished' }
}
