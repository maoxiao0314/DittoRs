#Requires -Version 7.0
# This test installs both packages into the disposable runner's real user profile.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'MSI upgrade tests require a disposable GitHub-hosted Windows runner.'
}

function Get-DittoRsInstall {
    $key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall'
    if (Test-Path $key) {
        Get-ItemProperty "$key\*" | Where-Object { $_.DisplayName -ieq 'DittoRs' }
    }
}

function Invoke-Installer([string]$Action, [string]$Package) {
    $process = Start-Process msiexec.exe -PassThru -Wait -ArgumentList "$Action ""$Package"" /qn /norestart"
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
if ($env:DITTORS_DATA_DIR -or (Test-Path $app) -or (Test-Path $data) -or (Get-DittoRsInstall)) {
    throw 'Expected a clean Windows profile.'
}

$stage = New-Item -ItemType Directory -Path "$env:RUNNER_TEMP\msi-upgrade"
$old = Join-Path $stage 'DittoRS-0.2.0-windows-x64.msi'
Invoke-WebRequest -Uri 'https://github.com/maoxiao0314/DittoRs/releases/download/v0.2.0/DittoRS-0.2.0-windows-x64.msi' -OutFile $old -MaximumRetryCount 2
if ((Get-FileHash $old -Algorithm SHA256).Hash -ne 'bc82214fa134a5c509832c652b95a37164a2d9f207119dd40ec8f4deb1149628') {
    throw 'Unexpected v0.2.0 installer digest.'
}

# Before the version bump, give only the isolated MSI a higher ProductVersion.
$bin = (Resolve-Path 'target\debug').Path
$version = (Get-Item "$bin\dittors.exe").VersionInfo.FileVersion
if ($version -eq '0.2.0') { $version = '0.3.0' }
Copy-Item scripts,assets,docs,LICENSE,README*.md,CHANGELOG.md -Destination $stage -Recurse
('[workspace.package]' + [Environment]::NewLine + 'version = "' + $version + '"') |
    Set-Content "$stage\Cargo.toml"
python "$stage\scripts\package.py" --bin-dir $bin --tag "v$version"
$new = Join-Path $stage "target\dist\DittoRs-$version-windows-x64.msi"

try {
    Invoke-Installer /i $old
    $before = @(Get-DittoRsInstall)
    if ($before.Count -ne 1 -or $before[0].DisplayVersion -ne '0.2.0') { throw 'Missing baseline installation.' }
    & $cli --data-dir $data bench --count 12
    Copy-Item docs\windows-config.example.toml "$data\config.toml"
    $files = Get-ChildItem $data -Recurse -File | Get-FileHash

    Invoke-Installer /i $new
    $after = @(Get-DittoRsInstall)
    if ($after.Count -ne 1 -or $after[0].DisplayName -cne 'DittoRs' -or
        $after[0].DisplayVersion -ne $version -or $after[0].PSChildName -eq $before[0].PSChildName) {
        throw 'Expected a single new per-user product after upgrade.'
    }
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
    foreach ($entry in Get-DittoRsInstall) { Invoke-Installer /x $entry.PSChildName }
}
if ((Get-DittoRsInstall) -or (Test-Path $cli) -or (Test-Path "$app\dittors.exe")) {
    throw 'Uninstall left a product registration or an installed binary.'
}
Assert-ProfileFiles $files
Write-Host 'Uninstall removed both executables and preserved the entire profile.'
