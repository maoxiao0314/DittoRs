#Requires -Version 7.0
# This test installs both packages into the disposable runner's real user profile.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'MSI upgrade tests require a disposable GitHub-hosted Windows runner.'
}

$installer = New-Object -ComObject WindowsInstaller.Installer
$upgradeCode = '{8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE}'

function Get-InstalledProduct([string]$ExpectedName, [string]$ExpectedVersion) {
    $codes = @($installer.RelatedProducts($upgradeCode))
    if ($codes.Count -ne 1) { throw "Expected one related MSI product, found $($codes.Count)." }
    $code = $codes[0]
    $name = $installer.ProductInfo($code, 'InstalledProductName')
    $installedVersion = $installer.ProductInfo($code, 'VersionString')
    $scope = $installer.ProductInfo($code, 'AssignmentType')
    Write-Host "MSI product $code $name $installedVersion AssignmentType=$scope"
    if ($name -cne $ExpectedName -or $installedVersion -ne $ExpectedVersion -or $scope -ne '0') {
        throw "Expected a per-user installation of $ExpectedName $ExpectedVersion."
    }
    return $code
}

function Invoke-Installer([string]$Action, [string]$Package, [string]$Options) {
    $process = Start-Process msiexec.exe -PassThru -Wait -ArgumentList "$Action ""$Package"" /qn /norestart $Options"
    if ($process.ExitCode -ne 0) { throw "msiexec $Action $Package exited with $($process.ExitCode)" }
}

function Assert-ProfileFiles($Files) {
    foreach ($file in $Files) {
        if ((Get-FileHash -LiteralPath $file.Path).Hash -ne $file.Hash) { throw "Changed $($file.Path)" }
    }
}

$app = Join-Path $env:LOCALAPPDATA 'Programs\DittoRS'
$data = Join-Path $env:LOCALAPPDATA 'DittoRS'
$cli = Join-Path $app 'dittors-cli.exe'
if ($env:DITTORS_DATA_DIR -or (Test-Path $app) -or (Test-Path $data) -or @($installer.RelatedProducts($upgradeCode)).Count) {
    throw 'Expected a clean Windows profile.'
}

$stage = New-Item -ItemType Directory -Path "$env:RUNNER_TEMP\msi-upgrade"
$old = Join-Path $stage 'DittoRS-0.2.0-windows-x64.msi'
Invoke-WebRequest -Uri 'https://github.com/maoxiao0314/DittoRs/releases/download/v0.2.0/DittoRS-0.2.0-windows-x64.msi' -OutFile $old -MaximumRetryCount 2
if ((Get-FileHash $old -Algorithm SHA256).Hash -ne 'bc82214fa134a5c509832c652b95a37164a2d9f207119dd40ec8f4deb1149628') {
    throw 'Unexpected v0.2.0 installer digest.'
}

$bin = (Resolve-Path 'target\debug').Path
$version = (Get-Item "$bin\dittors.exe").VersionInfo.FileVersion
python scripts/package.py --bin-dir $bin --dist $stage --tag "v$version"
$new = Join-Path $stage "DittoRs-$version-windows-x64.msi"

$database = $installer.OpenDatabase($new, 0)
try {
    foreach ($query in @(
        'SELECT `Value` FROM `Property` WHERE `Property` = ''ARPPRODUCTICON''',
        'SELECT `Name` FROM `Icon` WHERE `Name` = ''DittoRs.ico'''
    )) {
        $view = $database.OpenView($query)
        [void]$view.Execute()
        $row = $view.Fetch()
        if (!$row -or $row.StringData(1) -cne 'DittoRs.ico') { throw 'Missing Installed apps icon.' }
        [void]$view.Close()
    }
    Write-Host 'ARPPRODUCTICON=DittoRs.ico'
} finally {
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database)
}

try {
    Invoke-Installer /i $old
    $before = Get-InstalledProduct 'DittoRS' '0.2.0'
    & $cli --data-dir $data bench --count 12
    Copy-Item docs\windows-config.example.toml "$data\config.toml"
    $files = Get-ChildItem $data -Recurse -File | Get-FileHash

    $desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'DittoRs.lnk'
    $menu = Join-Path ([Environment]::GetFolderPath('Programs')) 'DittoRs'
    $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    & "$PSScriptRoot\Test-MsiRollback.ps1" -Candidate $new -App $app -Work $stage
    Assert-ProfileFiles $files
    Invoke-Installer /i $new 'DESKTOPSHORTCUT=1 AUTOSTART=1'
    if (!(Test-Path $desktop) -or !(Test-Path "$menu\DittoRs.lnk") -or !(Test-Path "$menu\Uninstall DittoRs.lnk")) {
        throw 'Missing desktop or Start menu shortcuts.'
    }
    if ((Get-ItemPropertyValue $run DittoRS) -ne ('"' + $app + '\dittors.exe"')) { throw 'Wrong Run command.' }
    $after = Get-InstalledProduct 'DittoRs' $version
    if ($before -eq $after) { throw 'The old ProductCode is still registered.' }
    foreach ($exe in 'dittors.exe', 'dittors-cli.exe') {
        if ((Get-FileHash "$app\$exe").Hash -ne (Get-FileHash "$bin\$exe").Hash) {
            throw "Upgrade did not replace $exe."
        }
    }
    Assert-ProfileFiles $files
    $stats = & $cli stats
    if ($stats -notmatch '^clips=12 blobs=12 ') { throw "Default profile mismatch: $stats" }
    & $cli backup "$stage\history.tar"
    $files = Get-ChildItem $data -Recurse -File | Get-FileHash
    Write-Host "Upgrade 0.2.0 -> $version passed. One installed product, $($files.Count) profile files unchanged. $stats"
} finally {
    foreach ($code in @($installer.RelatedProducts($upgradeCode))) { Invoke-Installer /x $code }
}
if (@($installer.RelatedProducts($upgradeCode)).Count -or (Test-Path $cli) -or (Test-Path "$app\dittors.exe")) {
    throw 'Uninstall left a product registration or an installed binary.'
}
if ((Test-Path $desktop) -or (Test-Path $menu) -or (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore)) {
    throw 'Uninstall left shortcuts or the startup command behind.'
}
Assert-ProfileFiles $files
Write-Host 'Uninstall removed both executables and preserved the entire profile.'

# The user can also enable startup in Settings after leaving the installer option off.
$custom = Join-Path $stage 'Custom Directory'
try {
    Invoke-Installer /i $new "INSTALLDIR=""$custom"""
    if (!(Test-Path "$custom\dittors.exe") -or (Test-Path $desktop) -or
        (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore)) { throw 'Unexpected custom installation defaults.' }
    if (!(Test-Path $run)) { New-Item -Path $run | Out-Null }
    Set-ItemProperty $run DittoRS ('"' + $custom + '\dittors.exe"')
} finally {
    foreach ($code in @($installer.RelatedProducts($upgradeCode))) { Invoke-Installer /x $code }
}
if (Test-Path "$custom\dittors.exe") { throw 'Custom installation left behind.' }
if (Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore) { throw 'User-enabled startup left behind.' }
Assert-ProfileFiles $files

# Removing this copy must not remove another copy's independently registered login command.
$other = '"' + $stage + '\standalone\dittors.exe"'
try {
    Invoke-Installer /i $new 'AUTOSTART=1'
    Set-ItemProperty $run DittoRS $other
    Invoke-Installer /x $new
    if ((Get-ItemPropertyValue $run DittoRS) -ne $other) { throw 'Removed another copy''s startup command.' }
} finally {
    if ((Get-ItemProperty $run -Name DittoRS -ErrorAction Ignore).DittoRS -eq $other) {
        Remove-ItemProperty $run -Name DittoRS
    }
}
Assert-ProfileFiles $files
