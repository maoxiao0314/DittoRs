# Embedded in the executable. No script or command is loaded from the release.
$ErrorActionPreference = 'Stop'
$package = $env:DITTORS_UPDATE_PACKAGE
$channel = $env:DITTORS_UPDATE_CHANNEL
$expected = switch ($channel) {
    'msi' { 'setup.msi' }
    'quick' { 'setup.exe' }
    default { exit 1 }
}
if ([IO.Path]::GetFileName($package) -ne $expected) { exit 1 }
$exe = $env:DITTORS_UPDATE_EXE
$stream = [IO.File]::OpenRead($package)
try {
    # Deny replacement between verification and the installer opening the package.
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $digest = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')
    } finally { $sha.Dispose() }
    if ($digest -ne $env:DITTORS_UPDATE_SHA256) { exit 1 }
    $owner = [Diagnostics.Process]::GetProcessById([int]$env:DITTORS_UPDATE_OWNER)
    $worker = [Diagnostics.Process]::GetProcessById([int]$env:DITTORS_UPDATE_UI)
    # Pin both process handles before the GUI acknowledges and exits.
    $null = $owner.Handle
    $null = $worker.Handle
    [Console]::OpenStandardOutput().WriteByte(1)
    # EOF means the UI closed or acquired a new draft while downloading.
    if ([Console]::OpenStandardInput().ReadByte() -ne 1) { exit 0 }
    if (!$worker.WaitForExit(30000) -or !$owner.WaitForExit(30000)) { exit 1 }
    $installer = [Diagnostics.ProcessStartInfo]::new()
    $installer.UseShellExecute = $false
    if ($channel -eq 'quick') {
        $installer.FileName = $package
        $installer.Arguments = '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /NOCLOSEAPPLICATIONS'
    } else {
        $installer.FileName = [IO.Path]::Combine([Environment]::SystemDirectory, 'msiexec.exe')
        $installer.Arguments = '/i "' + $package + '" /passive /norestart DITTORSUPDATE=1'
    }
    $code = 1
    try {
        $install = [Diagnostics.Process]::Start($installer)
        $install.WaitForExit()
        $code = $install.ExitCode
    } catch {
        $code = $_.Exception.HResult
    }
} finally {
    $stream.Dispose()
    Remove-Item -LiteralPath $package -Force -ErrorAction SilentlyContinue
    $folder = [IO.Path]::GetDirectoryName($package)
    if ([IO.Path]::GetFileName($folder) -like 'dittors-update-*') {
        try { [IO.Directory]::Delete($folder, $false) } catch [IO.IOException] {}
    }
}
try {
    if ($code -notin 0, 3010) {
        $shell = New-Object -ComObject WScript.Shell
        [void]$shell.Popup(($env:DITTORS_UPDATE_FAILURE + ' (' + $code + ')'), 30, 'DittoRs', 48)
    }
} finally {
    $argsAfterUpdate = [string]$env:DITTORS_UPDATE_ARGS
    Get-ChildItem Env:DITTORS_UPDATE_* | Remove-Item
    if ([IO.File]::Exists($exe)) { [void][Diagnostics.Process]::Start($exe, $argsAfterUpdate) }
}
