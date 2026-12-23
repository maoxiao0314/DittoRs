#Requires -Version 5.1
<#
.SYNOPSIS
Generate WinGet manifests for one DittoRs release without installing or submitting it.
.EXAMPLE
./scripts/New-WinGetManifest.ps1 -Version 0.5.1
.EXAMPLE
./scripts/New-WinGetManifest.ps1 -Version 0.5.1 -ReleaseDir target/dist
Use a local candidate for testing only. Submit manifests from the published MSI.
#>
param(
    [Parameter(Mandatory)][ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+\z')][string]$Version,
    [string]$ReleaseDir,
    [string]$OutputRoot = "$PSScriptRoot\..\target\winget"
)

$ErrorActionPreference = 'Stop'
$repo = 'https://github.com/maoxiao0314/DittoRs'
$name = "DittoRs-$Version-windows-x64.msi"
$release = "$repo/releases/download/v$Version"
$database = $view = $null
$msi = New-TemporaryFile
try {
    if ($ReleaseDir) {
        $sums = Get-Content -LiteralPath (Join-Path $ReleaseDir 'SHA256SUMS.txt')
        Copy-Item -LiteralPath (Join-Path $ReleaseDir $name) -Destination $msi.FullName
    } else {
        $sums = (Invoke-RestMethod -Uri "$release/SHA256SUMS.txt") -split '\r?\n'
        Invoke-WebRequest -UseBasicParsing -Uri "$release/$name" -OutFile $msi.FullName
    }
    $hash = (Get-FileHash -LiteralPath $msi.FullName -Algorithm SHA256).Hash
    $entry = @($sums | Where-Object { $_ -clike "*  $name" })
    if ($entry.Count -ne 1 -or $entry[0] -ne "$hash  $name") {
        throw "Missing, duplicate or incorrect SHA-256 for $name"
    }

    # WiX assigns a fresh ProductCode at build time. Read the exact MSI being submitted.
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $installer.OpenDatabase($msi.FullName, 0)
    $view = $database.OpenView('SELECT `Property`, `Value` FROM `Property`')
    [void]$view.Execute()
    $properties = @{}
    while ($row = $view.Fetch()) {
        $properties[$row.StringData(1)] = $row.StringData(2)
    }
    [void]$view.Close()
} finally {
    if ($view) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
    if ($database) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database) }
    Remove-Item -LiteralPath $msi.FullName
}

$upgrade = '{8E5F04E7-D3BC-4C80-8E3D-FD2B1792B5FE}'
if ($properties.ProductName -cne 'DittoRs' -or $properties.Manufacturer -cne 'DittoRs' -or
    $properties.ProductVersion -ne $Version -or $properties.UpgradeCode -ne $upgrade) {
    throw "Unexpected MSI identity or version for $name"
}
$code = [guid]::ParseExact($properties.ProductCode, 'B').ToString('B').ToUpperInvariant()
$id = 'maoxiao0314.DittoRs'
$dir = New-Item -ItemType Directory -Force -Path "$OutputRoot\manifests\m\maoxiao0314\DittoRs\$Version"
function Write-Manifest($Type, $Suffix, $Fields) {
    $schema = '1.28.0'
    @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.$Type.$schema.schema.json

PackageIdentifier: $id
PackageVersion: $Version
$Fields
ManifestType: $Type
ManifestVersion: $schema
"@ | Set-Content -Encoding ascii -LiteralPath "$($dir.FullName)\$id$Suffix.yaml"
}

Write-Manifest version '' 'DefaultLocale: en-US'
Write-Manifest defaultLocale '.locale.en-US' @"
PackageLocale: en-US
Publisher: DittoRs
PublisherUrl: $repo
PublisherSupportUrl: $repo/issues
PackageName: DittoRs
PackageUrl: $repo
License: GPL-3.0-only
LicenseUrl: $repo/blob/v$Version/LICENSE
ShortDescription: Windows 11 clipboard manager with offline OCR, a paste queue and read-only Ditto imports.
ReleaseNotesUrl: $repo/releases/tag/v$Version
"@

Write-Manifest installer '.installer' @"
MinimumOSVersion: 10.0.22000.0
InstallerType: wix
Scope: user
UpgradeBehavior: install
Installers:
- Architecture: x64
  InstallerUrl: $release/$name
  InstallerSha256: $hash
  ProductCode: '$code'
  AppsAndFeaturesEntries:
  - UpgradeCode: '$upgrade'
"@

$dir.FullName
