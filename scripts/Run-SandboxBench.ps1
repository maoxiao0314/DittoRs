#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PortableZip,
    [string]$Report = 'sandbox-bench.json',
    [string]$PackageCache,
    [switch]$ProfileDittoRs,
    [switch]$AtInputIdle,
    # Additional independent 10k profiles per scenario. Zero preserves the original benchmark.
    [ValidateRange(0,20)][int]$InteractionTrials = 0,
    [ValidateRange(3,60)][int]$IdleSeconds = 5,
    [ValidateRange(3,60)][int]$CpuSeconds = 5
)
$ErrorActionPreference = 'Stop'
$profileRun = $ProfileDittoRs -or $AtInputIdle -or $InteractionTrials -gt 0
if (!$IsWindows -or !(Get-Command wsb.exe -ErrorAction Ignore)) { throw 'Windows Sandbox CLI required.' }
$reportPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Report)
if (Test-Path -LiteralPath $reportPath) { throw 'Choose a new report path.' }
$zip = Get-Item -LiteralPath $PortableZip
if ($zip.Name -notmatch '^dittors-(v\d+\.\d+\.\d+)-x86_64-pc-windows-msvc\.zip$') {
    throw 'Supply a packaged DittoRs x64 ZIP.'
}
$version = $Matches[1]
$id = [guid]::NewGuid().ToString()
$work = New-Item -ItemType Directory "$env:TEMP\DittoRs-Bench-$id"
$inputDir = New-Item -ItemType Directory "$work\Kit"
$outputDir = New-Item -ItemType Directory "$work\Report"
$started = $false

function Get-Package([string]$File, [string]$Url, [string]$Digest) {
    if ($File -notmatch '^[a-zA-Z0-9._-]+$' -or $Digest -notmatch '^sha256:[a-f0-9]{64}$') {
        throw "Missing SHA-256 or unexpected filename for $File"
    }
    $dest = Join-Path $inputDir $File
    if ($PackageCache) { Copy-Item -LiteralPath (Join-Path $PackageCache $File) -Destination $dest }
    else { Invoke-WebRequest -Uri $Url -OutFile $dest -MaximumRetryCount 3 }
    if ("sha256:$((Get-FileHash -LiteralPath $dest).Hash)" -ne $Digest) { throw "Corrupt package $File" }
}

function Get-Product([string]$Name, [string]$Repo, [string]$Pattern) {
    if ($PackageCache) {
        $release = Get-Content -Raw -LiteralPath "$PackageCache\$Name-latest.json" | ConvertFrom-Json
    } else {
        $release = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest" -MaximumRetryCount 3
    }
    $asset = @($release.assets | Where-Object name -Match $Pattern)
    if ($release.draft -or $release.prerelease -or $asset.Count -ne 1) {
        throw "Expected one stable x64 package for $Name"
    }
    $url = $asset[0].browser_download_url
    $prefix = "https://github.com/$Repo/releases/download/"
    # The former EcoPasteHub project redirects to its maintainer's repository.
    if (!$url.StartsWith($prefix) -and !($Name -eq 'EcoPaste' -and
        $url.StartsWith('https://github.com/ayangweb/EcoPaste/releases/download/'))) {
        throw "Unexpected release URL for $Name"
    }
    Get-Package $asset[0].name $url $asset[0].digest
    Write-Host "$Name $($release.tag_name) SHA-256 OK"
    [ordered]@{name=$Name; version=$release.tag_name; file=$asset[0].name; url=$url; digest=$asset[0].digest}
}

try {
    Copy-Item -LiteralPath $zip.FullName -Destination $inputDir
    Copy-Item -LiteralPath "$PSScriptRoot\sandbox\Interactions.ps1","$PSScriptRoot\sandbox\Guest.ps1","$PSScriptRoot\sandbox\Corpus.py","$PSScriptRoot\sandbox\Desktop.cs" -Destination $inputDir
    $products = @(
        [ordered]@{name='DittoRs'; version=$version; file=$zip.Name; digest="sha256:$((Get-FileHash $zip.FullName).Hash.ToLowerInvariant())"}
        if (!$profileRun) {
            Get-Product Ditto sabrogden/Ditto '^DittoPortable_[\d_]+\.zip$'
            Get-Product CopyQ hluk/CopyQ '^copyq-[\d.]+\.zip$'
            Get-Product EcoPaste EcoPasteHub/EcoPaste '^ecopaste-[\d.]+-windows-x64-setup\.exe$'
            Get-Product ClipboardX GXSZone/ClipboardX '^clipboardx-windows-x86_64-portable\.zip$'
        }
    )
    Get-Package python-3.13.12-embed-amd64.zip https://www.python.org/ftp/python/3.13.12/python-3.13.12-embed-amd64.zip 'sha256:76f238f606250c87c6beac75dccd35ee99070a13490555936abb6cb64ecce3d0'
    @{products=$products; trials=$InteractionTrials; profile=$profileRun; early=$AtInputIdle.IsPresent; idle=$IdleSeconds; cpu=$CpuSeconds} | ConvertTo-Json -Depth 4 |
        Set-Content -LiteralPath "$inputDir\plan.json" -Encoding utf8NoBOM
    $xml = @"
<Configuration>
<Networking>Disable</Networking><ClipboardRedirection>Disable</ClipboardRedirection>
<AudioInput>Disable</AudioInput><PrinterRedirection>Disable</PrinterRedirection>
<MappedFolders>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($inputDir.FullName))</HostFolder><SandboxFolder>C:\Kit</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($outputDir.FullName))</HostFolder><SandboxFolder>C:\Report</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
</MappedFolders>
<LogonCommand><Command>powershell.exe -NoProfile -STA -ExecutionPolicy RemoteSigned -File C:\Kit\Guest.ps1</Command></LogonCommand>
</Configuration>
"@
    # An AppX broker started from a network checkout can fail to open its local IPC pipe.
    Push-Location -LiteralPath "$env:windir\System32"
    try { $instance = wsb.exe start --id $id --config $xml --raw | ConvertFrom-Json }
    finally { Pop-Location }
    if ($LASTEXITCODE -or $instance.Id -ne $id) { throw 'Windows Sandbox failed to start.' }
    $started = $true
    Start-Process wsb.exe -ArgumentList "connect --id $id"
    $login = [datetime]::UtcNow.AddMinutes(3)
    $deadline = [datetime]::UtcNow.AddMinutes(25)
    $last = ''
    while (!(Test-Path -LiteralPath "$outputDir\done")) {
        if (!$last -and [datetime]::UtcNow -gt $login) { throw 'No guest logon or guest script failed to load.' }
        if ([datetime]::UtcNow -gt $deadline) { throw 'Windows Sandbox benchmark timed out.' }
        Start-Sleep 2
        if (Test-Path -LiteralPath "$outputDir\status.txt") {
            $state = Get-Content -LiteralPath "$outputDir\status.txt" -Tail 1
            if ($state -ne $last) { Write-Host $state; $last = $state }
        }
    }
    $result = Get-Item -LiteralPath "$outputDir\result.json"
    if ($result.Length -gt 1MB -or ($result.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Invalid sandbox output.'
    }
    [IO.File]::Copy($result.FullName, $reportPath, $false)
    $data = Get-Content -Raw -Encoding utf8 -LiteralPath $reportPath | ConvertFrom-Json
    if ($data.error) { throw $data.error }
    $data.rows | Format-Table name,version,ready_ms,package_bytes,install_bytes,data_bytes,error
    Write-Host "Report saved to $reportPath"
    if (!$data.blank.popup_visible -or $data.blank.error -or $data.blank.doctor_exit -ne 0) {
        throw "Clean start check failed. $($data.blank.error)"
    }
    foreach ($row in $data.rows) {
        if ($row.error -or $row.action -ne 'typed and hidden' -or $row.idle.visible -or $row.after.visible) {
            if ($profileRun) { throw "Incomplete profile. $($row.error) $($row.action)" }
            Write-Warning "$($row.name) incomplete. Check the report before comparing measurements."
        }
    }
    if ($InteractionTrials) {
        foreach ($case in 'input_idle','settled','reopen') {
            $stats = $data.interactions.summary.$case
            if ($stats.attempts -ne $InteractionTrials) { throw "Missing $case samples" }
            Write-Host "$case $($stats | ConvertTo-Json -Compress)"
            if ($stats.failed) { Write-Warning "$case has $($stats.failed) failed trial(s)" }
        }
    }
} finally {
    if ($started) {
        wsb.exe stop --id $id --raw
        if ($LASTEXITCODE) { Write-Warning "Check sandbox $id before removing its temporary folder." }
    }
    for ($attempt=0; ; $attempt++) {
        try { Remove-Item -LiteralPath $work.FullName -Recurse -Force; break }
        catch [IO.IOException] {
            if ($attempt -ge 10) { throw }
            Start-Sleep -Milliseconds 500
        }
    }
}
