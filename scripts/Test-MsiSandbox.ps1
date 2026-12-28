#Requires -Version 7.0
param(
    [Parameter(Mandatory)][string]$Previous,
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][string]$Report,
    [string]$Portable
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or !(Get-Command wsb.exe -ErrorAction Ignore)) { throw 'Windows Sandbox CLI required.' }
if (Test-Path -LiteralPath $Report) { throw 'Choose a new report directory.' }
$id = [guid]::NewGuid().ToString()
$work = New-Item -ItemType Directory -Path "$env:TEMP\DittoRs-msi-$id"
$started = $false
try {
    $kit = New-Item -ItemType Directory -Path "$work\kit"
    $out = New-Item -ItemType Directory -Path "$work\out"
    Copy-Item -LiteralPath $Previous -Destination "$kit\old.msi"
    Copy-Item -LiteralPath $Candidate -Destination "$kit\new.msi"
    if ($Portable) { Copy-Item -LiteralPath $Portable -Destination "$kit\portable.zip" }
    Copy-Item -LiteralPath "$PSScriptRoot\MsiSandboxGuest.ps1" -Destination "$kit\test.ps1"
    Copy-Item -LiteralPath "$PSScriptRoot\Test-MsiRollback.ps1" -Destination $kit.FullName
    $config = @"
<Configuration>
<Networking>Disable</Networking><ClipboardRedirection>Disable</ClipboardRedirection>
<MappedFolders>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($kit.FullName))</HostFolder><SandboxFolder>C:\Kit</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
<MappedFolder><HostFolder>$([Security.SecurityElement]::Escape($out.FullName))</HostFolder><SandboxFolder>C:\Report</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
</MappedFolders>
<LogonCommand><Command>powershell.exe -STA -NoProfile -ExecutionPolicy RemoteSigned -File C:\Kit\test.ps1</Command></LogonCommand>
</Configuration>
"@
    Push-Location "$env:windir\System32"
    try { $instance = wsb.exe start --id $id --config $config --raw | ConvertFrom-Json }
    finally { Pop-Location }
    if ($LASTEXITCODE -or $instance.Id -ne $id) { throw 'Windows Sandbox failed to start.' }
    $started = $true
    Start-Process wsb.exe -ArgumentList "connect --id $id"
    $login = [datetime]::UtcNow.AddMinutes(3)
    $deadline = [datetime]::UtcNow.AddMinutes(35)
    while (!(Test-Path "$out\done")) {
        if (!(Test-Path "$out\test.log") -and [datetime]::UtcNow -gt $login) { throw 'Guest did not start.' }
        if ([datetime]::UtcNow -gt $deadline) { throw 'Sandbox timed out.' }
        Start-Sleep 2
    }
    if ((Get-Content "$out\done") -ne 'PASS') { throw 'MSI test failed.' }
} finally {
    if ($started) {
        wsb.exe stop --id $id --raw
        if ($LASTEXITCODE) { throw "Could not stop sandbox $id. Files retained in $work." }
    }
    if (Test-Path "$out\test.log") { Get-Content "$out\test.log" }
    if ($out) { Copy-Item -LiteralPath $out.FullName -Destination $Report -Recurse }
    Remove-Item -LiteralPath $work.FullName -Recurse -Force
}
