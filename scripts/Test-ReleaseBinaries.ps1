# Run from the repository root after a native or cross-compiled MSVC release build.
param(
    [string]$BinDir = 'target/release',
    [ValidateSet('x64', 'arm64')][string]$Architecture = 'x64'
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$tools = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe'
$dumpbin = $tools | Sort-Object -Descending | Select-Object -First 1
if (!$dumpbin) { throw 'MSVC x64 dumpbin.exe was not found.' }

$machine = if ($Architecture -eq 'arm64') { 'AA64' } else { '8664' }
$summary = @("### Windows $Architecture release", '', '| Binary | Bytes | MiB |', '|---|---:|---:|')
foreach ($name in 'dittors.exe', 'dittors-cli.exe') {
    $file = Get-Item -LiteralPath (Join-Path $BinDir $name)
    $headers = & $dumpbin /nologo /headers $file.FullName
    if (!($headers -match "^\s*$machine\s+machine\b")) { throw "Expected $Architecture PE in $name" }
    $lines = & $dumpbin /nologo /imports $file.FullName
    $dlls = $lines -match '^\s*[^\s]+\.dll\s*$' | ForEach-Object { $_.Trim() }
    if (!$dlls) { throw "No DLL imports found in $name. Check dumpbin output." }
    $vc = $dlls -match '^(vcruntime|msvcp|concrt|vcomp)14.*\.dll$'
    if ($vc) { throw "$name requires the VC++ redistributable: $($vc -join ', ')" }
    $summary += '| {0} | {1} | {2:F2} |' -f $name, $file.Length, ($file.Length / 1MB)
}
$summary
if ($env:GITHUB_STEP_SUMMARY) {
    $summary | Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Encoding utf8
}
