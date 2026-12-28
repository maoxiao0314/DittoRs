# The real per-user profile is disposable only on these two hosts.
param(
    [Parameter(Mandatory)][string]$Candidate,
    [string]$Version,
    [string]$BinDir
)
$ErrorActionPreference = 'Stop'
$guest = $env:USERNAME -eq 'WDAGUtilityAccount' -and $PSScriptRoot -eq 'C:\Kit'
$hosted = $env:GITHUB_ACTIONS -eq 'true' -and $env:RUNNER_ENVIRONMENT -eq 'github-hosted'
if (!$guest -and !$hosted) { throw 'Quick setup requires Windows Sandbox or a disposable GitHub-hosted runner.' }

$setup = (Get-Item -LiteralPath $Candidate).FullName
$app = Join-Path $env:LOCALAPPDATA 'Programs\DittoRs-Quick'
$data = Join-Path $env:LOCALAPPDATA 'DittoRS'
$desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'DittoRs.lnk'
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'DittoRs.lnk'
$registry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion'
$run = "$registry\Run"
$uninstall = "$registry\Uninstall"
$key = 'DittoRs.Quick_is1'
$installer = New-Object -ComObject WindowsInstaller.Installer
function Get-Registration {
    Get-ItemProperty "$uninstall\*" -ErrorAction SilentlyContinue | Where-Object DisplayName -Like 'DittoRs*'
}
function Get-Autostart {
    (Get-ItemProperty $run -Name DittoRs -ErrorAction SilentlyContinue).DittoRs
}
if ($env:DITTORS_DATA_DIR -or (Test-Path $app) -or (Test-Path $data) -or (Test-Path $desktop) -or
    (Test-Path $menu) -or (Get-Registration) -or (Get-Autostart) -or
    @($installer.RelatedProducts('{8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE}')).Count) {
    throw 'Expected a clean profile without DittoRs or a related MSI.'
}

function Invoke-Setup($stage, $file, $options) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process -FilePath $file -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $options" -PassThru
    if (!$p.WaitForExit(90000)) { throw "$stage timed out" }
    Write-Host "$stage exit=$($p.ExitCode) total_ms=$($timer.ElapsedMilliseconds)"
    if ($p.ExitCode -ne 0) { throw "$stage failed" }
}

function Assert-Profile {
    foreach ($file in $profileFiles) {
        if ((Get-FileHash -LiteralPath $file.Path).Hash -ne $file.Hash) { throw "Changed $($file.Path)" }
    }
}

$command = '"' + $app + '\dittors.exe"'
foreach ($stage in 'install', 'reinstall') {
    $options = if ($stage -eq 'install') { '/SP- /TASKS="desktopicon,autostart"' } else { '/SP-' }
    Invoke-Setup $stage $setup $options
    $entries = @(Get-Registration)
    if ($entries.Count -ne 1 -or $entries[0].PSChildName -ne $key -or
        ($Version -and $entries[0].DisplayVersion -ne $Version)) { throw 'Expected one matching quick installation.' }
    $remove = $entries[0].UninstallString.Trim('"')
    if ((Split-Path $remove) -ne $app -or (Split-Path $remove -Leaf) -notmatch '^unins\d+\.exe$') {
        throw 'Unexpected quick uninstaller location.'
    }
    if (!(Test-Path $desktop) -or !(Test-Path $menu) -or (Get-Autostart) -ne $command) {
        throw 'Missing shortcuts or wrong Run command.'
    }
    if (Test-Path "$app\portable.flag") { throw 'Unexpected portable flag.' }
    foreach ($exe in 'dittors.exe', 'dittors-cli.exe') {
        $hash = (Get-FileHash "$app\$exe").Hash
        if ($BinDir -and $hash -ne (Get-FileHash "$BinDir\$exe").Hash) { throw "Unexpected $exe payload." }
    }
    if ($stage -eq 'install') {
        & "$app\dittors-cli.exe" --data-dir $data bench --count 12
        if ($LASTEXITCODE -ne 0 -or !(Test-Path "$data\history.db")) { throw 'Synthetic history creation failed.' }
        Set-Content "$data\sentinel.txt" 'Retain this profile'
        $profileFiles = Get-ChildItem $data -Recurse -File | Get-FileHash
        # Settings can enable startup for a specific profile after installation.
        $command += ' --data-dir "' + $data + '"'
        Set-ItemProperty $run -Name DittoRs -Value $command
    } else {
        Assert-Profile
    }
}
Invoke-Setup uninstall $remove ''
if ((Get-Registration) -or (Get-Autostart) -or (Test-Path $desktop) -or (Test-Path $menu) -or
    (Test-Path "$app\dittors.exe") -or (Test-Path "$app\dittors-cli.exe")) {
    throw 'Quick uninstall left a registration, shortcut, startup command or executable.'
}
Assert-Profile
Write-Host 'Quick setup verified: one registration, matching payload, clean uninstall, retained profile.'
